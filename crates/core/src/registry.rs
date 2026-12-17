use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpmc};

use plugin_js::{FetchPool, JsHost};
use plugin_types::MediaSourceResponse;

use crate::cache::{AudioCache, CacheRequest};
use crate::net::{is_cacheable_media_url, normalize_optional_http_url};
use crate::runtime::{
    LoadedPlugin, apply_meta_to_record, is_updatable, load_persisted_entry, load_plugin_from_bytes,
};
use crate::storage::{read_manifest, read_subscriptions, save_manifest, save_subscriptions};
use crate::types::{CacheStatsDto, Entry, PluginListItem, SubscriptionRecord, track_cache_id};

type CoreJob = Box<dyn FnOnce() + Send>;

pub(crate) struct TaskPool {
    tx: mpmc::Sender<CoreJob>,
}

impl TaskPool {
    fn new(workers: usize) -> Self {
        let (tx, rx) = mpmc::channel::<CoreJob>();
        for idx in 0..workers.max(1) {
            let rx = rx.clone();
            std::thread::Builder::new()
                .name(format!("unimusic-core-{idx}"))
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

pub(crate) struct Core {
    pub(crate) plugins_dir: PathBuf,
    pub(crate) fetch_pool: FetchPool,
    pub(crate) js_host: JsHost,
    pub(crate) cache: Arc<AudioCache>,
    pub(crate) task_pool: TaskPool,
    pub(crate) entries: Mutex<Vec<Entry>>,
    pub(crate) subscriptions: Mutex<Vec<SubscriptionRecord>>,
}

impl Core {
    pub(crate) fn open(data_dir: &Path) -> Self {
        let plugins_dir = data_dir.join("plugins");
        let _ = fs::create_dir_all(&plugins_dir);
        let fetch_pool = FetchPool::new(4);
        let js_host = JsHost::spawn(fetch_pool.clone());
        let cache = Arc::new(AudioCache::open(data_dir));
        let task_pool = TaskPool::new(6);
        let records = read_manifest(&plugins_dir);
        let mut subscriptions = read_subscriptions(&plugins_dir);
        let initial_sub_count = subscriptions.len();
        let mut entries = Vec::with_capacity(records.len());

        for record in records {
            if let Some(sub_url) = normalize_optional_http_url(record.subscription_url.as_deref())
                && !subscriptions.iter().any(|s| s.url == sub_url)
            {
                subscriptions.push(SubscriptionRecord {
                    name: String::new(),
                    url: sub_url,
                });
            }
            entries.push(load_persisted_entry(
                &plugins_dir,
                record,
                &fetch_pool,
                &js_host,
            ));
        }

        let backfilled = subscriptions.len() != initial_sub_count;
        let core = Self {
            plugins_dir,
            fetch_pool,
            js_host,
            cache,
            task_pool,
            entries: Mutex::new(entries),
            subscriptions: Mutex::new(subscriptions),
        };
        if backfilled {
            let subs = core
                .subscriptions
                .lock()
                .expect("core subscriptions lock poisoned");
            let _ = save_subscriptions(&core.plugins_dir, &subs);
        }
        core
    }

    pub(crate) fn list_items(&self) -> Vec<PluginListItem> {
        let guard = self.entries.lock().expect("core entries lock poisoned");
        guard
            .iter()
            .map(|entry| {
                let (version, author, user_variables, supported_qualities, supported_methods) =
                    entry.loaded.as_deref().map_or_else(
                        || {
                            (
                                entry.record.version.clone(),
                                entry.record.author.clone(),
                                entry.record.user_variables.clone(),
                                entry.record.supported_qualities.clone(),
                                entry.record.supported_methods.clone(),
                            )
                        },
                        |plugin| {
                            let meta = plugin.meta();
                            (
                                meta.version,
                                meta.author,
                                meta.user_variables,
                                meta.supported_qualities,
                                meta.supported_methods,
                            )
                        },
                    );
                PluginListItem {
                    platform: entry.record.platform.clone(),
                    version,
                    author,
                    kind: entry.record.kind,
                    enabled: entry.record.enabled,
                    user_variables,
                    variables: entry.record.variables.clone(),
                    supported_qualities,
                    supported_methods,
                    preferred_quality: entry.record.preferred_quality.clone(),
                    updatable: is_updatable(&entry.record),
                    error: entry.error.clone(),
                }
            })
            .collect()
    }

    pub(crate) fn set_enabled(
        &self,
        platform: &str,
        enabled: bool,
    ) -> Result<Vec<PluginListItem>, String> {
        let (kind, file, vars) = {
            let mut guard = self.entries.lock().expect("core entries lock poisoned");
            let idx = guard
                .iter()
                .position(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            if !enabled {
                guard[idx].record.enabled = false;
                guard[idx].loaded = None;
                guard[idx].error = None;
                save_manifest(&self.plugins_dir, &guard)?;
                drop(guard);
                return Ok(self.list_items());
            }
            let rec = &guard[idx].record;
            let kind = rec.kind;
            let file = rec.file.clone();
            let vars = rec.variables.clone();
            drop(guard);
            (kind, file, vars)
        };

        let bytes =
            fs::read(self.plugins_dir.join(&file)).map_err(|e| format!("read plugin file: {e}"))?;
        let loaded_res =
            load_plugin_from_bytes(kind, &bytes, vars, &self.fetch_pool, &self.js_host);

        let mut guard = self.entries.lock().expect("core entries lock poisoned");
        let idx = guard
            .iter()
            .position(|e| e.record.platform == platform)
            .ok_or_else(|| format!("unknown plugin: {platform}"))?;

        match loaded_res {
            Ok((plugin, hosts)) => {
                let meta = plugin.meta();
                apply_meta_to_record(&mut guard[idx].record, &meta);
                guard[idx].record.granted_hosts = hosts;
                guard[idx].record.enabled = true;
                guard[idx].loaded = Some(Arc::new(plugin));
                guard[idx].error = None;
                save_manifest(&self.plugins_dir, &guard)?;
                drop(guard);
                Ok(self.list_items())
            }
            Err(err) => {
                guard[idx].record.enabled = false;
                guard[idx].loaded = None;
                guard[idx].error = Some(err.clone());
                save_manifest(&self.plugins_dir, &guard)?;
                drop(guard);
                Err(err)
            }
        }
    }

    pub(crate) fn remove(&self, platform: &str) -> Result<Vec<PluginListItem>, String> {
        {
            let mut guard = self.entries.lock().expect("core entries lock poisoned");
            let idx = guard
                .iter()
                .position(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            let removed = guard.remove(idx);
            save_manifest(&self.plugins_dir, &guard)?;
            drop(guard);
            let _ = fs::remove_file(self.plugins_dir.join(&removed.record.file));
        }
        Ok(self.list_items())
    }

    pub(crate) fn set_variables(
        &self,
        platform: &str,
        json_vars: &str,
    ) -> Result<Vec<PluginListItem>, String> {
        let vars: HashMap<String, String> =
            serde_json::from_str(json_vars).map_err(|e| format!("invalid variables JSON: {e}"))?;

        let loaded = {
            let mut guard = self.entries.lock().expect("core entries lock poisoned");
            let idx = guard
                .iter()
                .position(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            guard[idx].record.variables.clone_from(&vars);
            let loaded = guard[idx].loaded.clone();
            save_manifest(&self.plugins_dir, &guard)?;
            drop(guard);
            loaded
        };

        if let Some(plugin) = loaded {
            plugin.set_user_variables(vars)?;
            let meta = plugin.meta();
            let mut guard = self.entries.lock().expect("core entries lock poisoned");
            if let Some(entry) = guard.iter_mut().find(|e| e.record.platform == platform) {
                apply_meta_to_record(&mut entry.record, &meta);
                if let LoadedPlugin::Wasm(w) = plugin.as_ref() {
                    entry.record.granted_hosts = Some(w.granted_hosts());
                }
                save_manifest(&self.plugins_dir, &guard)?;
            }
            drop(guard);
        }
        Ok(self.list_items())
    }

    pub(crate) fn set_preferred_quality(
        &self,
        platform: &str,
        quality: &str,
    ) -> Result<Vec<PluginListItem>, String> {
        let trimmed = quality.trim();
        let next = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        {
            let mut guard = self.entries.lock().expect("core entries lock poisoned");
            let idx = guard
                .iter()
                .position(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            guard[idx].record.preferred_quality = next;
            save_manifest(&self.plugins_dir, &guard)?;
            drop(guard);
        }
        Ok(self.list_items())
    }

    pub(crate) fn move_plugin(
        &self,
        platform: &str,
        new_index: i64,
    ) -> Result<Vec<PluginListItem>, String> {
        {
            let mut guard = self.entries.lock().expect("core entries lock poisoned");
            let old_idx = guard
                .iter()
                .position(|e| e.record.platform == platform)
                .ok_or_else(|| format!("unknown plugin: {platform}"))?;
            let max_idx = guard.len().saturating_sub(1);
            let clamped = usize::try_from(new_index.max(0))
                .unwrap_or(max_idx)
                .min(max_idx);
            if old_idx != clamped {
                let item = guard.remove(old_idx);
                guard.insert(clamped, item);
                save_manifest(&self.plugins_dir, &guard)?;
            }
            drop(guard);
        }
        Ok(self.list_items())
    }

    pub(crate) fn enabled_plugins(&self, platform: &str) -> Vec<(String, Arc<LoadedPlugin>)> {
        let guard = self.entries.lock().expect("core entries lock poisoned");
        guard
            .iter()
            .filter(|e| e.record.enabled && (platform == "*" || e.record.platform == platform))
            .filter_map(|e| {
                e.loaded
                    .as_ref()
                    .map(|p| (e.record.platform.clone(), Arc::clone(p)))
            })
            .collect()
    }

    pub(crate) fn get_loaded(&self, platform: &str) -> Result<Arc<LoadedPlugin>, String> {
        let guard = self.entries.lock().expect("core entries lock poisoned");
        let entry = guard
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
        let track_id = track_cache_id(&item);
        let stream_gen = self.cache.next_stream_gen();
        if !track_id.is_empty()
            && let Some(cached) = self.cache.lookup_and_touch(platform, &track_id, quality)
        {
            return Ok(Some(cached));
        }

        let plugin = self.get_loaded(platform)?;
        let res = plugin.get_media_source(&item, quality)?;
        if let Some(ref media) = res
            && !track_id.is_empty()
            && is_cacheable_media_url(&media.url)
        {
            AudioCache::spawn_cache_stream(
                &self.cache,
                stream_gen,
                CacheRequest {
                    platform: platform.to_owned(),
                    track_id,
                    requested_quality: quality.to_owned(),
                    media: media.clone(),
                },
            );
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
