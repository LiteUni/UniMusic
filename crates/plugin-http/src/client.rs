use std::collections::HashMap;
use std::hint::unlikely;
use std::io::{Read, Write as _};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use plugin_types::{HttpBatchRequest, HttpBatchResponse};
use ureq::RequestExt as _;
use ureq::config::Config;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, parse_pem};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use url::Url;

use crate::policy::{
    default_allow_literal_loopback, is_disallowed_domain, is_disallowed_ip,
    is_literal_loopback_host, is_loopback_url, origin_key, strip_ipv6_brackets, validate_http_url,
};

const MAX_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PREALLOC_BYTES: usize = 256 * 1024;
const MAX_REDIRECT_HOPS: usize = 10;

static TLS_CONFIG: OnceLock<TlsConfig> = OnceLock::new();
static PROXY_AGENT: OnceLock<ureq::Agent> = OnceLock::new();
static DIRECT_STRICT_AGENT: OnceLock<ureq::Agent> = OnceLock::new();
static DIRECT_LOOPBACK_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

#[derive(Debug)]
struct SsrfSafeResolver {
    allow_literal_loopback: bool,
}

impl Resolver for SsrfSafeResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = strip_ipv6_brackets(uri.host().unwrap_or_default()).trim_end_matches('.');
        let allow_loopback = self.allow_literal_loopback && is_literal_loopback_host(host);
        if !allow_loopback && is_disallowed_domain(host) {
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("blocked disallowed host: {host}"),
            )));
        }
        let addrs = DefaultResolver::default().resolve(uri, config, timeout)?;
        for addr in &addrs {
            if is_disallowed_ip(addr.ip(), allow_loopback) {
                return Err(ureq::Error::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("blocked non-public IP address {}", addr.ip()),
                )));
            }
        }
        Ok(addrs)
    }
}

fn shared_agent(bypass_proxy: bool, allow_literal_loopback: bool) -> &'static ureq::Agent {
    match (bypass_proxy, allow_literal_loopback) {
        (false, _) => PROXY_AGENT.get_or_init(|| build_http_agent(false, false)),
        (true, false) => DIRECT_STRICT_AGENT.get_or_init(|| build_http_agent(true, false)),
        (true, true) => DIRECT_LOOPBACK_AGENT.get_or_init(|| build_http_agent(true, true)),
    }
}

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    active_agent: Option<ureq::Agent>,
}

#[derive(Default)]
pub struct RequestCancelHandle {
    state: Mutex<CancelState>,
}

impl RequestCancelHandle {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// # Panics
    ///
    /// Panics if the cancel lock is poisoned
    pub fn cancel(&self) {
        let agent = {
            let mut guard = self.state.lock().expect("request cancel lock poisoned");
            guard.cancelled = true;
            guard.active_agent.take()
        };
        if let Some(agent) = agent {
            agent.shutdown();
        }
    }

    fn is_cancelled(&self) -> bool {
        self.state
            .lock()
            .expect("request cancel lock poisoned")
            .cancelled
    }

    fn register_agent(&self, agent: ureq::Agent) -> bool {
        let mut guard = self.state.lock().expect("request cancel lock poisoned");
        if guard.cancelled {
            return false;
        }
        guard.active_agent = Some(agent);
        true
    }
}

#[must_use]
pub fn default_tls_config() -> TlsConfig {
    TLS_CONFIG
        .get_or_init(|| {
            let certs = std::env::var("SSL_CERT_FILE")
                .or_else(|_| std::env::var("NIX_SSL_CERT_FILE"))
                .ok()
                .and_then(|path| std::fs::read(path).ok())
                .map(|pem| {
                    parse_pem(&pem)
                        .filter_map(|item| match item.ok()? {
                            PemItem::Certificate(cert) => Some(cert.to_owned()),
                            _ => None,
                        })
                        .collect::<Vec<Certificate<'static>>>()
                })
                .filter(|list| !list.is_empty());

            let root_certs = certs.map_or(RootCerts::WebPki, |list| {
                RootCerts::Specific(Arc::new(list))
            });
            TlsConfig::builder().root_certs(root_certs).build()
        })
        .clone()
}

struct RequestState {
    url: Url,
    method: ureq::http::Method,
    body_bytes: Option<Vec<u8>>,
    headers: Vec<(String, String)>,
}

const fn is_restricted_request_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("content-length")
        || name.eq_ignore_ascii_case("transfer-encoding")
        || name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("proxy-connection")
        || name.eq_ignore_ascii_case("te")
        || name.eq_ignore_ascii_case("trailer")
        || name.eq_ignore_ascii_case("upgrade")
}

fn decode_request_body(
    body_base64: Option<&str>,
    body: Option<String>,
) -> Result<Option<Vec<u8>>, Box<HttpBatchResponse>> {
    if let Some(b64) = body_base64 {
        return base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map(Some)
            .map_err(|err| {
                Box::new(batch_error(
                    format!("Invalid base64 request body: {err}"),
                    "ERR_BAD_REQUEST",
                ))
            });
    }
    Ok(body.map(String::into_bytes))
}

fn parse_http_method(raw: &str) -> Result<ureq::http::Method, Box<HttpBatchResponse>> {
    let trimmed = raw.trim();
    let method_name = if trimmed.is_empty() {
        "GET".to_owned()
    } else {
        trimmed.to_ascii_uppercase()
    };
    ureq::http::Method::from_bytes(method_name.as_bytes()).map_err(|err| {
        Box::new(batch_error(
            format!("Unsupported HTTP method {method_name}: {err}"),
            "ERR_BAD_REQUEST",
        ))
    })
}

fn send_request_body<B: ureq::AsSendBody>(
    agent: &ureq::Agent,
    builder: ureq::http::request::Builder,
    body: B,
    timeout: Duration,
) -> Result<ureq::http::Response<ureq::Body>, Box<HttpBatchResponse>> {
    let req = builder
        .body(body)
        .map_err(|err| Box::new(batch_error(err.to_string(), "ERR_BAD_REQUEST")))?;
    req.with_agent(agent)
        .configure()
        .timeout_connect(Some(timeout.min(Duration::from_secs(15))))
        .timeout_global(Some(timeout))
        .run()
        .map_err(|err| match err {
            ureq::Error::Timeout(_) => {
                Box::new(batch_error("timeout exceeded".to_owned(), "ECONNABORTED"))
            }
            ureq::Error::Io(ref io_err)
                if io_err.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                Box::new(batch_error(err.to_string(), "ERR_HOST_NOT_ALLOWED"))
            }
            other => Box::new(batch_error(other.to_string(), "ERR_NETWORK")),
        })
}

fn send_single_hop(
    agent: &ureq::Agent,
    state: &RequestState,
    timeout: Duration,
) -> Result<ureq::http::Response<ureq::Body>, Box<HttpBatchResponse>> {
    let mut builder = ureq::http::Request::builder()
        .method(state.method.clone())
        .uri(state.url.as_str());
    for (name, value) in &state.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    match state.body_bytes.as_deref() {
        Some(bytes) => send_request_body(agent, builder, bytes, timeout),
        None if matches!(state.method.as_str(), "POST" | "PUT" | "PATCH") => {
            send_request_body(agent, builder, b"".as_slice(), timeout)
        }
        None => send_request_body(agent, builder, (), timeout),
    }
}

fn extract_response_headers(
    resp: &ureq::http::Response<ureq::Body>,
    include_raw: bool,
) -> (HashMap<String, String>, Vec<(String, String)>) {
    let cap = resp.headers().len();
    let mut headers: HashMap<String, String> = HashMap::with_capacity(cap);
    let mut raw_headers = if include_raw {
        Vec::with_capacity(cap)
    } else {
        Vec::new()
    };
    for (name, value) in resp.headers() {
        if let Ok(text) = value.to_str() {
            let key = name.as_str();
            if include_raw {
                raw_headers.push((key.to_owned(), text.to_owned()));
            }
            if let Some(existing) = headers.get_mut(key) {
                existing.push_str(", ");
                existing.push_str(text);
            } else {
                headers.insert(key.to_owned(), text.to_owned());
            }
        }
    }
    (headers, raw_headers)
}

fn single_redirect_location(
    resp: &ureq::http::Response<ureq::Body>,
) -> Result<Option<&str>, Box<HttpBatchResponse>> {
    let mut iter = resp.headers().get_all(ureq::http::header::LOCATION).iter();
    let Some(first) = iter.next() else {
        return Ok(None);
    };
    if iter.next().is_some() {
        return Err(Box::new(batch_error(
            "multiple Location headers in redirect response".to_owned(),
            "ERR_BAD_RESPONSE",
        )));
    }
    let loc = first.to_str().map_err(|_| {
        Box::new(batch_error(
            "invalid Location header encoding".to_owned(),
            "ERR_BAD_RESPONSE",
        ))
    })?;
    Ok(Some(loc))
}

fn apply_redirect_hop(
    state: &mut RequestState,
    status: u16,
    location: &str,
    allowed_hosts: Option<&[String]>,
    allow_literal_loopback: bool,
    hops: &mut usize,
) -> Result<(), Box<HttpBatchResponse>> {
    if *hops >= MAX_REDIRECT_HOPS {
        return Err(Box::new(batch_error(
            "too many redirects".to_owned(),
            "ERR_TOO_MANY_REDIRECTS",
        )));
    }
    let trimmed_loc = location.trim();
    if trimmed_loc.is_empty() {
        return Err(Box::new(batch_error(
            "empty redirect Location header".to_owned(),
            "ERR_BAD_RESPONSE",
        )));
    }
    let next_url = state.url.join(trimmed_loc).map_err(|err| {
        Box::new(batch_error(
            format!("Invalid redirect URL: {err}"),
            "ERR_BAD_REQUEST",
        ))
    })?;
    if let Err((msg, code)) =
        validate_http_url(next_url.as_str(), allowed_hosts, allow_literal_loopback)
    {
        return Err(Box::new(batch_error(msg, code)));
    }
    if origin_key(&next_url) != origin_key(&state.url) {
        state.headers.retain(|(k, _)| {
            !k.eq_ignore_ascii_case("authorization")
                && !k.eq_ignore_ascii_case("proxy-authorization")
                && !k.eq_ignore_ascii_case("cookie")
                && !k.eq_ignore_ascii_case("host")
        });
    }
    if matches!(status, 301..=303)
        && !matches!(
            state.method,
            ureq::http::Method::GET | ureq::http::Method::HEAD
        )
    {
        state.method = ureq::http::Method::GET;
        state.body_bytes = None;
        state.headers.retain(|(k, _)| {
            !k.eq_ignore_ascii_case("content-type") && !k.eq_ignore_ascii_case("content-length")
        });
    }
    state.url = next_url;
    *hops += 1;
    Ok(())
}

fn read_bounded_body_base64(
    resp: &mut ureq::http::Response<ureq::Body>,
) -> Result<String, Box<HttpBatchResponse>> {
    let declared_len = resp
        .headers()
        .get(ureq::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    if let Some(len) = declared_len
        && len > MAX_RESPONSE_BYTES
    {
        return Err(Box::new(batch_error(
            format!("HTTP response exceeds maximum {MAX_RESPONSE_BYTES} bytes"),
            "ERR_BAD_RESPONSE",
        )));
    }

    let initial_cap = declared_len
        .and_then(|n| usize::try_from(n).ok())
        .map_or(0, |n| n.min(MAX_PREALLOC_BYTES).div_ceil(3) * 4);
    let mut encoder = base64::write::EncoderStringWriter::from_consumer(
        String::with_capacity(initial_cap),
        &base64::engine::general_purpose::STANDARD,
    );
    let mut reader = resp.body_mut().as_reader().take(MAX_RESPONSE_BYTES + 1);
    let mut chunk = [0_u8; 16 * 1024];
    let mut total = 0_u64;

    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
                if total > MAX_RESPONSE_BYTES {
                    return Err(Box::new(batch_error(
                        format!("HTTP response exceeds maximum {MAX_RESPONSE_BYTES} bytes"),
                        "ERR_BAD_RESPONSE",
                    )));
                }
                if let Err(err) = encoder.write_all(&chunk[..n]) {
                    return Err(Box::new(batch_error(err.to_string(), "ERR_NETWORK")));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => {
                let code = if err.kind() == std::io::ErrorKind::TimedOut {
                    "ECONNABORTED"
                } else {
                    "ERR_NETWORK"
                };
                return Err(Box::new(batch_error(err.to_string(), code)));
            }
        }
    }
    Ok(encoder.into_inner())
}

fn run_http_hops(
    mut state: RequestState,
    allowed_hosts: Option<&[String]>,
    allow_literal_loopback: bool,
    follow_redirects: bool,
    total_budget: Duration,
    cancel: Option<&RequestCancelHandle>,
) -> Result<(ureq::http::Response<ureq::Body>, Url), Box<HttpBatchResponse>> {
    let allow_loopback_hops = allow_literal_loopback && is_loopback_url(&state.url);
    let deadline = Instant::now() + total_budget;
    let mut hops = 0;

    loop {
        if cancel.is_some_and(RequestCancelHandle::is_cancelled) {
            return Err(Box::new(batch_error(
                "request aborted".to_owned(),
                "ERR_NETWORK",
            )));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if unlikely(remaining.is_zero()) {
            return Err(Box::new(batch_error(
                "timeout exceeded".to_owned(),
                "ECONNABORTED",
            )));
        }
        let bypass_proxy = allow_loopback_hops && is_loopback_url(&state.url);
        let resp = if let Some(cancel_handle) = cancel {
            let owned_agent = build_http_agent(bypass_proxy, allow_loopback_hops);
            if !cancel_handle.register_agent(owned_agent.clone()) {
                return Err(Box::new(batch_error(
                    "request aborted".to_owned(),
                    "ERR_NETWORK",
                )));
            }
            send_single_hop(&owned_agent, &state, remaining)?
        } else {
            let agent = shared_agent(bypass_proxy, allow_loopback_hops);
            send_single_hop(agent, &state, remaining)?
        };
        let status = resp.status().as_u16();

        if follow_redirects
            && matches!(status, 301..=303 | 307 | 308)
            && let Some(location) = single_redirect_location(&resp)?
        {
            apply_redirect_hop(
                &mut state,
                status,
                location,
                allowed_hosts,
                allow_loopback_hops,
                &mut hops,
            )?;
            drop(resp);
            continue;
        }
        return Ok((resp, state.url));
    }
}

#[must_use]
pub fn execute_batch_request(
    req: HttpBatchRequest,
    allowed_hosts: Option<&[String]>,
) -> HttpBatchResponse {
    execute_http_request(req, allowed_hosts, default_allow_literal_loopback(), true)
}

pub(crate) fn execute_fetch_request(req: HttpBatchRequest) -> HttpBatchResponse {
    execute_http_request(req, None, default_allow_literal_loopback(), false)
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "policy-parameterized entry point used by integration tests"
    )
)]
pub(crate) fn execute_batch_request_with_policy(
    req: HttpBatchRequest,
    allowed_hosts: Option<&[String]>,
    allow_literal_loopback: bool,
) -> HttpBatchResponse {
    execute_http_request(req, allowed_hosts, allow_literal_loopback, true)
}

fn execute_http_request(
    req: HttpBatchRequest,
    allowed_hosts: Option<&[String]>,
    allow_literal_loopback: bool,
    include_raw_headers: bool,
) -> HttpBatchResponse {
    let url = match validate_http_url(&req.url, allowed_hosts, allow_literal_loopback) {
        Ok(url) => url,
        Err((msg, code)) => return batch_error(msg, code),
    };
    let body_bytes = match decode_request_body(req.body_base64.as_deref(), req.body) {
        Ok(bytes) => bytes,
        Err(err_resp) => return *err_resp,
    };
    let method = match parse_http_method(&req.method) {
        Ok(method) => method,
        Err(err_resp) => return *err_resp,
    };
    let state = RequestState {
        url,
        method,
        body_bytes,
        headers: req
            .headers
            .into_iter()
            .filter(|(k, _)| !is_restricted_request_header(k))
            .collect(),
    };

    let timeout_ms = req.timeout_ms.unwrap_or(10_000).clamp(100, 60_000);
    let total_budget = Duration::from_millis(timeout_ms);
    let (mut resp, _) = match run_http_hops(
        state,
        allowed_hosts,
        allow_literal_loopback,
        req.follow_redirects,
        total_budget,
        None,
    ) {
        Ok(pair) => pair,
        Err(err_resp) => return *err_resp,
    };

    let status = resp.status().as_u16();
    let status_text = resp.status().canonical_reason().unwrap_or("").to_owned();
    let (headers, raw_headers) = extract_response_headers(&resp, include_raw_headers);
    let body_base64 = match read_bounded_body_base64(&mut resp) {
        Ok(encoded) => encoded,
        Err(err_resp) => return *err_resp,
    };
    HttpBatchResponse {
        status,
        status_text,
        headers,
        raw_headers,
        body_base64,
        error: None,
        code: None,
    }
}

fn open_safe_get_inner(
    raw_url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
    allow_literal_loopback: bool,
    cancel: Option<&RequestCancelHandle>,
) -> Result<(ureq::http::Response<ureq::Body>, String), String> {
    let url = validate_http_url(raw_url, None, allow_literal_loopback).map_err(|(msg, _)| msg)?;
    let state = RequestState {
        url,
        method: ureq::http::Method::GET,
        body_bytes: None,
        headers: headers
            .iter()
            .filter(|(k, _)| !is_restricted_request_header(k))
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
    };
    let (resp, final_url) =
        run_http_hops(state, None, allow_literal_loopback, true, timeout, cancel).map_err(
            |err_resp| {
                err_resp
                    .error
                    .unwrap_or_else(|| "request failed".to_owned())
            },
        )?;
    let status = resp.status().as_u16();
    if status >= 400 {
        return Err(format!("http status: {status}"));
    }
    Ok((resp, final_url.into()))
}

/// # Errors
///
/// Returns an error if the URL fails SSRF/scheme validation, redirects fail validation, or the server returns >= 400
pub fn open_safe_get(
    raw_url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
    allow_literal_loopback: bool,
) -> Result<(ureq::http::Response<ureq::Body>, String), String> {
    open_safe_get_inner(raw_url, headers, timeout, allow_literal_loopback, None)
}

/// # Errors
///
/// Returns an error if cancelled, the URL fails SSRF/scheme validation, redirects fail validation, or the server returns >= 400
pub fn open_safe_get_cancellable(
    raw_url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
    allow_literal_loopback: bool,
    cancel: &RequestCancelHandle,
) -> Result<(ureq::http::Response<ureq::Body>, String), String> {
    open_safe_get_inner(
        raw_url,
        headers,
        timeout,
        allow_literal_loopback,
        Some(cancel),
    )
}

fn build_http_agent(bypass_proxy: bool, allow_literal_loopback: bool) -> ureq::Agent {
    let mut builder = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .tls_config(default_tls_config());
    if bypass_proxy {
        // Loopback targets must bypass HTTP_PROXY env vars
        builder = builder.proxy(None);
    }
    ureq::Agent::with_parts(
        builder.build(),
        DefaultConnector::default(),
        SsrfSafeResolver {
            allow_literal_loopback,
        },
    )
}

pub(crate) fn batch_error(message: String, code: &str) -> HttpBatchResponse {
    HttpBatchResponse {
        status: 0,
        status_text: String::new(),
        headers: HashMap::new(),
        raw_headers: Vec::new(),
        body_base64: String::new(),
        error: Some(message),
        code: Some(code.to_owned()),
    }
}
