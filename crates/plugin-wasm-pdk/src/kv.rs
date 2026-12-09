use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{Error, host_abi};

/// # Errors
///
/// Returns an error if the host KV read fails
pub fn get(key: &str) -> Result<Option<Vec<u8>>, Error> {
    if key.is_empty() {
        return Ok(None);
    }
    host_abi::call_kv_get(key)
}

/// # Errors
///
/// Returns an error if `key` is empty or the host KV write exceeds quota
pub fn set(key: &str, val: &[u8]) -> Result<(), Error> {
    if key.is_empty() {
        return Err(Error::msg("kv key cannot be empty"));
    }
    let mut payload = Vec::with_capacity(1 + val.len());
    payload.push(1);
    payload.extend_from_slice(val);
    host_abi::call_kv_set(key, &payload)
}

/// # Errors
///
/// Returns an error if the host KV delete fails
pub fn remove(key: &str) -> Result<(), Error> {
    if key.is_empty() {
        return Ok(());
    }
    host_abi::call_kv_set(key, &[0])
}

/// # Errors
///
/// Returns an error if reading fails or the stored bytes are not valid UTF-8
pub fn get_str(key: &str) -> Result<Option<String>, Error> {
    match get(key)? {
        Some(bytes) => Ok(Some(String::from_utf8(bytes)?)),
        None => Ok(None),
    }
}

/// # Errors
///
/// Returns an error if writing to the host KV store fails
pub fn set_str(key: &str, val: &str) -> Result<(), Error> {
    set(key, val.as_bytes())
}

/// # Errors
///
/// Returns an error if reading fails or JSON deserialization fails
pub fn get_json<T: DeserializeOwned>(key: &str) -> Result<Option<T>, Error> {
    match get(key)? {
        Some(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        None => Ok(None),
    }
}

/// # Errors
///
/// Returns an error if JSON serialization or the host KV write fails
pub fn set_json<T: Serialize>(key: &str, val: &T) -> Result<(), Error> {
    let bytes = serde_json::to_vec(val)?;
    set(key, &bytes)
}
