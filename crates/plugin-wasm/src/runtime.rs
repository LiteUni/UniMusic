use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use extism::{Manifest, PluginBuilder, Pool, PoolBuilder, Wasm};
use plugin_types::{
    DEFAULT_PRO_QUALITIES, METHOD_PAIRS, PluginMeta, WasmPluginInfo, normalize_supported_qualities,
};

use crate::host_fns::{WasmSharedState, build_host_functions};

const MAX_POOL_INSTANCES: usize = 4;

pub(crate) struct WasmRuntime {
    pub(crate) meta: PluginMeta,
    pub(crate) granted_hosts: Vec<String>,
    pub(crate) legacy_quality: bool,
    pub(crate) pool: Pool,
}

pub(crate) fn compile_runtime(
    wasm_bytes: &[u8],
    vars: HashMap<String, String>,
    host_override: Option<&[String]>,
    timeout: Duration,
    shared: &Arc<WasmSharedState>,
) -> Result<WasmRuntime, String> {
    let probe_builder = build_plugin_builder(wasm_bytes, vars.clone(), None, timeout, shared);
    let mut probe = probe_builder
        .build()
        .map_err(|e| format!("build wasm probe: {e:#}"))?;
    let raw_info: Vec<u8> = probe
        .call("info", b"".as_slice())
        .map_err(|e| format!("wasm info() failed: {e:#}"))?;
    let mut info: WasmPluginInfo =
        serde_json::from_slice(&raw_info).map_err(|e| format!("invalid wasm info() JSON: {e}"))?;
    if info.meta.platform.trim().is_empty() {
        return Err("wasm plugin info() returned empty platform".to_owned());
    }

    let granted_hosts = host_override.map_or(info.allowed_hosts, <[String]>::to_vec);
    let compiled = build_plugin_builder(
        wasm_bytes,
        vars,
        Some(granted_hosts.as_slice()),
        timeout,
        shared,
    )
    .compile()
    .map_err(|e| format!("compile wasm plugin: {e:#}"))?;

    let pool = PoolBuilder::new()
        .with_max_instances(MAX_POOL_INSTANCES)
        .build(move || extism::Plugin::new_from_compiled(&compiled));

    {
        let instance = pool
            .get(timeout)
            .map_err(|e| format!("instantiate wasm plugin: {e:#}"))?
            .ok_or_else(|| "timed out instantiating wasm plugin".to_owned())?;
        for &(musicfree_name, wasm_name) in METHOD_PAIRS {
            if (instance.function_exists(wasm_name) || instance.function_exists(musicfree_name))
                && !info
                    .meta
                    .supported_methods
                    .iter()
                    .any(|m| m == musicfree_name)
            {
                info.meta.supported_methods.push(musicfree_name.to_owned());
            }
        }
    }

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

    Ok(WasmRuntime {
        meta: info.meta,
        granted_hosts,
        legacy_quality,
        pool,
    })
}

fn build_plugin_builder(
    wasm_bytes: &[u8],
    mut config: HashMap<String, String>,
    allowed_hosts: Option<&[String]>,
    timeout: Duration,
    shared: &Arc<WasmSharedState>,
) -> PluginBuilder<'static> {
    config.insert(
        "__unimusic_app_version".to_owned(),
        env!("CARGO_PKG_VERSION").to_owned(),
    );
    config.insert("__unimusic_os".to_owned(), std::env::consts::OS.to_owned());
    config.insert("__unimusic_lang".to_owned(), "zh-CN".to_owned());

    let wasm = Wasm::data(wasm_bytes.to_vec());
    let mut manifest = Manifest::new([wasm])
        .with_config(config.into_iter())
        .with_timeout(timeout);
    manifest = match allowed_hosts {
        Some(hosts) => manifest.with_allowed_hosts(hosts.iter().cloned()),
        None => manifest.disallow_all_hosts(),
    };

    let host_fns = build_host_functions(shared, allowed_hosts.map(<[String]>::to_vec));
    PluginBuilder::new(manifest)
        .with_wasi(true)
        .with_http_response_headers(true)
        .with_functions(host_fns)
}
