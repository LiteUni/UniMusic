use std::collections::HashMap;
use std::sync::{Arc, MappedRwLockReadGuard, Mutex, RwLock, RwLockReadGuard};
use std::time::Instant;

use base64::Engine as _;
use extism::convert::MemoryHandle;
use extism::{CurrentPlugin, EXTISM_ENV_MODULE, Function, UserData, Val, ValType};
use plugin_http::{BatchBudget, FetchPool, execute_batch_request};
use plugin_types::HttpBatchRequest;
use serde::Deserialize;

const DEFAULT_MAX_KV_BYTES: usize = 4 * 1024 * 1024;
const MAX_KV_KEY_BYTES: usize = 512;
const MAX_KV_VALUE_BYTES: usize = 1024 * 1024;
const MAX_KV_ENTRIES: usize = 4096;

const MAX_HTTP_BATCH_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_HTTP_BATCH_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
const MAX_HTTP_BATCH_REQUESTS: usize = 32;
const MAX_HTTP_URL_BYTES: usize = 64 * 1024;
const MAX_HTTP_HEADERS: usize = 128;
const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_EXTISM_HTTP_META_BYTES: usize = 64 * 1024;

const MAX_EXTISM_VAR_KEY_BYTES: usize = 512;
const MAX_EXTISM_VAR_VALUE_BYTES: usize = 256 * 1024;
const MAX_EXTISM_VAR_TOTAL_BYTES: usize = 256 * 1024;
const MAX_EXTISM_VAR_ENTRIES: usize = 256;
const MAX_LOG_BYTES: usize = 16 * 1024;

const UNIMUSIC_NAMESPACE: &str = "unimusic";

struct KvStore {
    entries: HashMap<String, Vec<u8>>,
    used_bytes: usize,
    entry_count: usize,
}

type LastHttpMap = Mutex<HashMap<u128, (u16, HashMap<String, String>)>>;

pub(crate) struct RuntimeGeneration {
    config: HashMap<String, String>,
    allowed_hosts: RwLock<Option<Vec<String>>>,
    last_http: LastHttpMap,
}

impl RuntimeGeneration {
    pub(crate) fn new(config: HashMap<String, String>) -> Self {
        Self {
            config,
            allowed_hosts: RwLock::new(None),
            last_http: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn set_allowed_hosts(&self, hosts: Vec<String>) -> Result<(), String> {
        *self
            .allowed_hosts
            .write()
            .map_err(|_| "wasm allowed_hosts lock poisoned".to_owned())? = Some(hosts);
        Ok(())
    }

    fn allowed_hosts(&self) -> Result<Option<Vec<String>>, extism::Error> {
        self.allowed_hosts
            .read()
            .map_err(|_| extism::Error::msg("WASM allowed_hosts lock poisoned"))
            .map(|g| g.clone())
    }

    fn record_http(&self, plugin_id: u128, status: u16, headers: HashMap<String, String>) {
        if let Ok(mut map) = self.last_http.lock() {
            map.insert(plugin_id, (status, headers));
        }
    }

    fn last_http_status(&self, plugin_id: u128) -> u16 {
        self.last_http
            .lock()
            .ok()
            .and_then(|map| map.get(&plugin_id).map(|(s, _)| *s))
            .unwrap_or(0)
    }

    fn last_http_headers(&self, plugin_id: u128) -> Option<HashMap<String, String>> {
        self.last_http
            .lock()
            .ok()
            .and_then(|map| map.get(&plugin_id).map(|(_, h)| h.clone()))
    }

    pub(crate) fn remove_http_state(&self, plugin_id: u128) {
        if let Ok(mut map) = self.last_http.lock() {
            map.remove(&plugin_id);
        }
    }
}

pub(crate) struct WasmSharedState {
    pub(crate) fetch_pool: FetchPool,
    kv: RwLock<KvStore>,
    pub(crate) max_kv_bytes: usize,
    generations: RwLock<HashMap<u128, Arc<RuntimeGeneration>>>,
}

impl WasmSharedState {
    pub(crate) fn new(fetch_pool: FetchPool) -> Self {
        Self {
            fetch_pool,
            kv: RwLock::new(KvStore {
                entries: HashMap::new(),
                used_bytes: 0,
                entry_count: 0,
            }),
            max_kv_bytes: DEFAULT_MAX_KV_BYTES,
            generations: RwLock::new(HashMap::new()),
        }
    }

    pub(crate) fn register_instance(
        &self,
        plugin_id: u128,
        generation: &Arc<RuntimeGeneration>,
    ) -> Result<(), String> {
        self.generations
            .write()
            .map_err(|_| "wasm instance generation lock poisoned".to_owned())?
            .insert(plugin_id, Arc::clone(generation));
        Ok(())
    }

    pub(crate) fn unregister_instance(&self, plugin_id: u128) {
        if let Ok(mut guard) = self.generations.write() {
            guard.remove(&plugin_id);
        }
    }

    fn generation_for(&self, plugin_id: u128) -> Result<Arc<RuntimeGeneration>, extism::Error> {
        let guard = self
            .generations
            .read()
            .map_err(|_| extism::Error::msg("wasm instance generation lock poisoned"))?;
        guard
            .get(&plugin_id)
            .cloned()
            .ok_or_else(|| extism::Error::msg("unregistered wasm instance"))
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

fn read_bounded_handle(
    plugin: &mut CurrentPlugin,
    val: &Val,
    max_bytes: usize,
    label: &str,
) -> Result<MemoryHandle, extism::Error> {
    let offs = val
        .i64()
        .ok_or_else(|| extism::Error::msg(format!("invalid handle argument for {label}")))?
        .cast_unsigned();
    let handle = plugin
        .memory_handle(offs)
        .ok_or_else(|| extism::Error::msg(format!("invalid memory offset for {label}: {offs}")))?;
    if handle.len() > max_bytes {
        if handle.offset() != 0 {
            let _ = plugin.memory_free(handle);
        }
        return Err(extism::Error::msg(format!(
            "{label} exceeds maximum {max_bytes} bytes"
        )));
    }
    Ok(handle)
}

fn free_handle_if_nonzero(plugin: &mut CurrentPlugin, handle: MemoryHandle) {
    if handle.offset() != 0 {
        let _ = plugin.memory_free(handle);
    }
}

fn validate_kv_key(key: &str) -> Result<(), extism::Error> {
    if key.is_empty() || key.len() > MAX_KV_KEY_BYTES {
        return Err(extism::Error::msg(format!(
            "WASM KV key must be 1..={MAX_KV_KEY_BYTES} bytes"
        )));
    }
    if key.contains(['\0', '\\'])
        || key.chars().any(char::is_control)
        || key.split('/').any(|seg| seg == "." || seg == "..")
    {
        return Err(extism::Error::msg("invalid WASM KV key"));
    }
    Ok(())
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn is_valid_header_value(value: &str) -> bool {
    !value
        .bytes()
        .any(|b| b == b'\0' || b == b'\r' || b == b'\n' || (b < 0x20 && b != b'\t') || b == 0x7f)
}

fn validate_batch_request(req: &HttpBatchRequest) -> Result<(), extism::Error> {
    let trimmed_method = req.method.trim();
    if !trimmed_method.is_empty()
        && !matches!(
            trimmed_method.to_ascii_uppercase().as_str(),
            "GET" | "HEAD" | "DELETE" | "POST" | "PUT" | "PATCH"
        )
    {
        return Err(extism::Error::msg(format!(
            "unsupported HTTP method: {trimmed_method}"
        )));
    }
    if req.url.is_empty()
        || req.url.len() > MAX_HTTP_URL_BYTES
        || req.url.bytes().any(|b| b.is_ascii_control())
    {
        return Err(extism::Error::msg("invalid HTTP request URL"));
    }
    if req.headers.len() > MAX_HTTP_HEADERS {
        return Err(extism::Error::msg(format!(
            "too many HTTP headers (max {MAX_HTTP_HEADERS})"
        )));
    }
    let mut header_bytes = 0usize;
    for (k, v) in &req.headers {
        if !is_valid_header_name(k) || !is_valid_header_value(v) {
            return Err(extism::Error::msg(format!("invalid HTTP header: {k}")));
        }
        header_bytes = header_bytes.saturating_add(k.len()).saturating_add(v.len());
        if header_bytes > MAX_HTTP_HEADER_BYTES {
            return Err(extism::Error::msg("HTTP headers exceed maximum size"));
        }
    }
    if let Some(ref body) = req.body
        && body.len() > MAX_HTTP_BODY_BYTES
    {
        return Err(extism::Error::msg("HTTP request body exceeds maximum size"));
    }
    if let Some(ref b64) = req.body_base64
        && b64.len() > (MAX_HTTP_BODY_BYTES / 3 + 2) * 4
    {
        return Err(extism::Error::msg("HTTP request body exceeds maximum size"));
    }
    Ok(())
}

fn remaining_timeout_ms(deadline: Option<Instant>) -> Result<Option<u64>, extism::Error> {
    let Some(dl) = deadline else {
        return Ok(None);
    };
    let remaining = dl.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(extism::Error::msg("timeout exceeded"));
    }
    Ok(Some(
        u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX),
    ))
}

fn ensure_within_deadline(deadline: Option<Instant>) -> Result<(), extism::Error> {
    if deadline.is_some_and(|dl| Instant::now() >= dl) {
        return Err(extism::Error::msg("timeout exceeded"));
    }
    Ok(())
}

fn handle_http_batch(
    plugin: &mut CurrentPlugin,
    inputs: &[Val],
    outputs: &mut [Val],
    user_data: UserData<Arc<WasmSharedState>>,
) -> Result<(), extism::Error> {
    let deadline = plugin.time_remaining().map(|rem| Instant::now() + rem);
    let state = clone_user_data(&user_data)?;
    drop(user_data);
    let generation = state.generation_for(plugin.id().as_u128())?;
    let Some(hosts) = generation.allowed_hosts()? else {
        return Err(extism::Error::msg(
            "HTTP requests are not allowed during info()",
        ));
    };
    let handle = read_bounded_handle(
        plugin,
        &inputs[0],
        MAX_HTTP_BATCH_INPUT_BYTES,
        "http_batch request",
    )?;
    let mut reqs: Vec<HttpBatchRequest> = serde_json::from_slice(plugin.memory_bytes(handle)?)?;
    if reqs.len() > MAX_HTTP_BATCH_REQUESTS {
        return Err(extism::Error::msg(format!(
            "http_batch exceeds maximum {MAX_HTTP_BATCH_REQUESTS} requests"
        )));
    }
    for req in &mut reqs {
        validate_batch_request(req)?;
        if let Some(budget_ms) = remaining_timeout_ms(deadline)? {
            req.timeout_ms = Some(req.timeout_ms.map_or(budget_ms, |t| t.min(budget_ms)));
        }
    }
    ensure_within_deadline(deadline)?;

    let resps = state
        .fetch_pool
        .execute_batch_with_budget(
            reqs,
            Some(hosts),
            BatchBudget {
                deadline,
                max_output_bytes: Some(MAX_HTTP_BATCH_OUTPUT_BYTES),
            },
        )
        .map_err(extism::Error::msg)?;
    ensure_within_deadline(deadline)?;
    let encoded = serde_json::to_vec(&resps)?;
    drop(resps);
    if encoded.len() > MAX_HTTP_BATCH_OUTPUT_BYTES {
        return Err(extism::Error::msg(
            "http_batch response exceeds maximum size",
        ));
    }
    ensure_within_deadline(deadline)?;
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
    let key_handle = read_bounded_handle(plugin, &inputs[0], MAX_KV_KEY_BYTES, "kv_get key")?;
    let key = plugin.memory_str(key_handle)?;
    validate_kv_key(key)?;
    let Some(val) = state.get_kv(key)? else {
        let out = plugin.memory_alloc(1)?;
        plugin.memory_bytes_mut(out)?[0] = 0;
        outputs[0] = Val::I64(out.offset().cast_signed());
        return Ok(());
    };
    let out = plugin.memory_alloc((1 + val.len()) as u64)?;
    let dst = plugin.memory_bytes_mut(out)?;
    dst[0] = 1;
    dst[1..].copy_from_slice(&val);
    drop(val);
    outputs[0] = Val::I64(out.offset().cast_signed());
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
    let key_handle = read_bounded_handle(plugin, &inputs[0], MAX_KV_KEY_BYTES, "kv_set key")?;
    let payload_handle =
        read_bounded_handle(plugin, &inputs[1], 1 + MAX_KV_VALUE_BYTES, "kv_set payload")?;
    let key = plugin.memory_str(key_handle)?.to_owned();
    validate_kv_key(&key)?;
    let payload = plugin.memory_bytes(payload_handle)?;
    let (&tag, val) = payload
        .split_first()
        .ok_or_else(|| extism::Error::msg("empty WASM KV payload"))?;
    if tag > 1 {
        return Err(extism::Error::msg(format!("invalid WASM KV tag: {tag}")));
    }

    let mut guard = state
        .kv
        .write()
        .map_err(|_| extism::Error::msg("WASM KV lock poisoned"))?;
    if tag == 0 {
        if let Some(removed) = guard.entries.remove(&key) {
            guard.used_bytes -= key.len() + removed.len();
            guard.entry_count -= 1;
        }
    } else {
        let cur_used = guard.used_bytes;
        let cur_count = guard.entry_count;
        if let Some(existing) = guard.entries.get_mut(&key) {
            let next_total = cur_used - existing.len() + val.len();
            if next_total > state.max_kv_bytes {
                return Err(extism::Error::msg("WASM KV store quota exceeded"));
            }
            existing.clear();
            existing.extend_from_slice(val);
            guard.used_bytes = next_total;
        } else {
            if cur_count >= MAX_KV_ENTRIES {
                return Err(extism::Error::msg("WASM KV entry limit exceeded"));
            }
            let next_total = cur_used.saturating_add(key.len() + val.len());
            if next_total > state.max_kv_bytes {
                return Err(extism::Error::msg("WASM KV store quota exceeded"));
            }
            guard.entries.insert(key, val.to_vec());
            guard.used_bytes = next_total;
            guard.entry_count = cur_count + 1;
        }
    }
    drop(guard);
    plugin.memory_set_val(&mut outputs[0], b"1".as_slice())?;
    Ok(())
}

#[derive(Deserialize)]
struct ExtismHttpRequest {
    url: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    method: Option<String>,
}

// Shadows Extism's built-in http_request so all WASM HTTP honors plugin-http redirect & SSRF policy
fn handle_extism_http_request(
    plugin: &mut CurrentPlugin,
    inputs: &[Val],
    outputs: &mut [Val],
    user_data: UserData<Arc<WasmSharedState>>,
) -> Result<(), extism::Error> {
    let deadline = plugin.time_remaining().map(|rem| Instant::now() + rem);
    let state = clone_user_data(&user_data)?;
    drop(user_data);

    let plugin_key = plugin.id().as_u128();
    let generation = state.generation_for(plugin_key)?;
    let req_handle = read_bounded_handle(
        plugin,
        &inputs[0],
        MAX_EXTISM_HTTP_META_BYTES,
        "http_request metadata",
    )?;
    let req_res = serde_json::from_slice::<ExtismHttpRequest>(plugin.memory_bytes(req_handle)?);
    free_handle_if_nonzero(plugin, req_handle);
    let req = req_res?;

    let body_offs = inputs[1]
        .i64()
        .ok_or_else(|| extism::Error::msg("invalid body offset for http_request"))?
        .cast_unsigned();
    let body_base64 = if body_offs == 0 {
        None
    } else {
        let body_handle =
            read_bounded_handle(plugin, &inputs[1], MAX_HTTP_BODY_BYTES, "http_request body")?;
        let encoded =
            base64::engine::general_purpose::STANDARD.encode(plugin.memory_bytes(body_handle)?);
        free_handle_if_nonzero(plugin, body_handle);
        Some(encoded)
    };

    let Some(hosts) = generation.allowed_hosts()? else {
        return Err(extism::Error::msg(
            "HTTP requests are not allowed during info()",
        ));
    };

    let timeout_ms = remaining_timeout_ms(deadline)?;
    let batch_req = HttpBatchRequest {
        method: req.method.unwrap_or_else(|| "GET".to_owned()),
        url: req.url,
        headers: req.headers,
        body: None,
        body_base64,
        timeout_ms,
        follow_redirects: true,
    };
    validate_batch_request(&batch_req)?;

    let mut resp = execute_batch_request(batch_req, Some(&hosts));
    let encoded_body = std::mem::take(&mut resp.body_base64);
    generation.record_http(plugin_key, resp.status, resp.headers);
    if let Some(err) = resp.error {
        return Err(extism::Error::msg(err));
    }
    ensure_within_deadline(deadline)?;

    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded_body.trim())
        .map_err(|e| extism::Error::msg(format!("decode HTTP response body: {e}")))?;
    drop(encoded_body);
    plugin.memory_set_val(&mut outputs[0], decoded)?;
    Ok(())
}

fn handle_extism_http_status(
    plugin: &mut CurrentPlugin,
    _inputs: &[Val],
    outputs: &mut [Val],
    user_data: UserData<Arc<WasmSharedState>>,
) -> Result<(), extism::Error> {
    let state = clone_user_data(&user_data)?;
    drop(user_data);
    let key = plugin.id().as_u128();
    let status = state
        .generation_for(key)
        .map_or(0, |generation| generation.last_http_status(key));
    outputs[0] = Val::I32(i32::from(status));
    Ok(())
}

fn handle_extism_http_headers(
    plugin: &mut CurrentPlugin,
    _inputs: &[Val],
    outputs: &mut [Val],
    user_data: UserData<Arc<WasmSharedState>>,
) -> Result<(), extism::Error> {
    let state = clone_user_data(&user_data)?;
    drop(user_data);
    let key = plugin.id().as_u128();
    let headers = state
        .generation_for(key)
        .ok()
        .and_then(|generation| generation.last_http_headers(key));
    if let Some(hdrs) = headers {
        let json = serde_json::to_string(&hdrs)?;
        plugin.memory_set_val(&mut outputs[0], json)?;
    } else {
        outputs[0] = Val::I64(0);
    }
    Ok(())
}

fn handle_extism_config_get(
    plugin: &mut CurrentPlugin,
    inputs: &[Val],
    outputs: &mut [Val],
    user_data: UserData<Arc<WasmSharedState>>,
) -> Result<(), extism::Error> {
    let state = clone_user_data(&user_data)?;
    drop(user_data);
    let generation = state.generation_for(plugin.id().as_u128())?;
    let key_handle = read_bounded_handle(
        plugin,
        &inputs[0],
        MAX_EXTISM_VAR_KEY_BYTES,
        "config_get key",
    )?;
    let val = {
        let key = plugin.memory_str(key_handle)?;
        generation.config.get(key).cloned()
    };
    free_handle_if_nonzero(plugin, key_handle);

    match val {
        Some(text) => plugin.memory_set_val(&mut outputs[0], text)?,
        None => outputs[0] = Val::I64(0),
    }
    Ok(())
}

fn handle_extism_var_get(
    plugin: &mut CurrentPlugin,
    inputs: &[Val],
    outputs: &mut [Val],
    _: UserData<()>,
) -> Result<(), extism::Error> {
    let key_handle =
        read_bounded_handle(plugin, &inputs[0], MAX_EXTISM_VAR_KEY_BYTES, "var_get key")?;
    let key = plugin.memory_str(key_handle)?.to_owned();
    free_handle_if_nonzero(plugin, key_handle);

    let val = plugin.vars().get(&key).cloned();

    match val {
        Some(bytes) => plugin.memory_set_val(&mut outputs[0], bytes)?,
        None => outputs[0] = Val::I64(0),
    }
    Ok(())
}

fn handle_extism_var_set(
    plugin: &mut CurrentPlugin,
    inputs: &[Val],
    _outputs: &mut [Val],
    _: UserData<()>,
) -> Result<(), extism::Error> {
    let key_handle =
        read_bounded_handle(plugin, &inputs[0], MAX_EXTISM_VAR_KEY_BYTES, "var_set key")?;
    let key = plugin.memory_str(key_handle)?.to_owned();
    free_handle_if_nonzero(plugin, key_handle);
    if key.is_empty() {
        return Err(extism::Error::msg("var_set key cannot be empty"));
    }

    let val_offs = inputs[1]
        .i64()
        .ok_or_else(|| extism::Error::msg("invalid value offset for var_set"))?
        .cast_unsigned();
    if val_offs == 0 {
        plugin.vars_mut().remove(&key);
        return Ok(());
    }

    let val_handle = read_bounded_handle(
        plugin,
        &inputs[1],
        MAX_EXTISM_VAR_VALUE_BYTES,
        "var_set value",
    )?;
    let val = plugin.memory_bytes(val_handle)?.to_vec();
    free_handle_if_nonzero(plugin, val_handle);

    let vars = plugin.vars_mut();
    let existing_len = vars.get(&key).map_or(0, Vec::len);
    if existing_len == 0 && vars.len() >= MAX_EXTISM_VAR_ENTRIES {
        return Err(extism::Error::msg("Extism variable count limit exceeded"));
    }
    let current_bytes: usize = vars.iter().map(|(k, v)| k.len() + v.len()).sum();
    let next_bytes = if existing_len == 0 {
        current_bytes.saturating_add(key.len() + val.len())
    } else {
        current_bytes - existing_len + val.len()
    };
    if next_bytes > MAX_EXTISM_VAR_TOTAL_BYTES {
        return Err(extism::Error::msg("Extism variable store is full"));
    }
    vars.insert(key, val);
    Ok(())
}

fn handle_extism_log(
    plugin: &mut CurrentPlugin,
    inputs: &[Val],
    _outputs: &mut [Val],
    _: UserData<()>,
) -> Result<(), extism::Error> {
    let handle = read_bounded_handle(plugin, &inputs[0], MAX_LOG_BYTES, "log message")?;
    free_handle_if_nonzero(plugin, handle);
    Ok(())
}

pub(crate) fn build_host_functions(shared: &Arc<WasmSharedState>) -> Vec<Function> {
    let mut fns = vec![
        Function::new(
            "http_batch",
            [ValType::I64],
            [ValType::I64],
            UserData::new(Arc::clone(shared)),
            handle_http_batch,
        )
        .with_namespace(UNIMUSIC_NAMESPACE),
        Function::new(
            "kv_get",
            [ValType::I64],
            [ValType::I64],
            UserData::new(Arc::clone(shared)),
            handle_kv_get,
        )
        .with_namespace(UNIMUSIC_NAMESPACE),
        Function::new(
            "kv_set",
            [ValType::I64, ValType::I64],
            [ValType::I64],
            UserData::new(Arc::clone(shared)),
            handle_kv_set,
        )
        .with_namespace(UNIMUSIC_NAMESPACE),
        Function::new(
            "http_request",
            [ValType::I64, ValType::I64],
            [ValType::I64],
            UserData::new(Arc::clone(shared)),
            handle_extism_http_request,
        )
        .with_namespace(EXTISM_ENV_MODULE),
        Function::new(
            "http_status_code",
            [],
            [ValType::I32],
            UserData::new(Arc::clone(shared)),
            handle_extism_http_status,
        )
        .with_namespace(EXTISM_ENV_MODULE),
        Function::new(
            "http_headers",
            [],
            [ValType::I64],
            UserData::new(Arc::clone(shared)),
            handle_extism_http_headers,
        )
        .with_namespace(EXTISM_ENV_MODULE),
        Function::new(
            "config_get",
            [ValType::I64],
            [ValType::I64],
            UserData::new(Arc::clone(shared)),
            handle_extism_config_get,
        )
        .with_namespace(EXTISM_ENV_MODULE),
        Function::new(
            "var_get",
            [ValType::I64],
            [ValType::I64],
            UserData::new(()),
            handle_extism_var_get,
        )
        .with_namespace(EXTISM_ENV_MODULE),
        Function::new(
            "var_set",
            [ValType::I64, ValType::I64],
            [],
            UserData::new(()),
            handle_extism_var_set,
        )
        .with_namespace(EXTISM_ENV_MODULE),
    ];

    for log_fn in [
        "log_warn",
        "log_info",
        "log_debug",
        "log_error",
        "log_trace",
    ] {
        fns.push(
            Function::new(
                log_fn,
                [ValType::I64],
                [],
                UserData::new(()),
                handle_extism_log,
            )
            .with_namespace(EXTISM_ENV_MODULE),
        );
    }

    fns
}
