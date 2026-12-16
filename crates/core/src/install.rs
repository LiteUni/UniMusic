use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::net::{
    fetch_http_bytes, is_http_url, normalize_http_url, normalize_optional_http_url,
    push_unique_http, read_source_bytes, url_base,
};
use crate::registry::Core;
use crate::runtime::{is_updatable, load_plugin_from_bytes};
use crate::storage::{sanitize_filename, save_manifest};
use crate::subscriptions::parse_subscription_urls;
use crate::types::{Entry, PersistedPlugin, PluginKind, PluginListItem};

impl Core {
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

        self.install_bytes_with_sub(
            &bytes,
            normalized_source.as_deref().unwrap_or(trimmed),
            None,
        )?;
        Ok(self.list_items())
    }

    pub(crate) fn install_bytes_with_sub(
        &self,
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
        self.install_single(kind, bytes, src_url, subscription_url)
    }

    fn try_refresh_unchanged_entry(
        &self,
        bytes: &[u8],
        src_url: Option<&str>,
        subscription_url: Option<&str>,
    ) -> Result<Option<String>, String> {
        let mut guard = self.entries.lock().expect("core entries lock poisoned");
        let Some(pos) = guard.iter().position(|e| {
            (!e.record.enabled || e.loaded.is_some())
                && fs::read(self.plugins_dir.join(&e.record.file))
                    .ok()
                    .as_deref()
                    == Some(bytes)
        }) else {
            return Ok(None);
        };
        let entry = &mut guard[pos];
        if let Some(src) = src_url {
            entry.record.src_url = Some(src.to_owned());
        }
        if let Some(sub) = subscription_url {
            entry.record.subscription_url = Some(sub.to_owned());
        }
        let platform = entry.record.platform.clone();
        save_manifest(&self.plugins_dir, &guard)?;
        drop(guard);
        Ok(Some(platform))
    }

    fn install_single(
        &self,
        kind: PluginKind,
        bytes: &[u8],
        src_url: Option<String>,
        subscription_url: Option<String>,
    ) -> Result<String, String> {
        if let Some(platform) = self.try_refresh_unchanged_entry(
            bytes,
            src_url.as_deref(),
            subscription_url.as_deref(),
        )? {
            return Ok(platform);
        }

        let (plugin, mut granted_hosts) =
            load_plugin_from_bytes(kind, bytes, HashMap::new(), &self.fetch_pool, &self.js_host)?;
        let mut meta = plugin.meta();
        let platform = meta.platform.clone();
        let declared_src_url = normalize_optional_http_url(meta.src_url.as_deref());
        let ext = match kind {
            PluginKind::Js => "js",
            PluginKind::Wasm => "wasm",
        };
        let file = format!("{}.{ext}", sanitize_filename(&platform));
        fs::create_dir_all(&self.plugins_dir).map_err(|e| format!("create plugins dir: {e}"))?;

        let (preserved_vars, preserved_enabled, preserved_sub, preserved_quality) = {
            let guard = self.entries.lock().expect("core entries lock poisoned");
            guard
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
        };

        let final_loaded = if !preserved_enabled {
            drop(plugin);
            None
        } else if preserved_vars.is_empty() {
            Some(Arc::new(plugin))
        } else {
            drop(plugin);
            let (reloaded, reloaded_hosts) = load_plugin_from_bytes(
                kind,
                bytes,
                preserved_vars.clone(),
                &self.fetch_pool,
                &self.js_host,
            )?;
            granted_hosts = reloaded_hosts;
            meta = reloaded.meta();
            Some(Arc::new(reloaded))
        };

        fs::write(self.plugins_dir.join(&file), bytes)
            .map_err(|e| format!("write plugin file: {e}"))?;

        let new_entry = Entry {
            record: PersistedPlugin {
                platform: platform.clone(),
                kind,
                file,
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
        };

        let mut guard = self.entries.lock().expect("core entries lock poisoned");
        if let Some(pos) = guard.iter().position(|e| e.record.platform == platform) {
            let old_file = &guard[pos].record.file;
            if old_file != &new_entry.record.file {
                let _ = fs::remove_file(self.plugins_dir.join(old_file));
            }
            guard[pos] = new_entry;
        } else {
            guard.push(new_entry);
        }

        save_manifest(&self.plugins_dir, &guard)?;
        drop(guard);
        Ok(platform)
    }

    fn update_plugin_with_cache(
        &self,
        platform: &str,
        sub_cache: &mut HashMap<String, Option<Vec<String>>>,
    ) -> Result<Vec<PluginListItem>, String> {
        let (sub_url, declared_src_url, src_url) = {
            let guard = self.entries.lock().expect("core entries lock poisoned");
            let entry = guard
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
            let urls_opt = sub_cache.entry(sub.clone()).or_insert_with(|| {
                fetch_http_bytes(sub, true)
                    .ok()
                    .and_then(|b| parse_subscription_urls(&b))
            });
            if let Some(urls) = urls_opt {
                for u in urls {
                    if !is_http_url(u) {
                        continue;
                    }
                    let u_base = url_base(u);
                    if src_url.as_deref().is_some_and(|s| url_base(s) == u_base)
                        || declared_src_url
                            .as_deref()
                            .is_some_and(|d| url_base(d) == u_base)
                    {
                        push_unique_http(&mut candidates, Some(u));
                        break;
                    }
                }
            }
        }
        push_unique_http(&mut candidates, declared_src_url.as_deref());
        push_unique_http(&mut candidates, src_url.as_deref());

        let mut first_err: Option<String> = None;
        for url in candidates {
            match fetch_http_bytes(&url, true)
                .and_then(|b| self.install_bytes_with_sub(&b, &url, sub_url.clone()))
            {
                Ok(_) => return Ok(self.list_items()),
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
        self.update_plugin_with_cache(platform, &mut HashMap::new())
    }

    pub(crate) fn update_all(&self) -> Result<Vec<PluginListItem>, String> {
        let targets: Vec<String> = {
            let guard = self.entries.lock().expect("core entries lock poisoned");
            guard
                .iter()
                .filter(|e| is_updatable(&e.record))
                .map(|e| e.record.platform.clone())
                .collect()
        };

        let mut sub_cache = HashMap::new();
        let mut errors = Vec::new();
        for platform in targets {
            if let Err(err) = self.update_plugin_with_cache(&platform, &mut sub_cache) {
                errors.push(format!("{platform}: {err}"));
            }
        }
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        Ok(self.list_items())
    }
}
