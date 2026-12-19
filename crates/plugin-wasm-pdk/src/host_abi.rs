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
    if out_offs == 0 {
        return Ok(None);
    }
    let Some(mem) = Memory::find(out_offs) else {
        return Err(Error::msg(format!(
            "invalid host memory handle: {out_offs}"
        )));
    };
    let len = mem.len();
    if len == 0 {
        mem.free();
        return Ok(None);
    }
    // SAFETY: `out_offs` is a live non-empty Extism memory block of length `len`
    let tag = unsafe { extism_pdk::extism::load_u8(out_offs) };
    if tag == 0 {
        mem.free();
        return Ok(None);
    }
    let mut out = vec![0u8; len - 1];
    if !out.is_empty() {
        // SAFETY: `out_offs + 1 .. out_offs + len` lies within the live Extism block `mem`
        unsafe { extism_pdk::extism::load(out_offs + 1, &mut out) };
    }
    mem.free();
    Ok(Some(out))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn call_kv_get(_key: &str) -> Result<Option<Vec<u8>>, Error> {
    Err(Error::msg("unimusic host functions require wasm32 target"))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn call_kv_set(key: &str, tag: u8, val: &[u8]) -> Result<(), Error> {
    let payload_len = 1usize
        .checked_add(val.len())
        .ok_or_else(|| Error::msg("kv value too large"))?;
    let key_mem = Memory::from_bytes(key.as_bytes())?;
    // SAFETY: allocates a linear-memory block of `payload_len` bytes in Extism
    let payload_offs = unsafe { extism_pdk::extism::alloc(payload_len as u64) };
    if payload_offs == 0 {
        key_mem.free();
        return Err(Error::msg("out of wasm memory allocating kv payload"));
    }
    // SAFETY: `payload_offs` is a live allocation of at least 1 byte
    unsafe { extism_pdk::extism::store_u8(payload_offs, tag) };
    if !val.is_empty() {
        // SAFETY: `payload_offs + 1 .. payload_offs + payload_len` lies within the live allocation
        unsafe { extism_pdk::extism::store(payload_offs + 1, val) };
    }
    // SAFETY: both `key_mem` and `payload_offs` are initialized Extism memory blocks valid for `kv_set`
    let out_offs = unsafe { kv_set(key_mem.offset(), payload_offs) };
    key_mem.free();
    // SAFETY: `payload_offs` is no longer used after `kv_set` returns
    unsafe { extism_pdk::extism::free(payload_offs) };
    let _ = read_and_free(out_offs)?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn call_kv_set(_key: &str, _tag: u8, _val: &[u8]) -> Result<(), Error> {
    Err(Error::msg("unimusic host functions require wasm32 target"))
}
