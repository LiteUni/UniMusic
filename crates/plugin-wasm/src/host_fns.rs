use std::collections::HashMap;
use std::sync::{Arc, MappedRwLockReadGuard, RwLock, RwLockReadGuard};

use extism::{CurrentPlugin, Function, UserData, Val, ValType};
use plugin_http::FetchPool;
use plugin_types::HttpBatchRequest;

const DEFAULT_MAX_KV_BYTES: usize = 4 * 1024 * 1024;
const UNIMUSIC_NAMESPACE: &str = "unimusic";

struct KvStore {
    entries: HashMap<String, Vec<u8>>,
    used_bytes: usize,
}

pub(crate) struct WasmSharedState {
    pub(crate) fetch_pool: FetchPool,
    kv: RwLock<KvStore>,
    pub(crate) max_kv_bytes: usize,
}

impl WasmSharedState {
    pub(crate) fn new(fetch_pool: FetchPool) -> Self {
        Self {
            fetch_pool,
            kv: RwLock::new(KvStore {
                entries: HashMap::new(),
                used_bytes: 0,
            }),
            max_kv_bytes: DEFAULT_MAX_KV_BYTES,
        }
    }

    fn get_kv(&self, key: &str) -> Result<Option<MappedRwLockReadGuard<'_, [u8]>>, extism::Error> {
        let guard = self
            .kv
            .read()
            .map_err(|_| extism::Error::msg("WASM KV lock poisoned"))?;
        Ok(
            RwLockReadGuard::filter_map(guard, |store| store.entries.get(key).map(Vec::as_slice))
                .ok(),
        )
    }
}

fn clone_user_data<T: Clone>(user_data: &UserData<T>) -> Result<T, extism::Error> {
    let arc = user_data.get()?;
    let guard = arc
        .lock()
        .map_err(|_| extism::Error::msg("host state lock poisoned"))?;
    Ok((*guard).clone())
}

fn handle_http_batch(
    plugin: &mut CurrentPlugin,
    inputs: &[Val],
    outputs: &mut [Val],
    user_data: UserData<(Arc<WasmSharedState>, Option<Vec<String>>)>,
) -> Result<(), extism::Error> {
    let (state, hosts_opt) = clone_user_data(&user_data)?;
    drop(user_data);
    let Some(hosts) = hosts_opt else {
        return Err(extism::Error::msg(
            "HTTP requests are not allowed during info()",
        ));
    };
    let raw_reqs: &[u8] = plugin.memory_get_val(&inputs[0])?;
    let reqs: Vec<HttpBatchRequest> = serde_json::from_slice(raw_reqs)?;
    let resps = state.fetch_pool.execute_batch(reqs, Some(hosts));
    let encoded = serde_json::to_vec(&resps)?;
    plugin.memory_set_val(&mut outputs[0], encoded)?;
    Ok(())
}

fn handle_kv_get(
    plugin: &mut CurrentPlugin,
    inputs: &[Val],
    outputs: &mut [Val],
    user_data: UserData<Arc<WasmSharedState>>,
) -> Result<(), extism::Error> {
    let state = clone_user_data(&user_data)?;
    drop(user_data);
    let encoded = {
        let key = plugin.memory_get_val::<&str>(&inputs[0])?;
        state.get_kv(key)?.map_or_else(
            || vec![0],
            |val| {
                let mut buf = Vec::with_capacity(1 + val.len());
                buf.push(1);
                buf.extend_from_slice(&val);
                buf
            },
        )
    };
    plugin.memory_set_val(&mut outputs[0], encoded)?;
    Ok(())
}

fn handle_kv_set(
    plugin: &mut CurrentPlugin,
    inputs: &[Val],
    outputs: &mut [Val],
    user_data: UserData<Arc<WasmSharedState>>,
) -> Result<(), extism::Error> {
    let state = clone_user_data(&user_data)?;
    drop(user_data);
    let key = plugin.memory_get_val::<&str>(&inputs[0])?.to_owned();
    {
        let payload = plugin.memory_get_val::<&[u8]>(&inputs[1])?;
        let mut guard = state
            .kv
            .write()
            .map_err(|_| extism::Error::msg("WASM KV lock poisoned"))?;
        if payload.is_empty() || payload[0] == 0 {
            if let Some(removed) = guard.entries.remove(&key) {
                guard.used_bytes -= key.len() + removed.len();
            }
        } else {
            let val = &payload[1..];
            let cur_used = guard.used_bytes;
            if let Some(existing) = guard.entries.get_mut(&key) {
                let next_total = cur_used - existing.len() + val.len();
                if next_total > state.max_kv_bytes {
                    return Err(extism::Error::msg("WASM KV store quota exceeded"));
                }
                existing.clear();
                existing.extend_from_slice(val);
                guard.used_bytes = next_total;
            } else {
                let added = key.len() + val.len();
                let next_total = cur_used.saturating_add(added);
                if next_total > state.max_kv_bytes {
                    return Err(extism::Error::msg("WASM KV store quota exceeded"));
                }
                guard.used_bytes = next_total;
                guard.entries.insert(key, val.to_vec());
            }
        }
    }
    plugin.memory_set_val(&mut outputs[0], b"1".as_slice())?;
    Ok(())
}

pub(crate) fn build_host_functions(
    shared: &Arc<WasmSharedState>,
    runtime_hosts: Option<Vec<String>>,
) -> Vec<Function> {
    let http_batch_fn = Function::new(
        "http_batch",
        [ValType::I64],
        [ValType::I64],
        UserData::new((Arc::clone(shared), runtime_hosts)),
        handle_http_batch,
    )
    .with_namespace(UNIMUSIC_NAMESPACE);

    let kv_read_fn = Function::new(
        "kv_get",
        [ValType::I64],
        [ValType::I64],
        UserData::new(Arc::clone(shared)),
        handle_kv_get,
    )
    .with_namespace(UNIMUSIC_NAMESPACE);

    let kv_write_fn = Function::new(
        "kv_set",
        [ValType::I64, ValType::I64],
        [ValType::I64],
        UserData::new(Arc::clone(shared)),
        handle_kv_set,
    )
    .with_namespace(UNIMUSIC_NAMESPACE);

    vec![http_batch_fn, kv_read_fn, kv_write_fn]
}
