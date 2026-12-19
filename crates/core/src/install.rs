use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::net::{
    MAX_SUBSCRIPTION_BYTES, fetch_http_bytes, fetch_http_bytes_limited, is_http_url,
    normalize_http_url, normalize_optional_http_url, push_unique_http, read_source_bytes, url_base,
};
use crate::registry::Core;
use crate::runtime::{LoadedPlugin, bytes_digest_128, is_updatable, load_plugin_from_bytes};
use crate::storage::{atomic_write_bytes, ensure_no_symlink, is_plain_filename, sanitize_filename};
use crate::subscriptions::parse_subscription_urls;
use crate::types::{Entry, PersistedPlugin, PluginKind, PluginListItem};

type SubUrlIndex = HashMap<String, (usize, String)>;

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

pub(crate) enum StagedPlugin {
    Unchanged {
        platform: String,
        src_url: Option<String>,
        subscription_url: Option<String>,
    },
    Changed {
        entry: Box<Entry>,
        file_name: String,
        bytes: Vec<u8>,
    },
}

impl StagedPlugin {
    fn platform(&self) -> &str {
        match self {
            Self::Unchanged { platform, .. } => platform,
            Self::Changed { entry, .. } => &entry.record.platform,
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

impl InstallBatch {
    pub(crate) fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    pub(crate) fn stage_bytes(
        &mut self,
        core: &Core,
        bytes: &[u8],
        source: &str,
        subscription_url: Option<String>,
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
            slot.plugin.merge_urls(src_url, subscription_url);
            return Ok(slot.plugin.platform().to_owned());
        }

        if let Some(platform) = core.find_unchanged_platform_by_digest(digest) {
            self.push_staged(
                digest,
                StagedPlugin::Unchanged {
                    platform: platform.clone(),
                    src_url,
                    subscription_url,
                },
            );
            return Ok(platform);
        }

        let (plugin, mut granted_hosts) =
            load_plugin_from_bytes(kind, bytes, HashMap::new(), &core.fetch_pool, &core.js_host)?;
        let mut meta = plugin.meta();
        validate_platform_name(&meta.platform)?;
        let platform = meta.platform.clone();
        let declared_src_url = normalize_optional_http_url(meta.src_url.as_deref());
        let ext = match kind {
            PluginKind::Js => "js",
            PluginKind::Wasm => "wasm",
        };
        let file = format!("{}.{ext}", sanitize_filename(&platform));

        let (preserved_vars, preserved_enabled, preserved_sub, preserved_quality) =
            self.preserved_settings(core, &platform);

        let final_loaded = if !preserved_enabled {
            drop(plugin);
            None
        } else if preserved_vars.is_empty() {
            Some(Arc::new(plugin))
        } else {
            plugin.set_user_variables(preserved_vars.clone())?;
            if let LoadedPlugin::Wasm(ref w) = plugin {
                granted_hosts = Some(w.granted_hosts());
            }
            meta = plugin.meta();
            Some(Arc::new(plugin))
        };

        let entry = Entry {
            record: PersistedPlugin {
                platform: platform.clone(),
                kind,
                file: file.clone(),
                enabled: preserved_enabled,
                variables: preserved_vars,
                granted_hosts,
                src_url,
                declared_src_url,
                subscription_url: subscription_url.or(preserved_sub),
                version: meta.version,
                author: meta.author,
                user_variables: meta.user_variables,
                supported_qualities: meta.supported_qualities,
                supported_methods: meta.supported_methods,
                preferred_quality: preserved_quality,
            },
            loaded: final_loaded,
            error: None,
            bytes_digest: Some(digest),
        };

        self.push_staged(
            digest,
            StagedPlugin::Changed {
                entry: Box::new(entry),
                file_name: file,
                bytes: bytes.to_vec(),
            },
        );
        Ok(platform)
    }

    fn preserved_settings(
        &self,
        core: &Core,
        platform: &str,
    ) -> (
        HashMap<String, String>,
        bool,
        Option<String>,
        Option<String>,
    ) {
        match self
            .by_platform
            .get(platform)
            .and_then(|&idx| self.slots[idx].as_ref())
            .map(|slot| &slot.plugin)
        {
            Some(StagedPlugin::Changed { entry, .. }) => (
                entry.record.variables.clone(),
                entry.record.enabled,
                entry.record.subscription_url.clone(),
                entry.record.preferred_quality.clone(),
            ),
            Some(StagedPlugin::Unchanged {
                subscription_url: Some(sub),
                ..
            }) => {
                let mut base = core.preserved_settings(platform);
                base.2 = Some(sub.clone());
                base
            }
            _ => core.preserved_settings(platform),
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

impl Core {
    fn find_unchanged_platform_by_digest(&self, digest: u128) -> Option<String> {
        let guard = self.entries.lock().expect("core entries lock poisoned");
        guard
            .find_unchanged_idx(digest)
            .map(|idx| guard.items[idx].record.platform.clone())
    }

    fn preserved_settings(
        &self,
        platform: &str,
    ) -> (
        HashMap<String, String>,
        bool,
        Option<String>,
        Option<String>,
    ) {
        let guard = self.entries.lock().expect("core entries lock poisoned");
        guard
            .items
            .iter()
            .find(|e| e.record.platform == platform)
            .map_or_else(
                || (HashMap::new(), true, None, None),
                |e| {
                    (
                        e.record.variables.clone(),
                        e.record.enabled,
                        e.record.subscription_url.clone(),
                        e.record.preferred_quality.clone(),
                    )
                },
            )
    }

    pub(crate) fn commit_install_batch(
        &self,
        batch: InstallBatch,
        errors: &mut Vec<String>,
    ) -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }

        let mut ready = Vec::with_capacity(batch.slots.len());
        for slot in batch.slots.into_iter().flatten() {
            match slot.plugin {
                StagedPlugin::Changed {
                    entry,
                    file_name,
                    bytes,
                } => {
                    let target_path = self.plugins_dir.join(&file_name);
                    if let Err(err) = atomic_write_bytes(&target_path, &bytes) {
                        errors.push(format!("{}: {err}", entry.record.platform));
                        continue;
                    }
                    ready.push(StagedPlugin::Changed {
                        entry,
                        file_name,
                        bytes: Vec::new(),
                    });
                }
                unchanged @ StagedPlugin::Unchanged { .. } => ready.push(unchanged),
            }
        }
        if ready.is_empty() {
            return Ok(());
        }

        let old_files_to_remove = self.mutate_and_save_entries(|state| {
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
            Ok((old_files, any_changed))
        })?;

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

        let mut batch = InstallBatch::default();
        batch.stage_bytes(
            self,
            &bytes,
            normalized_source.as_deref().unwrap_or(trimmed),
            None,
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
        for url in candidates {
            match fetch_http_bytes(&url, true)
                .and_then(|b| batch.stage_bytes(self, &b, &url, sub_url.clone()))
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
