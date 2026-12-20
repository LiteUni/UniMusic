use std::collections::HashMap;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpmc};

use plugin_js::{FetchPool, JsHost};
use plugin_types::MediaSourceResponse;

use crate::cache::{AudioCache, CacheRequest};
use crate::net::{is_cacheable_media_url, normalize_optional_http_url};
use crate::runtime::{
    EntryLoadError, LoadedEntryRuntime, LoadedPlugin, apply_meta_to_record, is_updatable,
    load_entry_runtime,
};
use crate::storage::{
    ensure_no_symlink, is_plain_filename, read_manifest, read_subscriptions, save_manifest_records,
    save_subscriptions,
};
use crate::types::{
    CacheStatsDto, Entry, PersistedPlugin, PluginListItem, SubscriptionRecord, track_cache_id_cow,
};

type CoreJob = Box<dyn FnOnce() + Send>;

pub(crate) struct TaskPool {
    tx: mpmc::Sender<CoreJob>,
}

impl TaskPool {
    fn new(prefix: &str, workers: usize) -> Self {
        let (tx, rx) = mpmc::channel::<CoreJob>();
        for idx in 0..workers.max(1) {
            let rx = rx.clone();
            std::thread::Builder::new()
                .name(format!("{prefix}-{idx}"))
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        job();
                    }
                })
                .expect("spawn core worker");
        }
        Self { tx }
    }

    pub(crate) fn execute(&self, job: impl FnOnce() + Send + 'static) {
        let _ = self.tx.send(Box::new(job));
    }
}

pub(crate) struct RegistryState {
    pub(crate) items: Vec<Entry>,
    pub(crate) by_digest: HashMap<u128, usize>,
}

impl RegistryState {
    fn new(items: Vec<Entry>) -> Self {
        let mut state = Self {
            items,
            by_digest: HashMap::new(),
        };
        state.rebuild_digest_index();
        state
    }

    pub(crate) fn rebuild_digest_index(&mut self) {
        self.by_digest.clear();
        self.by_digest.reserve(self.items.len());
        for (idx, entry) in self.items.iter().enumerate() {
            if (!entry.record.enabled || entry.loaded.is_some())
                && let Some(digest) = entry.bytes_digest
            {
                self.by_digest.entry(digest).or_insert(idx);
            }
        }
    }

    pub(crate) fn find_unchanged_idx(&self, digest: u128) -> Option<usize> {
        let &idx = self.by_digest.get(&digest)?;
        let entry = self.items.get(idx)?;
        ((!entry.record.enabled || entry.loaded.is_some()) && entry.bytes_digest == Some(digest))
            .then_some(idx)
    }
}

pub(crate) struct CoreShared {
    pub(crate) plugins_dir: PathBuf,
    pub(crate) fetch_pool: FetchPool,
    pub(crate) js_host: JsHost,
    pub(crate) entries: Mutex<RegistryState>,
    pub(crate) manifest_lock: Mutex<()>,
    startup_ready: (Mutex<bool>, Condvar),
    stopped: AtomicBool,
}

pub(crate) struct Core {
    shared: Arc<CoreShared>,
    pub(crate) cache: Arc<AudioCache>,
    pub(crate) task_pool: TaskPool,
    pub(crate) bulk_pool: TaskPool,
    pub(crate) subscriptions: Mutex<Vec<SubscriptionRecord>>,
    pub(crate) subs_lock: Mutex<()>,
}

impl Deref for Core {
    type Target = CoreShared;

    fn deref(&self) -> &Self::Target {
        &self.shared
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        self.cache.shutdown();
    }
}

pub(crate) fn build_list_items(entries: &[Entry]) -> Vec<PluginListItem> {
    entries
        .iter()
        .map(|entry| PluginListItem {
            platform: entry.record.platform.clone(),
            version: entry.record.version.clone(),
            author: entry.record.author.clone(),
            kind: entry.record.kind,
            enabled: entry.record.enabled,
            user_variables: entry.record.user_variables.clone(),
            variables: entry.record.variables.clone(),
            supported_qualities: entry.record.supported_qualities.clone(),
            supported_methods: entry.record.supported_methods.clone(),
            preferred_quality: entry.record.preferred_quality.clone(),
            updatable: is_updatable(&entry.record),
            error: entry.error.clone(),
        })
        .collect()
}

fn snapshot_records(entries: &[Entry]) -> Vec<PersistedPlugin> {
    entries.iter().map(|e| e.record.clone()).collect()
}

struct StartupReadyGuard<'a>(&'a (Mutex<bool>, Condvar));

impl Drop for StartupReadyGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.0.0.lock().expect("core startup_ready lock poisoned");
        *guard = true;
        drop(guard);
        self.0.1.notify_all();
    }
}

fn reconcile_warmed_entry(
    shared: &CoreShared,
    platform: &str,
    snapshot_kind: crate::types::PluginKind,
    snapshot_file: &str,
    snapshot_vars: &HashMap<String, String>,
    mut load_res: Result<LoadedEntryRuntime, EntryLoadError>,
) {
    let _manifest_guard = shared
        .manifest_lock
        .lock()
        .expect("core manifest lock poisoned");
    if shared.stopped.load(Ordering::Acquire) {
        return;
    }

    let pending_vars = {
        let guard = shared.entries.lock().expect("core entries lock poisoned");
        let matched = guard
            .items
            .iter()
            .find(|e| e.record.platform == platform)
            .filter(|entry| {
                entry.record.enabled
                    && entry.loaded.is_none()
                    && entry.record.kind == snapshot_kind
                    && entry.record.file == snapshot_file
            });
        let Some(entry) = matched else {
            return;
        };
        let vars =
            (entry.record.variables != *snapshot_vars).then(|| entry.record.variables.clone());
        drop(guard);
        vars
    };

    if let Some(live_vars) = pending_vars
        && let Ok(LoadedEntryRuntime {
            plugin,
            hosts,
            digest,
        }) = load_res
    {
        match plugin.set_user_variables(live_vars) {
            Ok(()) => {
                let next_hosts = plugin.granted_hosts().or(hosts);
                load_res = Ok(LoadedEntryRuntime {
                    plugin,
                    hosts: next_hosts,
                    digest,
                });
            }
            Err(message) => {
                load_res = Err(EntryLoadError {
                    digest: Some(digest),
                    message,
                });
            }
        }
    }

    let mut guard = shared.entries.lock().expect("core entries lock poisoned");
    let Some(idx) = guard
        .items
        .iter()
        .position(|e| e.record.platform == platform)
    else {
        return;
    };
    let entry = &mut guard.items[idx];
    if !entry.record.enabled
        || entry.loaded.is_some()
        || entry.record.kind != snapshot_kind
        || entry.record.file != snapshot_file
    {
        return;
    }
    match load_res {
        Ok(LoadedEntryRuntime {
            plugin,
            hosts,
            digest,
        }) => {
            let meta = plugin.meta();
            apply_meta_to_record(&mut entry.record, &meta);
            entry.record.granted_hosts = hosts;
            entry.loaded = Some(Arc::new(plugin));
            entry.error = None;
            entry.bytes_digest = Some(digest);
        }
        Err(EntryLoadError { digest, message }) => {
            entry.loaded = None;
            entry.error = Some(message);
            if let Some(d) = digest {
                entry.bytes_digest = Some(d);
            }
        }
    }
    guard.rebuild_digest_index();
    drop(guard);
}

fn warmup_enabled_plugins(shared: &CoreShared, targets: Vec<String>) {
    let _ready_guard = StartupReadyGuard(&shared.startup_ready);
    for platform in targets {
        if shared.stopped.load(Ordering::Acquire) {
            break;
        }
        let snapshot = {
            let guard = shared.entries.lock().expect("core entries lock poisoned");
            guard
                .items
                .iter()
                .find(|e| e.record.platform == platform)
                .filter(|e| e.record.enabled && e.loaded.is_none())
                .map(|e| {
                    (
                        e.record.kind,
                        e.record.file.clone(),
                        e.record.variables.clone(),
                    )
                })
        };
        let Some((kind, file, vars)) = snapshot else {
            continue;
        };
        let load_res = load_entry_runtime(
            &shared.plugins_dir,
            kind,
            &file,
            vars.clone(),
            &shared.fetch_pool,
            &shared.js_host,
        );
        reconcile_warmed_entry(shared, &platform, kind, &file, &vars, load_res);
    }
}

impl CoreShared {
    pub(crate) fn wait_startup_ready(&self) {
        let (lock, cv) = &self.startup_ready;
        let mut guard = lock.lock().expect("core startup_ready lock poisoned");
        while !*guard {
            guard = cv
                .wait(guard)
                .expect("core startup_ready condvar wait failed");
        }
        drop(guard);
    }

    pub(crate) fn mutate_and_save_entries_locked<R>(
        &self,
        _manifest_guard: &MutexGuard<'_, ()>,
        f: impl FnOnce(&mut RegistryState) -> Result<(R, bool), String>,
    ) -> Result<R, String> {
        let (result, snapshot) = {
            let mut guard = self.entries.lock().expect("core entries lock poisoned");
            let (result, changed) = f(&mut guard)?;
            let snapshot = changed.then(|| snapshot_records(&guard.items));
            drop(guard);
            (result, snapshot)
        };
        if let Some(records) = snapshot {
            save_manifest_records(&self.plugins_dir, &records)?;
        }
        Ok(result)
    }
}

impl Core {
    pub(crate) fn open(data_dir: &Path) -> Self {
        let plugins_dir = data_dir.join("plugins");
        let _ = fs::create_dir_all(&plugins_dir);
        let fetch_pool = FetchPool::new(4);
        let js_host = JsHost::spawn(fetch_pool.clone());
        let cache = AudioCache::open(data_dir);
        let task_pool = TaskPool::new("unimusic-core", 6);
        let bulk_pool = TaskPool::new("unimusic-bulk", 3);
        let records = read_manifest(&plugins_dir);
        let mut subscriptions = read_subscriptions(&plugins_dir);
        let initial_sub_count = subscriptions.len();
        let mut entries = Vec::with_capacity(records.len());
        let mut warmup_targets = Vec::new();

        for record in records {
            if let Some(sub_url) = normalize_optional_http_url(record.subscription_url.as_deref())
                && !subscriptions.iter().any(|s| s.url == sub_url)
            {
                subscriptions.push(SubscriptionRecord {
                    name: String::new(),
                    url: sub_url,
                });
            }
            if record.enabled {
                warmup_targets.push(record.platform.clone());
            }
            entries.push(Entry {
                record,
                loaded: None,
                error: None,
                bytes_digest: None,
            });
        }

        let backfilled = subscriptions.len() != initial_sub_count;
        let has_warmup = !warmup_targets.is_empty();
        let shared = Arc::new(CoreShared {
            plugins_dir,
            fetch_pool,
            js_host,
            entries: Mutex::new(RegistryState::new(entries)),
            manifest_lock: Mutex::new(()),
            startup_ready: (Mutex::new(!has_warmup), Condvar::new()),
            stopped: AtomicBool::new(false),
        });
        if has_warmup {
            let warmup_shared = Arc::clone(&shared);
            bulk_pool.execute(move || {
                warmup_enabled_plugins(&warmup_shared, warmup_targets);
            });
        }
        let core = Self {
            shared,
            cache,
            task_pool,
            bulk_pool,
            subscriptions: Mutex::new(subscriptions),
            subs_lock: Mutex::new(()),
        };
        if backfilled {
            let _subs_guard = core
                .subs_lock
                .lock()
                .expect("core subscriptions write lock poisoned");
            let snapshot = {
                let subs = core
                    .subscriptions
                    .lock()
                    .expect("core subscriptions lock poisoned");
                subs.clone()
            };
            let _ = save_subscriptions(&core.plugins_dir, &snapshot);
        }
        core
    }

    pub(crate) fn mutate_and_save_entries<R>(
        &self,
        f: impl FnOnce(&mut RegistryState) -> Result<(R, bool), String>,
    ) -> Result<R, String> {
        // Lock ordering: always acquire manifest_lock before entries so entries lock is never held across disk I/O
        let manifest_guard = self
            .manifest_lock
            .lock()
            .expect("core manifest lock poisoned");
        self.mutate_and_save_entries_locked(&manifest_guard, f)
    }

    pub(crate) fn list_items(&self) -> Vec<PluginListItem> {
        let guard = self.entries.lock().expect("core entries lock poisoned");
        build_list_items(&guard.items)
    }

    pub(crate) fn set_enabled(
        &self,
        platform: &str,
        enabled: bool,
    ) -> Result<Vec<PluginListItem>, String> {
        if !enabled {
            return self.mutate_and_save_entries(|state| {
                let idx = state
                    .items
                    .iter()
                    .position(|e| e.record.platform == platform)
                    .ok_or_else(|| format!("unknown plugin: {platform}"))?;
                state.items[idx].record.enabled = false;
                state.items[idx].loaded = None;
                state.items[idx].error = None;
                state.rebuild_digest_index();
                Ok((build_list_items(&state.items), true))
            });
        }

        let manifest_guard = self
            .manifest_lock
            .lock()
            .expect("core manifest lock poisoned");
        let (kind, file, vars) = {
            let guard = self.entries.lock().expect("core entries lock poisoned");
            let entry = guard
                .items
                .iter()
                .find(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            if entry.record.enabled && entry.loaded.is_some() {
                return Ok(build_list_items(&guard.items));
            }
            let kind = entry.record.kind;
            let file = entry.record.file.clone();
            let vars = entry.record.variables.clone();
            drop(guard);
            (kind, file, vars)
        };

        let loaded_res = load_entry_runtime(
            &self.plugins_dir,
            kind,
            &file,
            vars,
            &self.fetch_pool,
            &self.js_host,
        );

        match loaded_res {
            Ok(LoadedEntryRuntime {
                plugin,
                hosts,
                digest,
            }) => self.mutate_and_save_entries_locked(&manifest_guard, |state| {
                let idx = state
                    .items
                    .iter()
                    .position(|e| e.record.platform == platform)
                    .ok_or_else(|| format!("unknown plugin: {platform}"))?;
                let meta = plugin.meta();
                apply_meta_to_record(&mut state.items[idx].record, &meta);
                state.items[idx].record.granted_hosts = hosts;
                state.items[idx].record.enabled = true;
                state.items[idx].loaded = Some(Arc::new(plugin));
                state.items[idx].error = None;
                state.items[idx].bytes_digest = Some(digest);
                state.rebuild_digest_index();
                Ok((build_list_items(&state.items), true))
            }),
            Err(EntryLoadError { digest, message }) => {
                self.mutate_and_save_entries_locked(&manifest_guard, |state| {
                    let idx = state
                        .items
                        .iter()
                        .position(|e| e.record.platform == platform)
                        .ok_or_else(|| format!("unknown plugin: {platform}"))?;
                    state.items[idx].record.enabled = false;
                    state.items[idx].loaded = None;
                    state.items[idx].error = Some(message.clone());
                    if let Some(d) = digest {
                        state.items[idx].bytes_digest = Some(d);
                    }
                    state.rebuild_digest_index();
                    Ok(((), true))
                })?;
                Err(message)
            }
        }
    }

    pub(crate) fn remove(&self, platform: &str) -> Result<Vec<PluginListItem>, String> {
        let (items, removed_file) = self.mutate_and_save_entries(|state| {
            let idx = state
                .items
                .iter()
                .position(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            let removed = state.items.remove(idx);
            state.rebuild_digest_index();
            Ok(((build_list_items(&state.items), removed.record.file), true))
        })?;
        if is_plain_filename(&removed_file) {
            let path = self.plugins_dir.join(&removed_file);
            if ensure_no_symlink(&path).is_ok() {
                let _ = fs::remove_file(path);
            }
        }
        Ok(items)
    }

    pub(crate) fn set_variables(
        &self,
        platform: &str,
        json_vars: &str,
    ) -> Result<Vec<PluginListItem>, String> {
        let vars: HashMap<String, String> =
            serde_json::from_str(json_vars).map_err(|e| format!("invalid variables JSON: {e}"))?;
        self.wait_startup_ready();

        let manifest_guard = self
            .manifest_lock
            .lock()
            .expect("core manifest lock poisoned");
        let loaded = {
            let guard = self.entries.lock().expect("core entries lock poisoned");
            let entry = guard
                .items
                .iter()
                .find(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            let loaded = entry.loaded.clone();
            drop(guard);
            loaded
        };

        let (meta, hosts) = if let Some(plugin) = loaded {
            plugin.set_user_variables(vars.clone())?;
            (Some(plugin.meta()), plugin.granted_hosts())
        } else {
            (None, None)
        };
        self.mutate_and_save_entries_locked(&manifest_guard, |state| {
            let idx = state
                .items
                .iter()
                .position(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            state.items[idx].record.variables = vars;
            if let Some(ref m) = meta {
                apply_meta_to_record(&mut state.items[idx].record, m);
            }
            if let Some(h) = hosts {
                state.items[idx].record.granted_hosts = Some(h);
            }
            Ok((build_list_items(&state.items), true))
        })
    }

    pub(crate) fn set_preferred_quality(
        &self,
        platform: &str,
        quality: &str,
    ) -> Result<Vec<PluginListItem>, String> {
        let trimmed = quality.trim();
        let next = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        self.mutate_and_save_entries(|state| {
            let idx = state
                .items
                .iter()
                .position(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            let changed = state.items[idx].record.preferred_quality != next;
            if changed {
                state.items[idx].record.preferred_quality = next;
            }
            Ok((build_list_items(&state.items), changed))
        })
    }

    pub(crate) fn move_plugin(
        &self,
        platform: &str,
        new_index: i64,
    ) -> Result<Vec<PluginListItem>, String> {
        self.mutate_and_save_entries(|state| {
            let old_idx = state
                .items
                .iter()
                .position(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            let max_idx = state.items.len().saturating_sub(1);
            let clamped = usize::try_from(new_index.max(0))
                .unwrap_or(max_idx)
                .min(max_idx);
            let changed = old_idx != clamped;
            if changed {
                let item = state.items.remove(old_idx);
                state.items.insert(clamped, item);
                state.rebuild_digest_index();
            }
            Ok((build_list_items(&state.items), changed))
        })
    }

    pub(crate) fn enabled_plugins(&self, platform: &str) -> Vec<(String, Arc<LoadedPlugin>)> {
        self.wait_startup_ready();
        let guard = self.entries.lock().expect("core entries lock poisoned");
        guard
            .items
            .iter()
            .filter(|e| e.record.enabled && (platform == "*" || e.record.platform == platform))
            .filter_map(|e| {
                e.loaded
                    .as_ref()
                    .map(|p| (e.record.platform.clone(), Arc::clone(p)))
            })
            .collect()
    }

    pub(crate) fn enabled_plugins_with_method(
        &self,
        method: &str,
    ) -> Vec<(String, Arc<LoadedPlugin>)> {
        self.wait_startup_ready();
        let guard = self.entries.lock().expect("core entries lock poisoned");
        guard
            .items
            .iter()
            .filter(|e| e.record.enabled && e.record.supported_methods.iter().any(|m| m == method))
            .filter_map(|e| {
                e.loaded
                    .as_ref()
                    .map(|p| (e.record.platform.clone(), Arc::clone(p)))
            })
            .collect()
    }

    pub(crate) fn get_loaded(&self, platform: &str) -> Result<Arc<LoadedPlugin>, String> {
        self.wait_startup_ready();
        let guard = self.entries.lock().expect("core entries lock poisoned");
        let entry = guard
            .items
            .iter()
            .find(|e| e.record.platform == platform)
            .ok_or_else(|| format!("unknown plugin: {platform}"))?;
        if !entry.record.enabled {
            return Err(format!("plugin {platform} is disabled"));
        }
        let loaded = entry.loaded.clone();
        let err = entry.error.clone();
        drop(guard);
        loaded.ok_or_else(|| err.unwrap_or_else(|| format!("plugin {platform} not loaded")))
    }

    pub(crate) fn media_source(
        &self,
        platform: &str,
        raw_item: &str,
        quality: &str,
    ) -> Result<Option<MediaSourceResponse>, String> {
        let item: serde_json::Value =
            serde_json::from_str(raw_item).map_err(|e| format!("invalid raw item JSON: {e}"))?;
        let track_id = track_cache_id_cow(&item);
        let stream_gen = self.cache.next_stream_gen();
        if !track_id.is_empty()
            && let Some(cached) = self
                .cache
                .lookup_and_touch(platform, track_id.as_ref(), quality)
        {
            return Ok(Some(cached));
        }

        let plugin = self.get_loaded(platform)?;
        let res = plugin.get_media_source(&item, quality)?;
        if let Some(ref media) = res {
            plugin_http::validate_http_url(
                &media.url,
                plugin_http::default_allow_literal_loopback(),
            )?;
            if !track_id.is_empty() && is_cacheable_media_url(&media.url) {
                self.cache.enqueue_cache_stream(
                    stream_gen,
                    CacheRequest {
                        platform: platform.to_owned(),
                        track_id: track_id.into_owned(),
                        requested_quality: quality.to_owned(),
                        media: media.clone(),
                    },
                );
            }
        }
        Ok(res)
    }

    pub(crate) fn cache_stats(&self) -> CacheStatsDto {
        self.cache.stats()
    }

    pub(crate) fn set_cache_max_bytes(&self, max_bytes: i64) -> Result<CacheStatsDto, String> {
        self.cache.set_max_bytes(max_bytes)
    }

    pub(crate) fn clear_cache(&self) -> Result<CacheStatsDto, String> {
        self.cache.clear()
    }
}
