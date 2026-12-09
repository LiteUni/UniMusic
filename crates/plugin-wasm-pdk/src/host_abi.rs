use crate::Error;

#[cfg(target_arch = "wasm32")]
use extism_pdk::Memory;

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "unimusic")]
unsafe extern "C" {
    fn http_batch(reqs_offs: u64) -> u64;
    fn kv_get(key_offs: u64) -> u64;
    fn kv_set(key_offs: u64, payload_offs: u64) -> u64;
}

#[cfg(target_arch = "wasm32")]
fn read_and_free(offs: u64) -> Result<Vec<u8>, Error> {
    if offs == 0 {
        return Ok(Vec::new());
    }
    let Some(mem) = Memory::find(offs) else {
        return Err(Error::msg(format!("invalid host memory handle: {offs}")));
    };
    let bytes = mem.to_vec();
    mem.free();
    Ok(bytes)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn call_http_batch(payload: &[u8]) -> Result<Vec<u8>, Error> {
    let req_mem = Memory::from_bytes(payload)?;
    // SAFETY: `req_mem` is an initialized Extism linear-memory block freed only after the host call returns
    let out_offs = unsafe { http_batch(req_mem.offset()) };
    req_mem.free();
    read_and_free(out_offs)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn call_http_batch(_payload: &[u8]) -> Result<Vec<u8>, Error> {
    Err(Error::msg("unimusic host functions require wasm32 target"))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn call_kv_get(key: &str) -> Result<Option<Vec<u8>>, Error> {
    let key_mem = Memory::from_bytes(key.as_bytes())?;
    // SAFETY: `key_mem` is an initialized Extism linear-memory block freed only after the host call returns
    let out_offs = unsafe { kv_get(key_mem.offset()) };
    key_mem.free();
    let bytes = read_and_free(out_offs)?;
    if bytes.is_empty() || bytes[0] == 0 {
        Ok(None)
    } else {
        Ok(Some(bytes[1..].to_vec()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn call_kv_get(_key: &str) -> Result<Option<Vec<u8>>, Error> {
    Err(Error::msg("unimusic host functions require wasm32 target"))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn call_kv_set(key: &str, payload: &[u8]) -> Result<(), Error> {
    let key_mem = Memory::from_bytes(key.as_bytes())?;
    let val_mem = Memory::from_bytes(payload)?;
    // SAFETY: both `key_mem` and `val_mem` are initialized Extism memory blocks valid for the duration of `kv_set`
    let out_offs = unsafe { kv_set(key_mem.offset(), val_mem.offset()) };
    key_mem.free();
    val_mem.free();
    let _ = read_and_free(out_offs)?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn call_kv_set(_key: &str, _payload: &[u8]) -> Result<(), Error> {
    Err(Error::msg("unimusic host functions require wasm32 target"))
}
