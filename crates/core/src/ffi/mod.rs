mod playback;
mod plugins;

use std::ffi::{CStr, c_char};
use std::hint::unlikely;
use std::path::Path;
use std::sync::OnceLock;

use serde::Serialize;

use crate::registry::Core;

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

#[derive(Serialize)]
enum FfiEnvelope<'a, T> {
    #[serde(rename = "ok")]
    Ok(T),
    #[serde(rename = "err")]
    Err(&'a str),
}

pub(super) fn post_result<T: Serialize>(handler: u64, res: &Result<T, String>) {
    let mut buf = Vec::with_capacity(256);
    let ser_res = match res {
        Ok(value) => serde_json::to_writer(&mut buf, &FfiEnvelope::Ok(value)),
        Err(msg) => serde_json::to_writer(&mut buf, &FfiEnvelope::<()>::Err(msg)),
    };
    ser_res.expect("serialize FFI response envelope");
    buf.push(0);

    let post = POST_CB.get().expect("uc_init not called");
    let cstr = CStr::from_bytes_with_nul(&buf).expect("serialized JSON contains NUL");
    // SAFETY: `post` was registered via `uc_init` and `cstr` points to a valid NUL-terminated buffer for this call
    unsafe { post(handler, cstr.as_ptr()) };
}

pub(super) unsafe fn copy_c_str(ptr: *const c_char) -> String {
    if unlikely(ptr.is_null()) {
        return String::new();
    }
    // SAFETY: caller guarantees any non-null pointer references a valid NUL-terminated C string
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

pub(super) fn spawn_reply<T, F>(handler: u64, task: F)
where
    T: Serialize,
    F: FnOnce(&Core) -> Result<T, String> + Send + 'static,
{
    let core = CORE.get().expect("uc_init not called");
    core.task_pool.execute(move || {
        let res = task(core);
        post_result(handler, &res);
    });
}

/// # Safety
///
/// `data_dir` must be null or a valid NUL-terminated C string; `post` must be safe to invoke from worker threads
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_init(data_dir: *const c_char, post: PostFn) {
    // SAFETY: caller upholds `uc_init` C string pointer contract
    let dir = unsafe { copy_c_str(data_dir) };
    let _ = POST_CB.set(post);
    let _ = CORE.get_or_init(|| Core::open(Path::new(&dir)));
}
