#![forbid(unsafe_code)]

mod bridge;
mod error;
mod eval;
mod host;
mod worker;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

pub use plugin_http::{FetchPool, default_tls_config};
pub use plugin_types::{
    LyricResponse, MediaSourceResponse, PluginMeta, SearchResponse, UserVariableDef,
};
use plugin_types::{decode_optional_lyric, decode_optional_media_source};
use worker::{HostMsg, spawn_host};

const MAX_PLUGIN_SOURCE_BYTES: usize = 8 * 1024 * 1024;

struct HostHandle {
    tx: mpsc::Sender<HostMsg>,
    next_id: AtomicU32,
}

impl HostHandle {
    fn request<T>(
        &self,
        build: impl FnOnce(mpsc::Sender<Result<T, String>>) -> HostMsg,
    ) -> Result<T, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(build(reply_tx))
            .map_err(|_| "JS plugin host closed".to_owned())?;
        reply_rx
            .recv()
            .map_err(|_| "JS plugin host dropped reply".to_owned())?
    }
}

impl Drop for HostHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(HostMsg::Shutdown);
    }
}

#[derive(Clone)]
pub struct JsHost {
    inner: Arc<HostHandle>,
}

impl JsHost {
    #[must_use]
    pub fn spawn(fetch_pool: FetchPool) -> Self {
        Self::spawn_with_timeout(fetch_pool, Duration::from_secs(30))
    }

    #[must_use]
    pub fn spawn_with_timeout(fetch_pool: FetchPool, call_timeout: Duration) -> Self {
        let effective_timeout = call_timeout.max(Duration::from_millis(1));
        let tx = spawn_host(fetch_pool, effective_timeout);
        Self {
            inner: Arc::new(HostHandle {
                tx,
                next_id: AtomicU32::new(1),
            }),
        }
    }

    /// # Errors
    ///
    /// Returns an error if the source exceeds size limits, the host closes, or JavaScript compilation fails
    pub fn load(
        &self,
        source: &str,
        user_vars: &HashMap<String, String>,
    ) -> Result<JsPlugin, String> {
        if source.len() > MAX_PLUGIN_SOURCE_BYTES {
            return Err(format!(
                "JS plugin source exceeds maximum {MAX_PLUGIN_SOURCE_BYTES} bytes"
            ));
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let meta = self.inner.request(|reply| HostMsg::Load {
            id,
            source: source.to_owned(),
            user_vars: user_vars.clone(),
            reply,
        })?;
        Ok(JsPlugin {
            meta,
            id,
            host: self.clone(),
        })
    }
}

pub struct JsPlugin {
    meta: PluginMeta,
    id: u32,
    host: JsHost,
}

impl JsPlugin {
    #[must_use]
    pub const fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    /// # Errors
    ///
    /// Returns an error if the host closes or updating variables fails
    pub fn set_user_variables(&self, vars: HashMap<String, String>) -> Result<(), String> {
        self.host.inner.request(|reply| HostMsg::SetVariables {
            id: self.id,
            user_vars: vars,
            reply,
        })
    }

    /// # Errors
    ///
    /// Returns an error if the host closes, the JS call throws, or deserializing `T` fails
    pub fn call_json<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        args: serde_json::Value,
    ) -> Result<T, String> {
        let json = self.host.inner.request(|reply| HostMsg::Call {
            id: self.id,
            method: method.to_owned(),
            args,
            reply,
        })?;
        serde_json::from_str(&json).map_err(|err| format!("invalid plugin JSON result: {err}"))
    }

    /// # Errors
    ///
    /// Returns an error if the host closes or the JS call throws
    pub fn call_raw(
        &self,
        method: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.call_json(method, args)
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails or returns an invalid `SearchResponse`
    pub fn search(
        &self,
        query: &str,
        page: i64,
        search_type: &str,
    ) -> Result<SearchResponse, String> {
        self.call_json("search", serde_json::json!([query, page, search_type]))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails or returns an invalid `MediaSourceResponse`
    pub fn get_media_source(
        &self,
        music_item: &serde_json::Value,
        quality: &str,
    ) -> Result<Option<MediaSourceResponse>, String> {
        let val = self.call_raw("getMediaSource", serde_json::json!([music_item, quality]))?;
        decode_optional_media_source(val)
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails or returns an invalid `LyricResponse`
    pub fn get_lyric(
        &self,
        music_item: &serde_json::Value,
    ) -> Result<Option<LyricResponse>, String> {
        let val = self.call_raw("getLyric", serde_json::json!([music_item]))?;
        decode_optional_lyric(val)
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_top_lists(&self) -> Result<serde_json::Value, String> {
        self.call_raw("getTopLists", serde_json::json!([]))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_top_list_detail(
        &self,
        top_list_item: &serde_json::Value,
        page: i64,
    ) -> Result<serde_json::Value, String> {
        self.call_raw("getTopListDetail", serde_json::json!([top_list_item, page]))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails or returns an invalid playlist array
    pub fn import_playlist(&self, url_or_id: &str) -> Result<Vec<serde_json::Value>, String> {
        self.call_json::<Option<Vec<serde_json::Value>>>(
            "importPlaylist",
            serde_json::json!([url_or_id]),
        )
        .map(Option::unwrap_or_default)
    }
}

impl Drop for JsPlugin {
    fn drop(&mut self) {
        let _ = self.host.inner.tx.send(HostMsg::Unload { id: self.id });
    }
}
