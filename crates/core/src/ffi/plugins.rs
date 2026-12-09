use std::ffi::c_char;

use crate::registry::Core;

use super::{copy_c_str, spawn_reply};

#[unsafe(no_mangle)]
pub extern "C" fn uc_plugins_list(handler: u64) {
    spawn_reply(handler, |core| Ok(core.list_items()));
}

/// # Safety
///
/// `url_or_path` must be null or a valid NUL-terminated C string
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_plugin_install(handler: u64, url_or_path: *const c_char) {
    // SAFETY: caller upholds `uc_plugin_install` C string pointer contract
    let input = unsafe { copy_c_str(url_or_path) };
    spawn_reply(handler, move |core| core.install(&input));
}

/// # Safety
///
/// `platform` must be null or a valid NUL-terminated C string
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_plugin_set_enabled(
    handler: u64,
    platform: *const c_char,
    enabled: bool,
) {
    // SAFETY: caller upholds `uc_plugin_set_enabled` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    spawn_reply(handler, move |core| core.set_enabled(&name, enabled));
}

/// # Safety
///
/// `platform` must be null or a valid NUL-terminated C string
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_plugin_remove(handler: u64, platform: *const c_char) {
    // SAFETY: caller upholds `uc_plugin_remove` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    spawn_reply(handler, move |core| core.remove(&name));
}

/// # Safety
///
/// `platform` must be null or a valid NUL-terminated C string
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_plugin_update(handler: u64, platform: *const c_char) {
    // SAFETY: caller upholds `uc_plugin_update` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    spawn_reply(handler, move |core| core.update_plugin(&name));
}

#[unsafe(no_mangle)]
pub extern "C" fn uc_plugins_update_all(handler: u64) {
    spawn_reply(handler, Core::update_all);
}

/// # Safety
///
/// `platform` and `json` must be null or valid NUL-terminated C strings
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_plugin_set_variables(
    handler: u64,
    platform: *const c_char,
    json: *const c_char,
) {
    // SAFETY: caller upholds `platform` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    // SAFETY: caller upholds `json` C string pointer contract
    let vars_json = unsafe { copy_c_str(json) };
    spawn_reply(handler, move |core| core.set_variables(&name, &vars_json));
}

/// # Safety
///
/// `platform` and `quality` must be null or valid NUL-terminated C strings
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_plugin_set_quality(
    handler: u64,
    platform: *const c_char,
    quality: *const c_char,
) {
    // SAFETY: caller upholds `platform` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    // SAFETY: caller upholds `quality` C string pointer contract
    let q = unsafe { copy_c_str(quality) };
    spawn_reply(handler, move |core| core.set_preferred_quality(&name, &q));
}

/// # Safety
///
/// `platform` must be null or a valid NUL-terminated C string
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_plugin_move(handler: u64, platform: *const c_char, new_index: i64) {
    // SAFETY: caller upholds `platform` C string pointer contract
    let name = unsafe { copy_c_str(platform) };
    spawn_reply(handler, move |core| core.move_plugin(&name, new_index));
}

#[unsafe(no_mangle)]
pub extern "C" fn uc_subscriptions_list(handler: u64) {
    spawn_reply(handler, |core| Ok(core.list_subscriptions()));
}

/// # Safety
///
/// `name` and `url` must be null or valid NUL-terminated C strings
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_subscription_add(
    handler: u64,
    name: *const c_char,
    url: *const c_char,
) {
    // SAFETY: caller upholds `name` C string pointer contract
    let sub_name = unsafe { copy_c_str(name) };
    // SAFETY: caller upholds `url` C string pointer contract
    let sub_url = unsafe { copy_c_str(url) };
    spawn_reply(handler, move |core| {
        core.add_subscription(&sub_name, &sub_url)
    });
}

/// # Safety
///
/// `url` must be null or a valid NUL-terminated C string
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_subscription_remove(handler: u64, url: *const c_char) {
    // SAFETY: caller upholds `url` C string pointer contract
    let sub_url = unsafe { copy_c_str(url) };
    spawn_reply(handler, move |core| core.remove_subscription(&sub_url));
}

/// # Safety
///
/// `url` must be null or a valid NUL-terminated C string
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uc_subscription_sync(handler: u64, url: *const c_char) {
    // SAFETY: caller upholds `url` C string pointer contract
    let sub_url = unsafe { copy_c_str(url) };
    spawn_reply(handler, move |core| core.sync_subscriptions(&sub_url));
}
