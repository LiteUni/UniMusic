use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use plugin_js::{FetchPool, JsHost, JsPlugin};
use plugin_types::{LyricResponse, MediaSourceResponse, PluginMeta, SearchResponse};
use plugin_wasm::WasmPlugin;

use crate::net::{
    MAX_PLUGIN_FETCH_BYTES, is_http_url, normalize_optional_http_url, read_bounded_local_file,
};
use crate::storage::{ensure_no_symlink, is_plain_filename};
use crate::types::{Entry, PersistedPlugin, PluginKind};

pub(crate) fn bytes_digest_128(bytes: &[u8]) -> u128 {
    let mut hi = 0xcbf2_9ce4_8422_2325_u64;
    let mut lo = 0x9e37_79b9_7f4a_7c15_u64;
    for &b in bytes {
        hi ^= u64::from(b);
        hi = hi.wrapping_mul(0x0100_0000_01b3);
        lo = lo.wrapping_mul(0x0100_0000_01b3) ^ u64::from(b);
    }
    (u128::from(hi) << 64) | u128::from(lo)
}

pub(crate) enum LoadedPlugin {
    Js(Box<JsPlugin>),
    Wasm(Box<WasmPlugin>),
}

impl LoadedPlugin {
    pub(crate) fn meta(&self) -> PluginMeta {
        match self {
            Self::Js(p) => p.meta().clone(),
            Self::Wasm(p) => p.meta(),
        }
    }

    pub(crate) fn set_user_variables(&self, vars: HashMap<String, String>) -> Result<(), String> {
        match self {
            Self::Js(p) => p.set_user_variables(vars),
            Self::Wasm(p) => p.set_user_variables(vars),
        }
    }

    pub(crate) fn search(
        &self,
        query: &str,
        page: i64,
        search_type: &str,
    ) -> Result<SearchResponse, String> {
        match self {
            Self::Js(p) => p.search(query, page, search_type),
            Self::Wasm(p) => p.search(query, page, search_type),
        }
    }

    pub(crate) fn get_media_source(
        &self,
        music_item: &serde_json::Value,
        quality: &str,
    ) -> Result<Option<MediaSourceResponse>, String> {
        match self {
            Self::Js(p) => p.get_media_source(music_item, quality),
            Self::Wasm(p) => p.get_media_source(music_item, quality),
        }
    }

    pub(crate) fn get_lyric(
        &self,
        music_item: &serde_json::Value,
    ) -> Result<Option<LyricResponse>, String> {
        match self {
            Self::Js(p) => p.get_lyric(music_item),
            Self::Wasm(p) => p.get_lyric(music_item),
        }
    }

    pub(crate) fn get_top_lists(&self) -> Result<serde_json::Value, String> {
        match self {
            Self::Js(p) => p.get_top_lists(),
            Self::Wasm(p) => p.get_top_lists(),
        }
    }

    pub(crate) fn get_top_list_detail(
        &self,
        top_list_item: &serde_json::Value,
        page: i64,
    ) -> Result<serde_json::Value, String> {
        match self {
            Self::Js(p) => p.get_top_list_detail(top_list_item, page),
            Self::Wasm(p) => p.get_top_list_detail(top_list_item, page),
        }
    }

    pub(crate) fn import_playlist(
        &self,
        url_or_id: &str,
    ) -> Result<Vec<serde_json::Value>, String> {
        match self {
            Self::Js(p) => p.import_playlist(url_or_id),
            Self::Wasm(p) => p.import_playlist(url_or_id),
        }
    }
}

pub(crate) fn load_plugin_from_bytes(
    kind: PluginKind,
    bytes: &[u8],
    vars: HashMap<String, String>,
    fetch_pool: &FetchPool,
    js_host: &JsHost,
) -> Result<(LoadedPlugin, Option<Vec<String>>), String> {
    match kind {
        PluginKind::Js => {
            let source =
                std::str::from_utf8(bytes).map_err(|e| format!("JS plugin is not UTF-8: {e}"))?;
            let plugin = js_host.load(source, &vars)?;
            Ok((LoadedPlugin::Js(Box::new(plugin)), None))
        }
        PluginKind::Wasm => {
            let plugin = WasmPlugin::load_with_pool(
                bytes,
                vars,
                None,
                fetch_pool.clone(),
                Duration::from_secs(30),
            )?;
            let hosts = plugin.granted_hosts();
            Ok((LoadedPlugin::Wasm(Box::new(plugin)), Some(hosts)))
        }
    }
}

pub(crate) fn load_persisted_entry(
    plugins_dir: &Path,
    mut record: PersistedPlugin,
    fetch_pool: &FetchPool,
    js_host: &JsHost,
) -> Entry {
    if !record.enabled {
        return Entry {
            record,
            loaded: None,
            error: None,
            bytes_digest: None,
        };
    }
    if !is_plain_filename(&record.file) {
        return Entry {
            record,
            loaded: None,
            error: Some("invalid plugin file path".to_owned()),
            bytes_digest: None,
        };
    }
    let path = plugins_dir.join(&record.file);
    if let Err(err) = ensure_no_symlink(&path) {
        return Entry {
            record,
            loaded: None,
            error: Some(err),
            bytes_digest: None,
        };
    }
    match read_bounded_local_file(&path, MAX_PLUGIN_FETCH_BYTES) {
        Ok(bytes) => {
            let digest = bytes_digest_128(&bytes);
            match load_plugin_from_bytes(
                record.kind,
                &bytes,
                record.variables.clone(),
                fetch_pool,
                js_host,
            ) {
                Ok((plugin, hosts)) => {
                    let meta = plugin.meta();
                    apply_meta_to_record(&mut record, &meta);
                    record.granted_hosts = hosts;
                    Entry {
                        record,
                        loaded: Some(Arc::new(plugin)),
                        error: None,
                        bytes_digest: Some(digest),
                    }
                }
                Err(err) => Entry {
                    record,
                    loaded: None,
                    error: Some(err),
                    bytes_digest: Some(digest),
                },
            }
        }
        Err(err) => Entry {
            record,
            loaded: None,
            error: Some(format!("read plugin file: {err}")),
            bytes_digest: None,
        },
    }
}

pub(crate) fn apply_meta_to_record(record: &mut PersistedPlugin, meta: &PluginMeta) {
    record.declared_src_url = normalize_optional_http_url(meta.src_url.as_deref());
    record.version.clone_from(&meta.version);
    record.author.clone_from(&meta.author);
    record.user_variables.clone_from(&meta.user_variables);
    record
        .supported_qualities
        .clone_from(&meta.supported_qualities);
    record.supported_methods.clone_from(&meta.supported_methods);
}

pub(crate) fn is_updatable(rec: &PersistedPlugin) -> bool {
    [&rec.subscription_url, &rec.declared_src_url, &rec.src_url]
        .into_iter()
        .flatten()
        .any(|u| is_http_url(u))
}
