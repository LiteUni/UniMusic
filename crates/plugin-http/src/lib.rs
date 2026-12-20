#![feature(mpmc_channel, likely_unlikely)]
#![forbid(unsafe_code)]

mod client;
mod policy;
mod pool;
#[cfg(test)]
mod tests;

pub use client::{
    PreflightResult, RequestCancelHandle, default_tls_config, execute_batch_request, open_safe_get,
    open_safe_get_cancellable, preflight_safe_get,
};
pub use policy::{
    check_url_allowed, default_allow_literal_loopback, is_loopback_url_str, validate_http_url,
};
pub use pool::{
    BatchBudget, FetchPool, FetchReply, FetchRequest, FetchResponse, global_fetch_pool,
};
