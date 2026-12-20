mod http;
mod playback;
mod plugins;

use std::any::Any;
use std::cell::RefCell;
use std::ffi::{CStr, c_char};
use std::hint::unlikely;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::OnceLock;

use serde::Serialize;

use crate::registry::{Core, TaskPool};

pub use http::{
    uc_http_fetch_bounded, uc_http_free_bytes, uc_http_free_cstr, uc_http_preflight_media,
};
pub use playback::{
    uc_cache_clear, uc_cache_set_max_bytes, uc_cache_stats, uc_download_track, uc_import_playlist,
    uc_lyric, uc_media_source, uc_search, uc_top_list_detail, uc_top_lists,
};
pub use plugins::{
    uc_plugin_install, uc_plugin_move, uc_plugin_remove, uc_plugin_set_enabled,
    uc_plugin_set_quality, uc_plugin_set_variables, uc_plugin_update, uc_plugins_list,
    uc_plugins_update_all, uc_subscription_add, uc_subscription_remove, uc_subscription_sync,
    uc_subscriptions_list,
};

pub type PostFn = unsafe extern "C" fn(u64, *const c_char);

static POST_CB: OnceLock<PostFn> = OnceLock::new();
pub(super) static CORE: OnceLock<Core> = OnceLock::new();

const MAX_RETAINED_REPLY_BUF: usize = 512 * 1024;
const SHRINK_REPLY_BUF_TO: usize = 64 * 1024;

thread_local! {
    static REPLY_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[derive(Serialize)]
enum FfiEnvelope<'a, T> {
    #[serde(rename = "ok")]
    Ok(T),
    #[serde(rename = "err")]
    Err(&'a str),
}

pub(super) fn panic_message(payload: Box<dyn Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(msg) => *msg,
        Err(other) => other
            .downcast_ref::<&str>()
            .map_or_else(|| "unexpected panic".to_owned(), |&s| s.to_owned()),
    }
}

pub(super) fn ffi_guard<F: FnOnce()>(f: F) {
    let _ = catch_unwind(AssertUnwindSafe(f));
}

pub(super) fn ffi_guard_or<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(default)
}

pub(super) fn post_result<T: Serialize>(handler: u64, res: &Result<T, String>) {
    let Some(post) = POST_CB.get() else {
        return;
    };
    let mut buf = REPLY_BUF.with_borrow_mut(std::mem::take);
    buf.clear();
    if buf.capacity() < 256 {
        buf.reserve(256 - buf.capacity());
    }

    let ser_res = match res {
        Ok(value) => serde_json::to_writer(&mut buf, &FfiEnvelope::Ok(value)),
        Err(msg) => serde_json::to_writer(&mut buf, &FfiEnvelope::<()>::Err(msg)),
    };
    if ser_res.is_ok() {
        buf.push(0);
        let ptr = buf.as_ptr().cast::<c_char>();
        // SAFETY: `post` was registered via `uc_init`, JSON serialization never emits interior NUL bytes, and appending `0` guarantees NUL termination for the call duration
        unsafe { post(handler, ptr) };
    } else {
        let fallback = c"{\"err\":\"serialize FFI response failed\"}";
        // SAFETY: `post` was registered via `uc_init` and `fallback` is a valid static CStr
        unsafe { post(handler, fallback.as_ptr()) };
    }

    buf.clear();
    if buf.capacity() > MAX_RETAINED_REPLY_BUF {
        buf.shrink_to(SHRINK_REPLY_BUF_TO);
    }
    REPLY_BUF.with_borrow_mut(|slot| {
        if slot.capacity() < buf.capacity() {
            *slot = buf;
        }
    });
}

pub(super) unsafe fn copy_c_str_checked(ptr: *const c_char, field: &str) -> Result<String, String> {
    if unlikely(ptr.is_null()) {
        return Ok(String::new());
    }
    // SAFETY: caller guarantees any non-null pointer references a valid NUL-terminated C string
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .map(str::to_owned)
        .map_err(|_| format!("invalid UTF-8 in FFI argument: {field}"))
}

pub(super) unsafe fn copy_c_str_or_reply(
    handler: u64,
    ptr: *const c_char,
    field: &str,
) -> Option<String> {
    // SAFETY: caller upholds C string pointer contract
    match unsafe { copy_c_str_checked(ptr, field) } {
        Ok(value) => Some(value),
        Err(err) => {
            post_err_async(handler, err);
            None
        }
    }
}

pub(super) fn post_err_async(handler: u64, err: String) {
    if let Some(core) = CORE.get() {
        core.task_pool.execute(move || {
            post_result::<()>(handler, &Err(err));
        });
    } else {
        post_result::<()>(handler, &Err(err));
    }
}

fn spawn_on_pool<T, F>(handler: u64, select_pool: impl FnOnce(&Core) -> &TaskPool, task: F)
where
    T: Serialize,
    F: FnOnce(&Core) -> Result<T, String> + Send + 'static,
{
    let Some(core) = CORE.get() else {
        post_result::<()>(handler, &Err("uc_init not called".to_owned()));
        return;
    };
    select_pool(core).execute(move || {
        let res = match catch_unwind(AssertUnwindSafe(|| task(core))) {
            Ok(inner) => inner,
            Err(payload) => Err(format!("internal panic: {}", panic_message(payload))),
        };
        post_result(handler, &res);
    });
}

pub(super) fn spawn_reply<T, F>(handler: u64, task: F)
where
    T: Serialize,
    F: FnOnce(&Core) -> Result<T, String> + Send + 'static,
{
    spawn_on_pool(handler, |core| &core.task_pool, task);
}

pub(super) fn spawn_bulk_reply<T, F>(handler: u64, task: F)
where
    T: Serialize,
    F: FnOnce(&Core) -> Result<T, String> + Send + 'static,
{
    spawn_on_pool(handler, |core| &core.bulk_pool, task);
}

/// # Safety
///
/// `data_dir` must be null or a valid NUL-terminated C string; `post` must be safe to invoke from worker threads
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_init(data_dir: *const c_char, post: PostFn) {
    ffi_guard(|| {
        // SAFETY: caller upholds `uc_init` C string pointer contract
        let Ok(dir) = (unsafe { copy_c_str_checked(data_dir, "data_dir") }) else {
            return;
        };
        let _ = POST_CB.set(post);
        let _ = CORE.get_or_init(|| Core::open(Path::new(&dir)));
    });
}
