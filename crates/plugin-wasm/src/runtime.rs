use std::collections::{HashMap, VecDeque};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use extism::{CompiledPlugin, Manifest, Plugin, PluginBuilder, Wasm};
use plugin_types::{
    DEFAULT_PRO_QUALITIES, METHOD_PAIRS, PluginMeta, WasmPluginInfo, normalize_supported_qualities,
};

use crate::abi::should_adapt_playlist_to_sheet;
use crate::host_fns::{RuntimeGeneration, WasmSharedState, build_host_functions};

const MAX_POOL_INSTANCES: usize = 4;
const MAX_WASM_PAGES: u32 = 2048;
const MAX_EXTISM_HTTP_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_EXTISM_VAR_BYTES: u64 = 256 * 1024;
const MAX_INFO_OUTPUT_BYTES: usize = 1024 * 1024;

struct InstancePoolInner {
    available: VecDeque<Plugin>,
    current_size: usize,
}

struct InstancePoolState {
    compiled: Arc<CompiledPlugin>,
    shared: Arc<WasmSharedState>,
    generation: Arc<RuntimeGeneration>,
    inner: Mutex<InstancePoolInner>,
    cond: Condvar,
}

impl Drop for InstancePoolState {
    fn drop(&mut self) {
        if let Ok(inner) = self.inner.get_mut() {
            for plugin in inner.available.drain(..) {
                self.shared.unregister_instance(plugin.id.as_u128());
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct InstancePool(Arc<InstancePoolState>);

impl InstancePool {
    fn new(
        compiled: Arc<CompiledPlugin>,
        shared: Arc<WasmSharedState>,
        generation: Arc<RuntimeGeneration>,
    ) -> Self {
        Self(Arc::new(InstancePoolState {
            compiled,
            shared,
            generation,
            inner: Mutex::new(InstancePoolInner {
                available: VecDeque::new(),
                current_size: 0,
            }),
            cond: Condvar::new(),
        }))
    }

    fn release_reserved_slot(&self) {
        if let Ok(mut guard) = self.0.inner.lock() {
            guard.current_size = guard.current_size.saturating_sub(1);
        }
        self.0.cond.notify_one();
    }

    pub(crate) fn get(&self, timeout: Duration) -> Result<Option<PooledPlugin>, String> {
        let start = Instant::now();
        let mut guard = self
            .0
            .inner
            .lock()
            .map_err(|_| "wasm instance pool lock poisoned".to_owned())?;

        loop {
            if let Some(plugin) = guard.available.pop_front() {
                return Ok(Some(PooledPlugin {
                    plugin: Some(plugin),
                    pool: Arc::clone(&self.0),
                    tainted: false,
                }));
            }
            if guard.current_size < MAX_POOL_INSTANCES {
                guard.current_size += 1;
                drop(guard);
                let plugin = match Plugin::new_from_compiled(&self.0.compiled) {
                    Ok(plugin) => plugin,
                    Err(err) => {
                        self.release_reserved_slot();
                        return Err(format!("{err:#}"));
                    }
                };
                if let Err(err) = self
                    .0
                    .shared
                    .register_instance(plugin.id.as_u128(), &self.0.generation)
                {
                    drop(plugin);
                    self.release_reserved_slot();
                    return Err(err);
                }
                return Ok(Some(PooledPlugin {
                    plugin: Some(plugin),
                    pool: Arc::clone(&self.0),
                    tainted: false,
                }));
            }
            let elapsed = start.elapsed();
            if elapsed >= timeout {
                return Ok(None);
            }
            let (next_guard, wait_res) = self
                .0
                .cond
                .wait_timeout(guard, timeout.saturating_sub(elapsed))
                .map_err(|_| "wasm instance pool lock poisoned".to_owned())?;
            guard = next_guard;
            if wait_res.timed_out() && guard.available.is_empty() {
                return Ok(None);
            }
        }
    }
}

pub(crate) struct PooledPlugin {
    plugin: Option<Plugin>,
    pool: Arc<InstancePoolState>,
    tainted: bool,
}

impl PooledPlugin {
    pub(crate) const fn mark_tainted(&mut self) {
        self.tainted = true;
    }
}

impl Deref for PooledPlugin {
    type Target = Plugin;

    fn deref(&self) -> &Self::Target {
        self.plugin
            .as_ref()
            .expect("pooled plugin is present until drop")
    }
}

impl DerefMut for PooledPlugin {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.plugin
            .as_mut()
            .expect("pooled plugin is present until drop")
    }
}

impl Drop for PooledPlugin {
    fn drop(&mut self) {
        let Some(plugin) = self.plugin.take() else {
            return;
        };
        if self.tainted {
            let plugin_id = plugin.id.as_u128();
            self.pool.shared.unregister_instance(plugin_id);
            self.pool.generation.remove_http_state(plugin_id);
            drop(plugin);
            if let Ok(mut guard) = self.pool.inner.lock() {
                guard.current_size = guard.current_size.saturating_sub(1);
            }
            self.pool.cond.notify_one();
            return;
        }
        if let Ok(mut guard) = self.pool.inner.lock() {
            guard.available.push_back(plugin);
        }
        self.pool.cond.notify_one();
    }
}

pub(crate) struct WasmRuntime {
    pub(crate) meta: PluginMeta,
    pub(crate) granted_hosts: Vec<String>,
    pub(crate) legacy_quality: bool,
    pub(crate) adapt_playlist_to_sheet: bool,
    pub(crate) pool: InstancePool,
}

pub(crate) fn compile_plugin_module(
    wasm_bytes: &[u8],
    timeout: Duration,
    shared: &Arc<WasmSharedState>,
) -> Result<Arc<CompiledPlugin>, String> {
    let wasm = Wasm::data(wasm_bytes.to_vec());
    let mut manifest = Manifest::new([wasm])
        .with_timeout(timeout)
        .with_memory_max(MAX_WASM_PAGES)
        .disallow_all_hosts();
    manifest.memory.max_http_response_bytes = Some(MAX_EXTISM_HTTP_RESPONSE_BYTES);
    manifest.memory.max_var_bytes = Some(MAX_EXTISM_VAR_BYTES);

    let host_fns = build_host_functions(shared);
    PluginBuilder::new(manifest)
        .with_wasi(true)
        .with_http_response_headers(false)
        .with_functions(host_fns)
        .compile()
        .map(Arc::new)
        .map_err(|e| format!("compile wasm plugin: {e:#}"))
}

pub(crate) fn build_runtime_generation(
    compiled: &Arc<CompiledPlugin>,
    mut config: HashMap<String, String>,
    host_override: Option<&[String]>,
    timeout: Duration,
    shared: &Arc<WasmSharedState>,
) -> Result<WasmRuntime, String> {
    config.insert(
        "__unimusic_app_version".to_owned(),
        env!("CARGO_PKG_VERSION").to_owned(),
    );
    config.insert("__unimusic_os".to_owned(), std::env::consts::OS.to_owned());
    config.insert("__unimusic_lang".to_owned(), "zh-CN".to_owned());

    let generation = Arc::new(RuntimeGeneration::new(config));
    let pool = InstancePool::new(Arc::clone(compiled), Arc::clone(shared), generation);

    let mut info = {
        let mut instance = pool
            .get(timeout)
            .map_err(|e| format!("instantiate wasm plugin: {e}"))?
            .ok_or_else(|| "timed out instantiating wasm plugin".to_owned())?;
        let raw_info: Vec<u8> = match instance.call("info", b"".as_slice()) {
            Ok(bytes) => bytes,
            Err(err) => {
                instance.mark_tainted();
                return Err(format!("wasm info() failed: {err:#}"));
            }
        };
        if raw_info.len() > MAX_INFO_OUTPUT_BYTES {
            return Err(format!(
                "wasm info() output exceeds maximum {MAX_INFO_OUTPUT_BYTES} bytes"
            ));
        }
        let mut parsed: WasmPluginInfo = serde_json::from_slice(&raw_info)
            .map_err(|e| format!("invalid wasm info() JSON: {e}"))?;
        if parsed.meta.platform.trim().is_empty() {
            return Err("wasm plugin info() returned empty platform".to_owned());
        }

        for &(musicfree_name, wasm_name) in METHOD_PAIRS {
            if (instance.function_exists(wasm_name) || instance.function_exists(musicfree_name))
                && !parsed
                    .meta
                    .supported_methods
                    .iter()
                    .any(|m| m == musicfree_name)
            {
                parsed
                    .meta
                    .supported_methods
                    .push(musicfree_name.to_owned());
            }
        }
        parsed
    };

    let granted_hosts = host_override.map_or(info.allowed_hosts, <[String]>::to_vec);
    pool.0.generation.set_allowed_hosts(granted_hosts.clone())?;

    let mut quals = normalize_supported_qualities(&info.meta.supported_qualities);
    let mut legacy_quality = false;
    if quals.is_empty()
        && info
            .meta
            .supported_methods
            .iter()
            .any(|m| m == "getMediaSource")
    {
        legacy_quality = true;
        quals = DEFAULT_PRO_QUALITIES
            .iter()
            .map(|&s| s.to_owned())
            .collect();
    }
    info.meta.supported_qualities = quals;
    let adapt_playlist_to_sheet =
        should_adapt_playlist_to_sheet(info.meta.supported_search_type.as_deref());

    Ok(WasmRuntime {
        meta: info.meta,
        granted_hosts,
        legacy_quality,
        adapt_playlist_to_sheet,
        pool,
    })
}
