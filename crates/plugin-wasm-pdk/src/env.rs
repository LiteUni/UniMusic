use crate::Error;

/// # Errors
///
/// Returns an error if the Extism config lookup fails
#[cfg_attr(
    not(target_arch = "wasm32"),
    expect(
        clippy::missing_const_for_fn,
        reason = "wasm32 implementation calls non-const extism_pdk::config::get"
    )
)]
pub fn var(key: &str) -> Result<Option<String>, Error> {
    #[cfg(target_arch = "wasm32")]
    {
        extism_pdk::config::get(key)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = key;
        Ok(None)
    }
}

/// # Errors
///
/// Returns an error if the underlying config lookup fails
pub fn var_or(key: &str, default: &str) -> Result<String, Error> {
    let val = var(key)?
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| default.to_owned(), str::to_owned);
    Ok(val)
}

/// # Errors
///
/// Returns an error if the host config lookup fails
pub fn app_version() -> Result<String, Error> {
    var_or("__unimusic_app_version", env!("CARGO_PKG_VERSION"))
}

/// # Errors
///
/// Returns an error if the host config lookup fails
pub fn os() -> Result<String, Error> {
    var_or("__unimusic_os", "")
}

/// # Errors
///
/// Returns an error if the host config lookup fails
pub fn lang() -> Result<String, Error> {
    var_or("__unimusic_lang", "zh-CN")
}
