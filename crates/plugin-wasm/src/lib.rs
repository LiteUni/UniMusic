#![feature(mapped_lock_guards)]
#![forbid(unsafe_code)]

mod abi;
mod host_fns;
mod methods;
mod runtime;

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

pub use plugin_http::{FetchPool, global_fetch_pool};
use plugin_types::lookup_method_pair;
pub use plugin_types::{
    LyricResponse, MediaSourceResponse, PluginMeta, SearchResponse, UserVariableDef,
};

use abi::{
    adapt_search_type_to_sheet, normalize_args_payload, resolve_export_name,
    should_adapt_playlist_to_sheet,
};
use host_fns::WasmSharedState;
use runtime::{WasmRuntime, compile_runtime};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

pub struct WasmPlugin {
    wasm_bytes: Vec<u8>,
    host_override: Option<Vec<String>>,
    timeout: Duration,
    shared: Arc<WasmSharedState>,
    runtime: RwLock<WasmRuntime>,
}

impl WasmPlugin {
    /// # Errors
    ///
    /// Returns an error if the WASM module cannot be compiled or `info()` fails
    pub fn load(
        wasm: &[u8],
        vars: HashMap<String, String>,
        granted_hosts: Option<Vec<String>>,
    ) -> Result<Self, String> {
        Self::load_with_timeout(wasm, vars, granted_hosts, DEFAULT_TIMEOUT)
    }

    /// # Errors
    ///
    /// Returns an error if the WASM module cannot be compiled or `info()` fails within `timeout`
    pub fn load_with_timeout(
        wasm: &[u8],
        vars: HashMap<String, String>,
        granted_hosts: Option<Vec<String>>,
        timeout: Duration,
    ) -> Result<Self, String> {
        Self::load_with_pool(
            wasm,
            vars,
            granted_hosts,
            global_fetch_pool().clone(),
            timeout,
        )
    }

    /// # Errors
    ///
    /// Returns an error if the WASM module cannot be compiled or `info()` fails
    pub fn load_with_pool(
        wasm: &[u8],
        vars: HashMap<String, String>,
        granted_hosts: Option<Vec<String>>,
        fetch_pool: FetchPool,
        timeout: Duration,
    ) -> Result<Self, String> {
        let wasm_bytes = wasm.to_vec();
        let shared = Arc::new(WasmSharedState::new(fetch_pool));
        let runtime = compile_runtime(
            &wasm_bytes,
            vars,
            granted_hosts.as_deref(),
            timeout,
            &shared,
        )?;
        Ok(Self {
            wasm_bytes,
            host_override: granted_hosts,
            timeout,
            shared,
            runtime: RwLock::new(runtime),
        })
    }

    /// # Panics
    ///
    /// Panics if the internal runtime lock is poisoned
    #[must_use]
    pub fn meta(&self) -> PluginMeta {
        self.runtime
            .read()
            .expect("wasm runtime lock poisoned")
            .meta
            .clone()
    }

    /// # Panics
    ///
    /// Panics if the internal runtime lock is poisoned
    #[must_use]
    pub fn granted_hosts(&self) -> Vec<String> {
        self.runtime
            .read()
            .expect("wasm runtime lock poisoned")
            .granted_hosts
            .clone()
    }

    /// # Errors
    ///
    /// Returns an error if recompilation with new variables fails or the runtime lock is poisoned
    pub fn set_user_variables(&self, vars: HashMap<String, String>) -> Result<(), String> {
        let next_runtime = compile_runtime(
            &self.wasm_bytes,
            vars,
            self.host_override.as_deref(),
            self.timeout,
            &self.shared,
        )?;
        let mut guard = self
            .runtime
            .write()
            .map_err(|_| "wasm runtime lock poisoned".to_owned())?;
        *guard = next_runtime;
        drop(guard);
        Ok(())
    }

    /// # Errors
    ///
    /// Returns an error if acquiring an instance, invoking the export, or decoding JSON fails
    pub fn call_raw(
        &self,
        name: &str,
        json: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let (pool, timeout, search_types) = {
            let guard = self
                .runtime
                .read()
                .map_err(|_| "wasm runtime lock poisoned".to_owned())?;
            (
                guard.pool.clone(),
                self.timeout,
                guard.meta.supported_search_type.clone(),
            )
        };

        let mut handle = pool
            .get(timeout)
            .map_err(|e| format!("acquire wasm instance: {e:#}"))?
            .ok_or_else(|| format!("timed out waiting for wasm instance in {name}()"))?;

        let Some(export_name) = resolve_export_name(&handle, name) else {
            if lookup_method_pair(name).is_some() {
                if name == "search" {
                    return Ok(serde_json::json!({ "isEnd": true, "data": [] }));
                }
                return Ok(serde_json::Value::Null);
            }
            return Err(format!("wasm export {name}() does not exist"));
        };

        let mut payload = normalize_args_payload(name, json);
        if name == "search" && should_adapt_playlist_to_sheet(search_types.as_deref()) {
            adapt_search_type_to_sheet(&mut payload);
        }

        let input_bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
        let output_bytes: Vec<u8> = handle
            .call(&export_name, input_bytes.as_slice())
            .map_err(|e| format!("wasm {export_name}() failed: {e:#}"))?;

        if output_bytes.is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_slice(&output_bytes)
            .map_err(|e| format!("invalid JSON from wasm {export_name}(): {e}"))
    }
}
