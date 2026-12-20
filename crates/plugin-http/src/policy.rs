use std::hint::unlikely;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

pub(crate) fn strip_ipv6_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

#[must_use]
pub const fn default_allow_literal_loopback() -> bool {
    // Debug test builds run local tiny_http mocks on literal 127.0.0.1 / [::1]; release builds deny loopback
    cfg!(debug_assertions)
}

fn has_domain_label_suffix(domain: &str, suffix: &str) -> bool {
    domain.eq_ignore_ascii_case(suffix)
        || (domain.len() > suffix.len() + 1
            && domain.as_bytes()[domain.len() - suffix.len() - 1] == b'.'
            && domain[domain.len() - suffix.len()..].eq_ignore_ascii_case(suffix))
}

pub(crate) fn is_disallowed_domain(domain: &str) -> bool {
    let clean = domain.trim_end_matches('.');
    clean.is_empty()
        || has_domain_label_suffix(clean, "localhost")
        || has_domain_label_suffix(clean, "local")
        || has_domain_label_suffix(clean, "internal")
        || has_domain_label_suffix(clean, "arpa")
}

pub(crate) fn is_disallowed_ipv4(v4: Ipv4Addr, allow_literal_loopback: bool) -> bool {
    if allow_literal_loopback && v4 == Ipv4Addr::LOCALHOST {
        return false;
    }
    let o = v4.octets();
    o[0] == 0
        || o[0] == 10
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        || o[0] == 127
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        || o[0] >= 224
}

pub(crate) fn is_disallowed_ipv6(v6: Ipv6Addr, allow_literal_loopback: bool) -> bool {
    if allow_literal_loopback && v6 == Ipv6Addr::LOCALHOST {
        return false;
    }
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_disallowed_ipv4(mapped, false);
    }
    let s = v6.segments();
    let o = v6.octets();
    // IPv4-compatible (::/96), excluding :: and ::1 handled below
    if s[..6] == [0, 0, 0, 0, 0, 0] && v6 != Ipv6Addr::UNSPECIFIED && v6 != Ipv6Addr::LOCALHOST {
        let embedded = Ipv4Addr::new(o[12], o[13], o[14], o[15]);
        return is_disallowed_ipv4(embedded, false);
    }
    if v6.is_unspecified()
        || v6.is_loopback()
        || v6.is_multicast()
        || v6.is_unique_local()
        || v6.is_unicast_link_local()
        || (s[0] & 0xffc0) == 0xfec0
        || (s[0] == 0x2001 && (s[1] == 0x0db8 || s[1] == 0))
        || (s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0)
        || (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0x0001)
    {
        return true;
    }
    if s[0] == 0x2002 {
        let embedded = Ipv4Addr::new(o[2], o[3], o[4], o[5]);
        return is_disallowed_ipv4(embedded, false);
    }
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0 {
        let embedded = Ipv4Addr::new(o[12], o[13], o[14], o[15]);
        return is_disallowed_ipv4(embedded, false);
    }
    false
}

pub(crate) fn is_disallowed_ip(ip: IpAddr, allow_literal_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_ipv4(v4, allow_literal_loopback),
        IpAddr::V6(v6) => is_disallowed_ipv6(v6, allow_literal_loopback),
    }
}

pub(crate) fn is_literal_loopback_host(host: &str) -> bool {
    let clean = strip_ipv6_brackets(host).trim_end_matches('.');
    clean == "127.0.0.1"
        || clean
            .parse::<Ipv6Addr>()
            .is_ok_and(|ip| ip == Ipv6Addr::LOCALHOST)
}

fn validate_url_target(
    parsed: &Url,
    allow_literal_loopback: bool,
) -> Result<(), (String, &'static str)> {
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err((
            format!("Unsupported URL scheme: {}", parsed.scheme()),
            "ERR_BAD_REQUEST",
        ));
    }
    match parsed.host() {
        Some(Host::Ipv4(v4)) if !is_disallowed_ipv4(v4, allow_literal_loopback) => Ok(()),
        Some(Host::Ipv6(v6)) if !is_disallowed_ipv6(v6, allow_literal_loopback) => Ok(()),
        Some(Host::Domain(domain)) if !is_disallowed_domain(domain) => Ok(()),
        _ => Err((
            format!("HTTP request to {parsed} is not allowed"),
            "ERR_HOST_NOT_ALLOWED",
        )),
    }
}

fn host_matches_pattern(host: &str, pattern: &str) -> bool {
    let pat = strip_ipv6_brackets(pattern.trim()).trim_end_matches('.');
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
/// Returns an error if `raw_url` fails parsing, uses a non-HTTP(S) scheme, targets a blocked IP/host, or does not match `allowed_hosts`
pub fn check_url_allowed(raw_url: &str, allowed_hosts: &[String]) -> Result<Url, String> {
    check_url_allowed_with_loopback(raw_url, allowed_hosts, default_allow_literal_loopback())
}

pub(crate) fn check_url_allowed_with_loopback(
    raw_url: &str,
    allowed_hosts: &[String],
    allow_literal_loopback: bool,
) -> Result<Url, String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("HTTP request to {raw_url} is not allowed"));
    }
    let host = strip_ipv6_brackets(parsed.host_str().unwrap_or_default()).trim_end_matches('.');
    if unlikely(host.is_empty()) {
        return Err(format!("HTTP request to {raw_url} is not allowed"));
    }
    if !allowed_hosts
        .iter()
        .any(|pat| host_matches_pattern(host, pat))
    {
        return Err(format!("HTTP request to {raw_url} is not allowed"));
    }
    validate_url_target(&parsed, allow_literal_loopback)
        .map_err(|_| format!("HTTP request to {raw_url} is not allowed"))?;
    Ok(parsed)
}

pub(crate) fn validate_http_url_with_hosts(
    raw_url: &str,
    allowed_hosts: Option<&[String]>,
    allow_literal_loopback: bool,
) -> Result<Url, (String, &'static str)> {
    if let Some(hosts) = allowed_hosts {
        check_url_allowed_with_loopback(raw_url, hosts, allow_literal_loopback)
            .map_err(|msg| (msg, "ERR_HOST_NOT_ALLOWED"))
    } else {
        let parsed =
            Url::parse(raw_url).map_err(|e| (format!("Invalid URL: {e}"), "ERR_BAD_REQUEST"))?;
        validate_url_target(&parsed, allow_literal_loopback)?;
        Ok(parsed)
    }
}

/// # Errors
///
/// Returns an error if `raw_url` fails parsing, uses a non-HTTP(S) scheme, or targets a blocked IP/host
pub fn validate_http_url(raw_url: &str, allow_literal_loopback: bool) -> Result<(), String> {
    validate_http_url_with_hosts(raw_url, None, allow_literal_loopback)
        .map(|_| ())
        .map_err(|(msg, _)| msg)
}

pub(crate) fn origin_key(url: &Url) -> (&str, Option<&str>, Option<u16>) {
    (url.scheme(), url.host_str(), url.port_or_known_default())
}

pub(crate) fn is_loopback_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => has_domain_label_suffix(d.trim_end_matches('.'), "localhost"),
        Some(Host::Ipv4(v4)) => v4.is_loopback(),
        Some(Host::Ipv6(v6)) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

#[must_use]
pub fn is_loopback_url_str(raw_url: &str) -> bool {
    Url::parse(raw_url).is_ok_and(|u| is_loopback_url(&u))
}
