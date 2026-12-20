use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::net::{
    MAX_SUBSCRIPTION_BYTES, fetch_http_bytes, fetch_http_bytes_limited, is_http_url,
    normalize_http_url, normalize_optional_http_url, push_unique_http, read_source_bytes, url_base,
};
use crate::registry::Core;
use crate::runtime::{
    apply_meta_to_record, bytes_digest_128, is_updatable, load_plugin_from_bytes,
};
use crate::storage::{atomic_write_bytes, ensure_no_symlink, is_plain_filename, sanitize_filename};
use crate::subscriptions::parse_subscription_urls;
use crate::types::{Entry, PersistedPlugin, PluginKind, PluginListItem};

type SubUrlIndex = HashMap<String, (usize, String)>;

#[derive(Clone)]
pub(crate) enum InstallOrigin {
    Update { target_platform: String },
    Subscription { sub_url: String },
    Direct { src_url: Option<String> },
}

impl InstallOrigin {
    const fn subscription_url(&self) -> Option<&str> {
        match self {
            Self::Subscription { sub_url } => Some(sub_url.as_str()),
            _ => None,
        }
    }

    const fn is_update(&self) -> bool {
        matches!(self, Self::Update { .. })
    }
}

#[derive(Clone)]
struct ProvenanceRecord {
    platform: String,
    src_url: Option<String>,
    declared_src_url: Option<String>,
    subscription_url: Option<String>,
}

impl ProvenanceRecord {
    fn from_persisted(rec: &PersistedPlugin) -> Self {
        Self {
            platform: rec.platform.clone(),
            src_url: rec.src_url.clone(),
            declared_src_url: rec.declared_src_url.clone(),
            subscription_url: rec.subscription_url.clone(),
        }
    }
}

#[derive(Clone)]
struct StageBaseline {
    enabled: bool,
    variables: HashMap<String, String>,
    preferred_quality: Option<String>,
}

struct LiveEntrySnapshot {
    provenance: ProvenanceRecord,
    enabled: bool,
    variables: HashMap<String, String>,
    preferred_quality: Option<String>,
}

fn url_matches(existing: Option<&str>, incoming: &str) -> bool {
    let Some(existing_norm) = normalize_optional_http_url(existing) else {
        return false;
    };
    let incoming_norm = normalize_http_url(incoming);
    existing_norm == incoming_norm || url_base(&existing_norm) == url_base(&incoming_norm)
}

fn provenance_matches(
    existing: &ProvenanceRecord,
    origin: &InstallOrigin,
    incoming_src_url: Option<&str>,
) -> bool {
    match origin {
        InstallOrigin::Update { target_platform } => existing.platform == *target_platform,
        InstallOrigin::Subscription { sub_url } => {
            let incoming_sub = normalize_http_url(sub_url);
            normalize_optional_http_url(existing.subscription_url.as_deref()).map_or_else(
                || {
                    incoming_src_url.is_some_and(|src| {
                        url_matches(existing.src_url.as_deref(), src)
                            || url_matches(existing.declared_src_url.as_deref(), src)
                    })
                },
                |existing_sub| existing_sub == incoming_sub,
            )
        }
        InstallOrigin::Direct { src_url } => src_url.as_deref().map_or_else(
            || existing.src_url.is_none() && existing.subscription_url.is_none(),
            |src| {
                url_matches(existing.src_url.as_deref(), src)
                    || url_matches(existing.declared_src_url.as_deref(), src)
            },
        ),
    }
}

fn validate_platform_name(platform: &str) -> Result<(), String> {
    let trimmed = platform.trim();
    if trimmed.is_empty()
        || trimmed == "*"
        || trimmed == "."
        || trimmed == ".."
        || trimmed.len() > 128
        || platform.chars().any(char::is_control)
    {
        return Err(format!("invalid plugin platform name: {platform:?}"));
    }
    Ok(())
}

enum StagedPlugin {
    Unchanged {
        platform: String,
        src_url: Option<String>,
        subscription_url: Option<String>,
        provenance: ProvenanceRecord,
        origin: InstallOrigin,
    },
    Changed {
        entry: Box<Entry>,
        file_name: String,
        bytes: Vec<u8>,
        baseline: StageBaseline,
        origin: InstallOrigin,
    },
}

impl StagedPlugin {
    fn platform(&self) -> &str {
        match self {
            Self::Unchanged { platform, .. } => platform,
            Self::Changed { entry, .. } => &entry.record.platform,
        }
    }

    fn provenance(&self) -> ProvenanceRecord {
        match self {
            Self::Unchanged { provenance, .. } => provenance.clone(),
            Self::Changed { entry, .. } => ProvenanceRecord::from_persisted(&entry.record),
        }
    }

    fn merge_urls(&mut self, src_url: Option<String>, subscription_url: Option<String>) {
        let (slot_src, slot_sub) = match self {
            Self::Unchanged {
                src_url: dst_src,
                subscription_url: dst_sub,
                ..
            } => (dst_src, dst_sub),
            Self::Changed { entry, .. } => (
                &mut entry.record.src_url,
                &mut entry.record.subscription_url,
            ),
        };
        if let Some(src) = src_url {
            *slot_src = Some(src);
        }
        if let Some(sub) = subscription_url {
            *slot_sub = Some(sub);
        }
    }
}

struct StagedSlot {
    digest: u128,
    plugin: StagedPlugin,
}

#[derive(Default)]
pub(crate) struct InstallBatch {
    slots: Vec<Option<StagedSlot>>,
    by_digest: HashMap<u128, usize>,
    by_platform: HashMap<String, usize>,
}

fn ensure_origin_allowed(
    existing_prov: &ProvenanceRecord,
    origin: &InstallOrigin,
    incoming_src_url: Option<&str>,
) -> Result<(), String> {
    if let InstallOrigin::Update { target_platform } = origin
        && existing_prov.platform != *target_platform
    {
        return Err(format!(
            "更新目标与下载插件不匹配：预期 {target_platform}，实际 {}",
            existing_prov.platform
        ));
    }
    if !provenance_matches(existing_prov, origin, incoming_src_url) {
        return Err(format!(
            "同名插件冲突 ({})：已由其他来源安装",
            existing_prov.platform
        ));
    }
    Ok(())
}

fn build_staged_entry(
    core: &Core,
    kind: PluginKind,
    bytes: &[u8],
    digest: u128,
    src_url: Option<String>,
    origin: &InstallOrigin,
    batch_lookup: &InstallBatch,
) -> Result<(Box<Entry>, StageBaseline, String), String> {
    let (plugin, mut granted_hosts) =
        load_plugin_from_bytes(kind, bytes, HashMap::new(), &core.fetch_pool, &core.js_host)?;
    let mut meta = plugin.meta();
    validate_platform_name(&meta.platform)?;
    let platform = meta.platform.clone();
    if let InstallOrigin::Update { target_platform } = origin
        && platform != *target_platform
    {
        return Err(format!(
            "更新目标与下载插件不匹配：预期 {target_platform}，实际 {platform}"
        ));
    }

    let existing = batch_lookup.lookup_existing_for_staging(core, &platform);
    let (baseline, preserved_sub) = match existing {
        Some((existing_prov, baseline, preserved_sub)) => {
            if !provenance_matches(&existing_prov, origin, src_url.as_deref()) {
                return Err(format!("同名插件冲突 ({platform})：已由其他来源安装"));
            }
            (baseline, preserved_sub)
        }
        None if origin.is_update() => return Err(format!("unknown plugin: {platform}")),
        None => (
            StageBaseline {
                enabled: true,
                variables: HashMap::new(),
                preferred_quality: None,
            },
            None,
        ),
    };

    let declared_src_url = normalize_optional_http_url(meta.src_url.as_deref());
    let ext = match kind {
        PluginKind::Js => "js",
        PluginKind::Wasm => "wasm",
    };
    let file = format!("{}.{ext}", sanitize_filename(&platform));

    let final_loaded = if !baseline.enabled {
        drop(plugin);
        None
    } else if baseline.variables.is_empty() {
        Some(Arc::new(plugin))
    } else {
        plugin.set_user_variables(baseline.variables.clone())?;
        if let Some(next_hosts) = plugin.granted_hosts() {
            granted_hosts = Some(next_hosts);
        }
        meta = plugin.meta();
        Some(Arc::new(plugin))
    };

    let sub_url = origin
        .subscription_url()
        .map(str::to_owned)
        .or(preserved_sub);
    let entry = Entry {
        record: PersistedPlugin {
            platform,
            kind,
            file: file.clone(),
            enabled: baseline.enabled,
            variables: baseline.variables.clone(),
            granted_hosts,
            src_url,
            declared_src_url,
            subscription_url: sub_url,
            version: meta.version,
            author: meta.author,
            user_variables: meta.user_variables,
            supported_qualities: meta.supported_qualities,
            supported_methods: meta.supported_methods,
            preferred_quality: baseline.preferred_quality.clone(),
        },
        loaded: final_loaded,
        error: None,
        bytes_digest: Some(digest),
    };
    Ok((Box::new(entry), baseline, file))
}

impl InstallBatch {
    pub(crate) fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    pub(crate) fn stage_bytes(
        &mut self,
        core: &Core,
        bytes: &[u8],
        source: &str,
        origin: InstallOrigin,
    ) -> Result<String, String> {
        let kind = if bytes.starts_with(b"\0asm") {
            PluginKind::Wasm
        } else {
            PluginKind::Js
        };
        let src_url = is_http_url(source).then(|| normalize_http_url(source));
        let digest = bytes_digest_128(bytes);

        if let Some(&idx) = self.by_digest.get(&digest)
            && let Some(slot) = self.slots[idx].as_mut()
            && slot.digest == digest
        {
            ensure_origin_allowed(&slot.plugin.provenance(), &origin, src_url.as_deref())?;
            slot.plugin
                .merge_urls(src_url, origin.subscription_url().map(str::to_owned));
            return Ok(slot.plugin.platform().to_owned());
        }

        if let Some(prov) = core.find_unchanged_provenance_by_digest(digest) {
            ensure_origin_allowed(&prov, &origin, src_url.as_deref())?;
            let platform = prov.platform.clone();
            self.push_staged(
                digest,
                StagedPlugin::Unchanged {
                    platform: platform.clone(),
                    src_url,
                    subscription_url: origin.subscription_url().map(str::to_owned),
                    provenance: prov,
                    origin,
                },
            );
            return Ok(platform);
        }

        let (entry, baseline, file) =
            build_staged_entry(core, kind, bytes, digest, src_url, &origin, self)?;
        let platform = entry.record.platform.clone();
        self.push_staged(
            digest,
            StagedPlugin::Changed {
                entry,
                file_name: file,
                bytes: bytes.to_vec(),
                baseline,
                origin,
            },
        );
        Ok(platform)
    }

    fn lookup_existing_for_staging(
        &self,
        core: &Core,
        platform: &str,
    ) -> Option<(ProvenanceRecord, StageBaseline, Option<String>)> {
        match self
            .by_platform
            .get(platform)
            .and_then(|&idx| self.slots[idx].as_ref())
            .map(|slot| &slot.plugin)
        {
            Some(StagedPlugin::Changed { entry, .. }) => Some((
                ProvenanceRecord::from_persisted(&entry.record),
                StageBaseline {
                    enabled: entry.record.enabled,
                    variables: entry.record.variables.clone(),
                    preferred_quality: entry.record.preferred_quality.clone(),
                },
                entry.record.subscription_url.clone(),
            )),
            Some(StagedPlugin::Unchanged {
                provenance,
                subscription_url,
                ..
            }) => {
                let mut base = core.preserved_settings_for_staging(platform)?;
                base.0 = provenance.clone();
                if let Some(sub) = subscription_url {
                    base.2 = Some(sub.clone());
                }
                Some(base)
            }
            _ => core.preserved_settings_for_staging(platform),
        }
    }

    fn push_staged(&mut self, digest: u128, staged: StagedPlugin) {
        let platform = staged.platform().to_owned();
        if let Some(&prev_idx) = self.by_platform.get(&platform) {
            self.slots[prev_idx] = None;
        }
        let idx = self.slots.len();
        self.slots.push(Some(StagedSlot {
            digest,
            plugin: staged,
        }));
        self.by_digest.insert(digest, idx);
        self.by_platform.insert(platform, idx);
    }
}

fn reconcile_changed_slot(
    core: &Core,
    mut entry: Box<Entry>,
    bytes: &[u8],
    baseline: &StageBaseline,
    origin: &InstallOrigin,
    live_opt: Option<&LiveEntrySnapshot>,
    errors: &mut Vec<String>,
) -> Option<Box<Entry>> {
    let platform = entry.record.platform.clone();
    if origin.is_update() && live_opt.is_none() {
        return None;
    }
    let Some(live) = live_opt else {
        return Some(entry);
    };
    if !provenance_matches(&live.provenance, origin, entry.record.src_url.as_deref()) {
        errors.push(format!("同名插件冲突 ({platform})：已由其他来源安装"));
        return None;
    }
    if live.preferred_quality != baseline.preferred_quality {
        entry
            .record
            .preferred_quality
            .clone_from(&live.preferred_quality);
    }
    if entry.record.subscription_url.is_none() {
        entry
            .record
            .subscription_url
            .clone_from(&live.provenance.subscription_url);
    }
    if !live.enabled {
        entry.loaded = None;
        entry.record.enabled = false;
        entry.record.variables.clone_from(&live.variables);
        return Some(entry);
    }
    if entry.loaded.is_none() {
        match load_plugin_from_bytes(
            entry.record.kind,
            bytes,
            live.variables.clone(),
            &core.fetch_pool,
            &core.js_host,
        ) {
            Ok((plugin, hosts)) => {
                let meta = plugin.meta();
                apply_meta_to_record(&mut entry.record, &meta);
                entry.record.granted_hosts = hosts;
                entry.record.enabled = true;
                entry.record.variables.clone_from(&live.variables);
                entry.loaded = Some(Arc::new(plugin));
                entry.error = None;
            }
            Err(err) => {
                entry.record.enabled = false;
                entry.record.variables.clone_from(&live.variables);
                entry.loaded = None;
                entry.error = Some(err);
            }
        }
        return Some(entry);
    }
    if live.variables != baseline.variables
        && let Some(ref plugin) = entry.loaded
    {
        if let Err(err) = plugin.set_user_variables(live.variables.clone()) {
            errors.push(format!("{platform}: {err}"));
            return None;
        }
        let meta = plugin.meta();
        apply_meta_to_record(&mut entry.record, &meta);
        if let Some(hosts) = plugin.granted_hosts() {
            entry.record.granted_hosts = Some(hosts);
        }
        entry.record.variables.clone_from(&live.variables);
    }
    Some(entry)
}

fn apply_ready_installs(
    state: &mut crate::registry::RegistryState,
    ready: Vec<StagedPlugin>,
) -> (Vec<String>, bool) {
    let mut any_changed = false;
    let mut rebuilt_needed = false;
    let mut old_files = Vec::new();
    let mut by_platform: HashMap<String, usize> = HashMap::with_capacity(state.items.len());
    for (idx, entry) in state.items.iter().enumerate() {
        by_platform.insert(entry.record.platform.clone(), idx);
    }

    for item in ready {
        match item {
            StagedPlugin::Unchanged {
                platform,
                src_url,
                subscription_url,
                ..
            } => {
                if let Some(&idx) = by_platform.get(&platform) {
                    let entry = &mut state.items[idx];
                    if let Some(ref src) = src_url
                        && entry.record.src_url.as_deref() != Some(src.as_str())
                    {
                        entry.record.src_url = Some(src.clone());
                        any_changed = true;
                    }
                    if let Some(ref sub) = subscription_url
                        && entry.record.subscription_url.as_deref() != Some(sub.as_str())
                    {
                        entry.record.subscription_url = Some(sub.clone());
                        any_changed = true;
                    }
                }
            }
            StagedPlugin::Changed { entry, .. } => {
                let platform = entry.record.platform.clone();
                let new_file = entry.record.file.clone();
                if let Some(&idx) = by_platform.get(&platform) {
                    let old_file = state.items[idx].record.file.clone();
                    state.items[idx] = *entry;
                    if old_file != new_file && is_plain_filename(&old_file) {
                        old_files.push(old_file);
                    }
                } else {
                    let idx = state.items.len();
                    state.items.push(*entry);
                    by_platform.insert(platform, idx);
                }
                any_changed = true;
                rebuilt_needed = true;
            }
        }
    }
    if rebuilt_needed {
        state.rebuild_digest_index();
    }
    (old_files, any_changed)
}

impl Core {
    fn find_unchanged_provenance_by_digest(&self, digest: u128) -> Option<ProvenanceRecord> {
        let guard = self.entries.lock().expect("core entries lock poisoned");
        guard
            .find_unchanged_idx(digest)
            .map(|idx| ProvenanceRecord::from_persisted(&guard.items[idx].record))
    }

    fn preserved_settings_for_staging(
        &self,
        platform: &str,
    ) -> Option<(ProvenanceRecord, StageBaseline, Option<String>)> {
        let guard = self.entries.lock().expect("core entries lock poisoned");
        guard
            .items
            .iter()
            .find(|e| e.record.platform == platform)
            .map(|e| {
                (
                    ProvenanceRecord::from_persisted(&e.record),
                    StageBaseline {
                        enabled: e.record.enabled,
                        variables: e.record.variables.clone(),
                        preferred_quality: e.record.preferred_quality.clone(),
                    },
                    e.record.subscription_url.clone(),
                )
            })
    }

    pub(crate) fn commit_install_batch(
        &self,
        batch: InstallBatch,
        errors: &mut Vec<String>,
    ) -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }

        let manifest_guard = self
            .manifest_lock
            .lock()
            .expect("core manifest lock poisoned");
        let live_snapshot: HashMap<String, LiveEntrySnapshot> = {
            let guard = self.entries.lock().expect("core entries lock poisoned");
            guard
                .items
                .iter()
                .map(|e| {
                    (
                        e.record.platform.clone(),
                        LiveEntrySnapshot {
                            provenance: ProvenanceRecord::from_persisted(&e.record),
                            enabled: e.record.enabled,
                            variables: e.record.variables.clone(),
                            preferred_quality: e.record.preferred_quality.clone(),
                        },
                    )
                })
                .collect()
        };

        let mut ready = Vec::with_capacity(batch.slots.len());
        for slot in batch.slots.into_iter().flatten() {
            match slot.plugin {
                StagedPlugin::Changed {
                    entry,
                    file_name,
                    bytes,
                    baseline,
                    origin,
                } => {
                    let live_opt = live_snapshot.get(&entry.record.platform);
                    let Some(reconciled) = reconcile_changed_slot(
                        self, entry, &bytes, &baseline, &origin, live_opt, errors,
                    ) else {
                        continue;
                    };
                    let target_path = self.plugins_dir.join(&file_name);
                    if let Err(err) = atomic_write_bytes(&target_path, &bytes) {
                        errors.push(format!("{}: {err}", reconciled.record.platform));
                        continue;
                    }
                    ready.push(StagedPlugin::Changed {
                        entry: reconciled,
                        file_name,
                        bytes: Vec::new(),
                        baseline,
                        origin,
                    });
                }
                StagedPlugin::Unchanged {
                    platform,
                    src_url,
                    subscription_url,
                    provenance,
                    origin,
                } => {
                    let Some(live) = live_snapshot.get(&platform) else {
                        continue;
                    };
                    if !provenance_matches(&live.provenance, &origin, src_url.as_deref()) {
                        errors.push(format!("同名插件冲突 ({platform})：已由其他来源安装"));
                        continue;
                    }
                    ready.push(StagedPlugin::Unchanged {
                        platform,
                        src_url,
                        subscription_url,
                        provenance,
                        origin,
                    });
                }
            }
        }
        if ready.is_empty() {
            return Ok(());
        }

        let old_files_to_remove = self
            .mutate_and_save_entries_locked(&manifest_guard, |state| {
                Ok(apply_ready_installs(state, ready))
            })?;
        drop(manifest_guard);

        for old_file in old_files_to_remove {
            let old_path = self.plugins_dir.join(old_file);
            if ensure_no_symlink(&old_path).is_ok() {
                let _ = fs::remove_file(old_path);
            }
        }
        Ok(())
    }

    pub(crate) fn install(&self, url_or_path: &str) -> Result<Vec<PluginListItem>, String> {
        let trimmed = url_or_path.trim();
        let is_remote = is_http_url(trimmed);
        let normalized_source = is_remote.then(|| normalize_http_url(trimmed));
        let bytes = read_source_bytes(trimmed)?;
        let source_path = trimmed.split(['?', '#']).next().unwrap_or("");
        let is_json_path = Path::new(source_path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));

        if !bytes.starts_with(b"\0asm")
            && (is_json_path || parse_subscription_urls(&bytes).is_some())
        {
            return Err("检测到订阅 JSON 清单，请点击「订阅管理」添加订阅".to_owned());
        }

        let origin = InstallOrigin::Direct {
            src_url: normalized_source.clone(),
        };
        let mut batch = InstallBatch::default();
        batch.stage_bytes(
            self,
            &bytes,
            normalized_source.as_deref().unwrap_or(trimmed),
            origin,
        )?;
        let mut errors = Vec::new();
        self.commit_install_batch(batch, &mut errors)?;
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        Ok(self.list_items())
    }

    fn prepare_update_plugin(
        &self,
        platform: &str,
        sub_cache: &mut HashMap<String, Option<SubUrlIndex>>,
        batch: &mut InstallBatch,
    ) -> Result<(), String> {
        let (sub_url, declared_src_url, src_url) = {
            let guard = self.entries.lock().expect("core entries lock poisoned");
            let entry = guard
                .items
                .iter()
                .find(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            let sub_url = entry.record.subscription_url.clone();
            let declared_src_url = entry.record.declared_src_url.clone();
            let src_url = entry.record.src_url.clone();
            drop(guard);
            (sub_url, declared_src_url, src_url)
        };

        let mut candidates = Vec::new();
        if let Some(ref sub) = sub_url
            && is_http_url(sub)
        {
            let index_opt = sub_cache.entry(sub.clone()).or_insert_with(|| {
                fetch_http_bytes_limited(sub, true, MAX_SUBSCRIPTION_BYTES)
                    .ok()
                    .and_then(|b| parse_subscription_urls(&b))
                    .map(|urls| build_subscription_url_index(&urls))
            });
            if let Some(index) = index_opt
                && let Some(matched) = find_first_matching_subscription_url(
                    index,
                    src_url.as_deref(),
                    declared_src_url.as_deref(),
                )
            {
                push_unique_http(&mut candidates, Some(matched));
            }
        }
        push_unique_http(&mut candidates, declared_src_url.as_deref());
        push_unique_http(&mut candidates, src_url.as_deref());

        let mut first_err: Option<String> = None;
        let origin = InstallOrigin::Update {
            target_platform: platform.to_owned(),
        };
        for url in candidates {
            match fetch_http_bytes(&url, true)
                .and_then(|b| batch.stage_bytes(self, &b, &url, origin.clone()))
            {
                Ok(_) => return Ok(()),
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        Err(first_err.unwrap_or_else(|| "该插件没有可用的远程更新地址".to_owned()))
    }

    pub(crate) fn update_plugin(&self, platform: &str) -> Result<Vec<PluginListItem>, String> {
        let mut sub_cache = HashMap::new();
        let mut batch = InstallBatch::default();
        self.prepare_update_plugin(platform, &mut sub_cache, &mut batch)?;
        let mut errors = Vec::new();
        self.commit_install_batch(batch, &mut errors)?;
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        Ok(self.list_items())
    }

    pub(crate) fn update_all(&self) -> Result<Vec<PluginListItem>, String> {
        let targets: Vec<String> = {
            let guard = self.entries.lock().expect("core entries lock poisoned");
            guard
                .items
                .iter()
                .filter(|e| is_updatable(&e.record))
                .map(|e| e.record.platform.clone())
                .collect()
        };

        let mut sub_cache = HashMap::new();
        let mut batch = InstallBatch::default();
        let mut errors = Vec::new();
        for platform in targets {
            if let Err(err) = self.prepare_update_plugin(&platform, &mut sub_cache, &mut batch) {
                errors.push(format!("{platform}: {err}"));
            }
        }
        if let Err(err) = self.commit_install_batch(batch, &mut errors) {
            errors.push(err);
        }
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        Ok(self.list_items())
    }
}

fn build_subscription_url_index(urls: &[String]) -> SubUrlIndex {
    let mut index = HashMap::new();
    for (pos, url) in urls.iter().enumerate() {
        if !is_http_url(url) {
            continue;
        }
        index
            .entry(url_base(url).to_owned())
            .or_insert_with(|| (pos, url.clone()));
    }
    index
}

fn find_first_matching_subscription_url<'a>(
    index: &'a SubUrlIndex,
    src_url: Option<&str>,
    declared_src_url: Option<&str>,
) -> Option<&'a str> {
    let m1 = src_url.and_then(|s| index.get(url_base(s)));
    let m2 = declared_src_url.and_then(|d| index.get(url_base(d)));
    match (m1, m2) {
        (Some((p1, u1)), Some((p2, u2))) => Some(if p1 <= p2 { u1.as_str() } else { u2.as_str() }),
        (Some((_, u)), None) | (None, Some((_, u))) => Some(u.as_str()),
        (None, None) => None,
    }
}
