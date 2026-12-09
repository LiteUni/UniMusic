use url::Url;

fn strip_ipv6_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

/// # Errors
///
/// Returns an error if `raw_url` fails parsing, uses a non-HTTP(S) scheme, or does not match `allowed_hosts`
pub fn check_url_allowed(raw_url: &str, allowed_hosts: &[String]) -> Result<Url, String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("HTTP request to {raw_url} is not allowed"));
    }
    let host = strip_ipv6_brackets(parsed.host_str().unwrap_or_default()).to_ascii_lowercase();
    if host.is_empty() {
        return Err(format!("HTTP request to {raw_url} is not allowed"));
    }

    let allowed = allowed_hosts.iter().any(|pat| {
        let pat_clean = strip_ipv6_brackets(pat.trim()).to_ascii_lowercase();
        if pat_clean.is_empty() {
            return false;
        }
        glob::Pattern::new(&pat_clean).map_or_else(|_| pat_clean == host, |g| g.matches(&host))
    });
    if !allowed {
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
