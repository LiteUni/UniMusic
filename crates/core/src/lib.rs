#![feature(mpmc_channel, likely_unlikely)]

mod cache;
mod download;
mod ffi;
mod install;
mod net;
mod registry;
mod runtime;
mod storage;
mod subscriptions;
#[cfg(test)]
mod tests;
mod types;

pub use ffi::{
    PostFn, uc_cache_clear, uc_cache_set_max_bytes, uc_cache_stats, uc_download_track,
    uc_http_fetch_bounded, uc_http_free_bytes, uc_http_free_cstr, uc_http_preflight_media,
    uc_import_playlist, uc_init, uc_lyric, uc_media_source, uc_plugin_install, uc_plugin_move,
    uc_plugin_remove, uc_plugin_set_enabled, uc_plugin_set_quality, uc_plugin_set_variables,
    uc_plugin_update, uc_plugins_list, uc_plugins_update_all, uc_search, uc_subscription_add,
    uc_subscription_remove, uc_subscription_sync, uc_subscriptions_list, uc_top_list_detail,
    uc_top_lists,
};
