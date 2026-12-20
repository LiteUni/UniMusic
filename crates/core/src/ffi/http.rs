use std::collections::HashMap;
use std::ffi::{CString, c_char};

use serde::Serialize;

use crate::net::{fetch_public_http_bytes_bounded, preflight_media_url};

use super::{copy_c_str_checked, ffi_guard, ffi_guard_or};

#[derive(Serialize)]
#[serde(untagged)]
enum PreflightReply<'a> {
    Ok {
        ok: bool,
        url: &'a str,
        headers: &'a HashMap<String, String>,
    },
    Err {
        ok: bool,
        error: &'a str,
    },
}

fn cstr_from_json<T: Serialize>(value: &T) -> *mut c_char {
    let json = serde_json::to_string(value)
        .unwrap_or_else(|_| r#"{"ok":false,"error":"serialize preflight failed"}"#.to_owned());
    CString::new(json).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// # Safety
///
/// `url` must be null or a valid NUL-terminated C string; `out_ptr` and `out_len` must be non-null writable pointers
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_http_fetch_bounded(
    url: *const c_char,
    max_bytes: usize,
    out_ptr: *mut *mut u8,
    out_len: *mut usize,
) -> bool {
    ffi_guard_or(false, || {
        if !out_ptr.is_null() {
            // SAFETY: caller upholds non-null writable `out_ptr` contract
            unsafe { *out_ptr = std::ptr::null_mut() };
        }
        if !out_len.is_null() {
            // SAFETY: caller upholds non-null writable `out_len` contract
            unsafe { *out_len = 0 };
        }
        if url.is_null() || out_ptr.is_null() || out_len.is_null() {
            return false;
        }
        // SAFETY: caller upholds `url` C string pointer contract
        let Ok(url_str) = (unsafe { copy_c_str_checked(url, "url") }) else {
            return false;
        };
        let Ok(bytes) = fetch_public_http_bytes_bounded(&url_str, max_bytes) else {
            return false;
        };
        let len = bytes.len();
        if len == 0 {
            return true;
        }
        let raw_ptr = Box::into_raw(bytes.into_boxed_slice()).cast::<u8>();
        // SAFETY: `out_ptr` was checked non-null and writable by caller contract
        unsafe { *out_ptr = raw_ptr };
        // SAFETY: `out_len` was checked non-null and writable by caller contract
        unsafe { *out_len = len };
        true
    })
}

/// # Safety
///
/// `ptr` and `len` must either be `(null, 0)` or match a live allocation returned by `uc_http_fetch_bounded`, freed at most once
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_http_free_bytes(ptr: *mut u8, len: usize) {
    ffi_guard(|| {
        if !ptr.is_null() && len > 0 {
            // SAFETY: caller guarantees `ptr` points to `len` valid bytes allocated by `uc_http_fetch_bounded`
            let slice = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
            // SAFETY: `slice` came from `Box<[u8]>::into_raw` with matching `len` and is freed at most once
            let boxed = unsafe { Box::from_raw(slice) };
            drop(boxed);
        }
    });
}

/// # Safety
///
/// `url`, `headers_json`, and `user_agent` must be null or valid NUL-terminated C strings
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_http_preflight_media(
    url: *const c_char,
    headers_json: *const c_char,
    user_agent: *const c_char,
) -> *mut c_char {
    ffi_guard_or(std::ptr::null_mut(), || {
        let res = (|| {
            if url.is_null() {
                return Err("missing media URL".to_owned());
            }
            // SAFETY: caller upholds `url` C string pointer contract
            let url_str = unsafe { copy_c_str_checked(url, "url") }?;
            // SAFETY: caller upholds `headers_json` C string pointer contract
            let headers_str = unsafe { copy_c_str_checked(headers_json, "headers_json") }?;
            // SAFETY: caller upholds `user_agent` C string pointer contract
            let ua_str = unsafe { copy_c_str_checked(user_agent, "user_agent") }?;
            preflight_media_url(&url_str, &headers_str, &ua_str)
        })();
        match res {
            Ok(ok) => cstr_from_json(&PreflightReply::Ok {
                ok: true,
                url: &ok.url,
                headers: &ok.headers,
            }),
            Err(err) => cstr_from_json(&PreflightReply::Err {
                ok: false,
                error: &err,
            }),
        }
    })
}

/// # Safety
///
/// `ptr` must be null or a pointer returned by `uc_http_preflight_media`, freed at most once
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_http_free_cstr(ptr: *mut c_char) {
    ffi_guard(|| {
        if !ptr.is_null() {
            // SAFETY: `ptr` was created via `CString::into_raw` and is freed at most once
            let cstr = unsafe { CString::from_raw(ptr) };
            drop(cstr);
        }
    });
}
