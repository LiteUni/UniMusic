use std::hint::unlikely;

use url::Url;

fn strip_ipv6_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

fn host_matches_pattern(host: &str, pattern: &str) -> bool {
    let pat = strip_ipv6_brackets(pattern.trim());
    if pat.is_empty() {
        return false;
    }
    if !pat.contains(['*', '?', '[']) {
        return pat.eq_ignore_ascii_case(host);
    }
    if let Some(suffix) = pat.strip_prefix("*.")
        && !suffix.is_empty()
        && !suffix.contains(['*', '?', '['])
        && let Some(dot_idx) = host.len().checked_sub(suffix.len() + 1)
        && dot_idx > 0
        && host.as_bytes().get(dot_idx) == Some(&b'.')
        && host
            .get(dot_idx + 1..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
    {
        return true;
    }
    let pat_lower = pat.to_ascii_lowercase();
    let host_lower = host.to_ascii_lowercase();
    glob::Pattern::new(&pat_lower)
        .map_or_else(|_| pat_lower == host_lower, |g| g.matches(&host_lower))
}

/// # Errors
///
/// Returns an error if `raw_url` fails parsing, uses a non-HTTP(S) scheme, or does not match `allowed_hosts`
pub fn check_url_allowed(raw_url: &str, allowed_hosts: &[String]) -> Result<Url, String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("HTTP request to {raw_url} is not allowed"));
    }
    let host = strip_ipv6_brackets(parsed.host_str().unwrap_or_default());
    if unlikely(host.is_empty()) {
        return Err(format!("HTTP request to {raw_url} is not allowed"));
    }

    if !allowed_hosts
        .iter()
        .any(|pat| host_matches_pattern(host, pat))
    {
        return Err(format!("HTTP request to {raw_url} is not allowed"));
    }
    Ok(parsed)
}

pub(crate) fn validate_http_url(
    raw_url: &str,
    allowed_hosts: Option<&[String]>,
) -> Result<Url, (String, &'static str)> {
    if let Some(hosts) = allowed_hosts {
        check_url_allowed(raw_url, hosts).map_err(|msg| (msg, "ERR_HOST_NOT_ALLOWED"))
    } else {
        let parsed =
            Url::parse(raw_url).map_err(|e| (format!("Invalid URL: {e}"), "ERR_BAD_REQUEST"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err((
                format!("Unsupported URL scheme: {}", parsed.scheme()),
                "ERR_BAD_REQUEST",
            ));
        }
        Ok(parsed)
    }
}

pub(crate) fn origin_key(url: &Url) -> (&str, Option<&str>, Option<u16>) {
    (url.scheme(), url.host_str(), url.port_or_known_default())
}

pub(crate) fn is_loopback_url(url: &Url) -> bool {
    let host = strip_ipv6_brackets(url.host_str().unwrap_or_default());
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

#[must_use]
pub fn is_loopback_url_str(raw_url: &str) -> bool {
    Url::parse(raw_url).is_ok_and(|u| is_loopback_url(&u))
}
