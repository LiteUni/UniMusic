#![feature(mpmc_channel, likely_unlikely)]
#![forbid(unsafe_code)]

mod client;
mod policy;
mod pool;
#[cfg(test)]
mod tests;

pub use client::{
    RequestCancelHandle, default_tls_config, execute_batch_request, open_safe_get,
    open_safe_get_cancellable,
};
pub use policy::{check_url_allowed, is_loopback_url_str};
pub use pool::{FetchPool, FetchReply, FetchRequest, FetchResponse, global_fetch_pool};
