#![feature(mapped_lock_guards)]
#![forbid(unsafe_code)]

mod abi;
mod host_fns;
mod methods;
mod runtime;

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use extism::CompiledPlugin;
pub use plugin_http::{FetchPool, global_fetch_pool};
use plugin_types::lookup_method_pair;
pub use plugin_types::{
    LyricResponse, MediaSourceResponse, PluginMeta, SearchResponse, UserVariableDef,
};
use serde::Serialize;

use abi::{adapt_search_type_to_sheet, normalize_args_payload, resolve_export_name};
use host_fns::WasmSharedState;
use runtime::{WasmRuntime, build_runtime_generation, compile_plugin_module};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_WASM_BINARY_BYTES: usize = 32 * 1024 * 1024;
const MAX_WASM_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

pub struct WasmPlugin {
    compiled: Arc<CompiledPlugin>,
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
        if wasm.len() > MAX_WASM_BINARY_BYTES {
            return Err(format!(
                "WASM binary exceeds maximum {MAX_WASM_BINARY_BYTES} bytes"
            ));
        }
        let effective_timeout = timeout.max(Duration::from_millis(1));
        let shared = Arc::new(WasmSharedState::new(fetch_pool));
        let compiled = compile_plugin_module(wasm, effective_timeout, &shared)?;
        let runtime = build_runtime_generation(
            &compiled,
            vars,
            granted_hosts.as_deref(),
            effective_timeout,
            &shared,
        )?;
        Ok(Self {
            compiled,
            host_override: granted_hosts,
            timeout: effective_timeout,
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

    pub(crate) fn platform(&self) -> Result<String, String> {
        self.runtime
            .read()
            .map_err(|_| "wasm runtime lock poisoned".to_owned())
            .map(|guard| guard.meta.platform.clone())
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
    /// Returns an error if updating configuration or `info()` fails or the runtime lock is poisoned
    pub fn set_user_variables(&self, vars: HashMap<String, String>) -> Result<(), String> {
        let next_runtime = build_runtime_generation(
            &self.compiled,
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

    pub(crate) fn call_serialized<S: Serialize + ?Sized>(
        &self,
        name: &str,
        payload: &S,
    ) -> Result<serde_json::Value, String> {
        let input_bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
        self.execute_encoded(name, input_bytes)
    }

    fn execute_encoded(
        &self,
        name: &str,
        input_bytes: Vec<u8>,
    ) -> Result<serde_json::Value, String> {
        let pool = self
            .runtime
            .read()
            .map_err(|_| "wasm runtime lock poisoned".to_owned())?
            .pool
            .clone();

        let (export_name, output_bytes) = {
            let mut handle = pool
                .get(self.timeout)
                .map_err(|e| format!("acquire wasm instance: {e}"))?
                .ok_or_else(|| format!("timed out waiting for wasm instance in {name}()"))?;

            let Some(export_name) = resolve_export_name(&handle, name) else {
                drop(input_bytes);
                drop(handle);
                if lookup_method_pair(name).is_some() {
                    if name == "search" {
                        return Ok(serde_json::json!({ "isEnd": true, "data": [] }));
                    }
                    return Ok(serde_json::Value::Null);
                }
                return Err(format!("wasm export {name}() does not exist"));
            };

            let output_bytes: Vec<u8> =
                match handle.call(export_name.as_ref(), input_bytes.as_slice()) {
                    Ok(bytes) => {
                        drop(input_bytes);
                        bytes
                    }
                    Err(err) => {
                        handle.mark_tainted();
                        return Err(format!("wasm {export_name}() failed: {err:#}"));
                    }
                };
            (export_name, output_bytes)
        };

        if output_bytes.len() > MAX_WASM_OUTPUT_BYTES {
            return Err(format!(
                "wasm {export_name}() output exceeds maximum {MAX_WASM_OUTPUT_BYTES} bytes"
            ));
        }
        if output_bytes.is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_slice(&output_bytes)
            .map_err(|e| format!("invalid JSON from wasm {export_name}(): {e}"))
    }

    /// # Errors
    ///
    /// Returns an error if acquiring an instance, invoking the export, or decoding JSON fails
    pub fn call_raw(
        &self,
        name: &str,
        json: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let mut payload = normalize_args_payload(name, json);
        if name == "search" {
            let adapt_sheet = self
                .runtime
                .read()
                .map_err(|_| "wasm runtime lock poisoned".to_owned())?
                .adapt_playlist_to_sheet;
            if adapt_sheet {
                adapt_search_type_to_sheet(&mut payload);
            }
        }
        let input_bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
        drop(payload);
        self.execute_encoded(name, input_bytes)
    }
}
