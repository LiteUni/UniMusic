#![forbid(unsafe_code)]

mod bridge;
mod error;
mod eval;
mod host;
mod worker;

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

pub use plugin_http::{FetchPool, default_tls_config};
pub use plugin_types::{
    LyricResponse, MediaSourceResponse, PluginMeta, SearchResponse, UserVariableDef,
};
use plugin_types::{decode_optional_lyric, decode_optional_media_source};
use worker::{PluginMsg, spawn_plugin_worker};

pub struct JsPlugin {
    meta: PluginMeta,
    tx: mpsc::Sender<PluginMsg>,
    call_timeout: Duration,
}

impl JsPlugin {
    /// # Errors
    ///
    /// Returns an error if the JavaScript source fails compilation or initialization
    pub fn load(
        source: &str,
        user_vars: HashMap<String, String>,
        fetch_pool: FetchPool,
    ) -> Result<Self, String> {
        Self::load_with_timeout(source, user_vars, fetch_pool, Duration::from_secs(30))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin worker fails to spawn, initialize, or compile `source`
    pub fn load_with_timeout(
        source: &str,
        user_vars: HashMap<String, String>,
        fetch_pool: FetchPool,
        call_timeout: Duration,
    ) -> Result<Self, String> {
        let (meta, tx) =
            spawn_plugin_worker(source.to_owned(), user_vars, fetch_pool, call_timeout)?;
        Ok(Self {
            meta,
            tx,
            call_timeout,
        })
    }

    #[must_use]
    pub const fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    /// # Errors
    ///
    /// Returns an error if the plugin worker has exited or fails to update variables
    pub fn set_user_variables(&self, vars: HashMap<String, String>) -> Result<(), String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(PluginMsg::SetVariables {
                vars,
                reply: reply_tx,
            })
            .map_err(|_| "plugin worker closed".to_owned())?;
        reply_rx
            .recv()
            .map_err(|_| "plugin worker dropped reply".to_owned())?
    }

    /// # Errors
    ///
    /// Returns an error if serialization fails, the worker closes, or the JS call throws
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
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(PluginMsg::Call {
                method: method.to_owned(),
                args_json,
                timeout: self.call_timeout,
                reply: reply_tx,
            })
            .map_err(|_| "plugin worker closed".to_owned())?;
        reply_rx
            .recv()
            .map_err(|_| "plugin worker dropped reply".to_owned())?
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
        let _ = self.tx.send(PluginMsg::Shutdown);
    }
}
