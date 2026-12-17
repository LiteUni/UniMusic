use std::ffi::c_char;
use std::sync::Arc;

use plugin_types::SearchResponse;

use crate::registry::Core;
use crate::types::{FlattenedSearchResult, flatten_track};

use super::{CORE, copy_c_str, post_result, spawn_reply};

fn build_flattened_search(platform: &str, resp: SearchResponse) -> FlattenedSearchResult {
    FlattenedSearchResult {
        platform: platform.to_owned(),
        is_end: resp.is_end,
        data: resp
            .data
            .into_iter()
            .map(|item| flatten_track(&item, platform))
            .collect(),
    }
}

fn parse_item_json(raw_item: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(raw_item).map_err(|e| format!("invalid raw item JSON: {e}"))
}

/// # Panics
///
/// Panics if `uc_init` has not been called before invoking `uc_search`
///
/// # Safety
///
/// `platform`, `query`, and `search_type` must be null or valid NUL-terminated C strings
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_search(
    handler: u64,
    platform: *const c_char,
    query: *const c_char,
    page: i64,
    search_type: *const c_char,
) {
    // SAFETY: caller upholds `platform` C string pointer contract
    let target = unsafe { copy_c_str(platform) };
    // SAFETY: caller upholds `query` C string pointer contract
    let query_str = unsafe { copy_c_str(query) };
    // SAFETY: caller upholds `search_type` C string pointer contract
    let kind_str = unsafe { copy_c_str(search_type) };
    let core = CORE.get().expect("uc_init not called");

    if target == "*" {
        let targets = core.enabled_plugins("*");
        if targets.is_empty() {
            core.task_pool.execute(move || {
                post_result(
                    handler,
                    &Ok(FlattenedSearchResult {
                        platform: "*".to_owned(),
                        is_end: true,
                        data: Vec::new(),
                    }),
                );
            });
            return;
        }
        let query_arc: Arc<str> = Arc::from(query_str);
        let kind_arc: Arc<str> = Arc::from(kind_str);
        for (name, plugin) in targets {
            let q = Arc::clone(&query_arc);
            let k = Arc::clone(&kind_arc);
            core.task_pool.execute(move || {
                let res = plugin
                    .search(&q, page, &k)
                    .map(|resp| build_flattened_search(&name, resp))
                    .map_err(|err| format!("[{name}] {err}"));
                post_result(handler, &res);
            });
        }
        return;
    }

    spawn_reply(handler, move |core| {
        let plugin = core.get_loaded(&target)?;
        let resp = plugin.search(&query_str, page, &kind_str)?;
        Ok(build_flattened_search(&target, resp))
    });
}

/// # Safety
///
/// `platform`, `raw_item`, and `quality` must be null or valid NUL-terminated C strings
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_media_source(
    handler: u64,
    platform: *const c_char,
    raw_item: *const c_char,
    quality: *const c_char,
) {
    // SAFETY: caller upholds `platform` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    // SAFETY: caller upholds `raw_item` C string pointer contract
    let item_str = unsafe { copy_c_str(raw_item) };
    // SAFETY: caller upholds `quality` C string pointer contract
    let quality_str = unsafe { copy_c_str(quality) };
    spawn_reply(handler, move |core| {
        core.media_source(&name, &item_str, &quality_str)
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn uc_cache_stats(handler: u64) {
    spawn_reply(handler, |core| Ok(core.cache_stats()));
}

#[unsafe(no_mangle)]
pub extern "C" fn uc_cache_set_max_bytes(handler: u64, max_bytes: i64) {
    spawn_reply(handler, move |core| core.set_cache_max_bytes(max_bytes));
}

#[unsafe(no_mangle)]
pub extern "C" fn uc_cache_clear(handler: u64) {
    spawn_reply(handler, Core::clear_cache);
}

/// # Safety
///
/// `platform` and `raw_item` must be null or valid NUL-terminated C strings
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_lyric(handler: u64, platform: *const c_char, raw_item: *const c_char) {
    // SAFETY: caller upholds `platform` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    // SAFETY: caller upholds `raw_item` C string pointer contract
    let item_str = unsafe { copy_c_str(raw_item) };
    spawn_reply(handler, move |core| {
        let item = parse_item_json(&item_str)?;
        let plugin = core.get_loaded(&name)?;
        plugin.get_lyric(&item)
    });
}

/// # Safety
///
/// `platform` must be null or a valid NUL-terminated C string
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_top_lists(handler: u64, platform: *const c_char) {
    // SAFETY: caller upholds `platform` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    spawn_reply(handler, move |core| core.top_lists(&name));
}

/// # Safety
///
/// `platform` and `raw_item` must be null or valid NUL-terminated C strings
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_top_list_detail(
    handler: u64,
    platform: *const c_char,
    raw_item: *const c_char,
    page: i64,
) {
    // SAFETY: caller upholds `platform` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    // SAFETY: caller upholds `raw_item` C string pointer contract
    let item_str = unsafe { copy_c_str(raw_item) };
    spawn_reply(handler, move |core| {
        core.top_list_detail(&name, &item_str, page)
    });
}

/// # Safety
///
/// `platform` and `url_or_id` must be null or valid NUL-terminated C strings
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_import_playlist(
    handler: u64,
    platform: *const c_char,
    url_or_id: *const c_char,
) {
    // SAFETY: caller upholds `platform` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    // SAFETY: caller upholds `url_or_id` C string pointer contract
    let input = unsafe { copy_c_str(url_or_id) };
    spawn_reply(handler, move |core| core.import_playlist(&name, &input));
}

/// # Safety
///
/// `platform`, `raw_item`, `quality`, and `dest_dir` must be null or valid NUL-terminated C strings
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_download_track(
    handler: u64,
    platform: *const c_char,
    raw_item: *const c_char,
    quality: *const c_char,
    dest_dir: *const c_char,
) {
    // SAFETY: caller upholds `platform` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    // SAFETY: caller upholds `raw_item` C string pointer contract
    let item_str = unsafe { copy_c_str(raw_item) };
    // SAFETY: caller upholds `quality` C string pointer contract
    let quality_str = unsafe { copy_c_str(quality) };
    // SAFETY: caller upholds `dest_dir` C string pointer contract
    let dir_str = unsafe { copy_c_str(dest_dir) };
    spawn_reply(handler, move |core| {
        core.download_track(&name, &item_str, &quality_str, &dir_str)
    });
}
