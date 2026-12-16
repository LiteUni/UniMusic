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

struct HostHandle {
    tx: mpsc::Sender<HostMsg>,
    next_id: AtomicU32,
    call_timeout: Duration,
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
        let tx = spawn_host(fetch_pool, call_timeout);
        Self {
            inner: Arc::new(HostHandle {
                tx,
                next_id: AtomicU32::new(1),
                call_timeout,
            }),
        }
    }

    /// # Errors
    ///
    /// Returns an error if serialization fails, the host closes, or the JavaScript source fails compilation
    pub fn load(
        &self,
        source: &str,
        user_vars: &HashMap<String, String>,
    ) -> Result<JsPlugin, String> {
        let user_vars_json = serde_json::to_string(user_vars).map_err(|e| e.to_string())?;
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let meta = self.inner.request(|reply| HostMsg::Load {
            id,
            source: source.to_owned(),
            user_vars_json,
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
    /// Returns an error if serialization fails, the host closes, or updating variables fails
    #[expect(
        clippy::needless_pass_by_value,
        reason = "preserves public API parity with WasmPlugin::set_user_variables"
    )]
    pub fn set_user_variables(&self, vars: HashMap<String, String>) -> Result<(), String> {
        let user_vars_json = serde_json::to_string(&vars).map_err(|e| e.to_string())?;
        self.host.inner.request(|reply| HostMsg::SetVariables {
            id: self.id,
            user_vars_json,
            reply,
        })
    }

    /// # Errors
    ///
    /// Returns an error if serialization fails, the host closes, or the JS call throws
    #[expect(
        clippy::needless_pass_by_value,
        reason = "preserves public API parity with WasmPlugin::call_raw"
    )]
    pub fn call_raw(
        &self,
        method: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let args_json = serde_json::to_string(&args).map_err(|e| e.to_string())?;
        self.host.inner.request(|reply| HostMsg::Call {
            id: self.id,
            method: method.to_owned(),
            args_json,
            timeout: self.host.inner.call_timeout,
            reply,
        })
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
        let val = self.call_raw("search", serde_json::json!([query, page, search_type]))?;
        serde_json::from_value(val).map_err(|e| format!("decode search response: {e}"))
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
        let val = self.call_raw("importPlaylist", serde_json::json!([url_or_id]))?;
        if val.is_null() {
            return Ok(Vec::new());
        }
        serde_json::from_value(val).map_err(|e| format!("decode imported playlist: {e}"))
    }
}

impl Drop for JsPlugin {
    fn drop(&mut self) {
        let _ = self.host.inner.tx.send(HostMsg::Unload { id: self.id });
    }
}
