use std::collections::HashMap;
use std::hint::unlikely;
use std::io::{Read, Write as _};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    is_literal_loopback_host, is_loopback_url, origin_key, strip_ipv6_brackets,
    validate_http_url_with_hosts,
};

const MAX_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PREALLOC_BYTES: usize = 256 * 1024;
const MAX_REDIRECT_HOPS: usize = 10;
pub(crate) const BATCH_OUTPUT_LIMIT_ERR: &str = "http_batch response exceeds maximum size";

pub(crate) struct OutputBudget {
    used: AtomicUsize,
    limit: usize,
    exceeded: AtomicBool,
}

impl OutputBudget {
    pub(crate) const fn new(limit: usize) -> Self {
        Self {
            used: AtomicUsize::new(0),
            limit,
            exceeded: AtomicBool::new(false),
        }
    }

    pub(crate) fn is_exceeded(&self) -> bool {
        self.exceeded.load(Ordering::Acquire)
    }

    pub(crate) fn mark_exceeded(&self) {
        self.exceeded.store(true, Ordering::Release);
    }

    pub(crate) fn remaining(&self) -> usize {
        self.limit.saturating_sub(self.used.load(Ordering::Acquire))
    }

    pub(crate) fn try_reserve(&self, bytes: usize) -> bool {
        if self.is_exceeded() {
            return false;
        }
        if bytes == 0 {
            return true;
        }
        let mut current = self.used.load(Ordering::Relaxed);
        loop {
            let Some(next) = current.checked_add(bytes) else {
                self.mark_exceeded();
                return false;
            };
            if next > self.limit {
                self.mark_exceeded();
                return false;
            }
            match self.used.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }
}

fn json_str_bytes(s: &str) -> usize {
    let mut len = 2 + s.len();
    for b in s.bytes() {
        if matches!(b, b'"' | b'\\') {
            len += 1;
        } else if b < 0x20 {
            len += match b {
                b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 1,
                _ => 5,
            };
        }
    }
    len
}

const fn u16_decimal_digits(mut n: u16) -> usize {
    let mut digits = 1;
    while n >= 10 {
        digits += 1;
        n /= 10;
    }
    digits
}

fn estimate_response_envelope_bytes(
    status: u16,
    status_text: &str,
    headers: &HashMap<String, String>,
    raw_headers: &[(String, String)],
    error: Option<&str>,
    code: Option<&str>,
) -> usize {
    let mut total = 70 + u16_decimal_digits(status) + json_str_bytes(status_text);
    if !headers.is_empty() {
        total += headers.len() - 1;
        for (k, v) in headers {
            total += json_str_bytes(k) + 1 + json_str_bytes(v);
        }
    }
    if !raw_headers.is_empty() {
        total += raw_headers.len() - 1;
        for (k, v) in raw_headers {
            total += 3 + json_str_bytes(k) + json_str_bytes(v);
        }
    }
    if let Some(err) = error {
        total += 9 + json_str_bytes(err);
    }
    if let Some(c) = code {
        total += 8 + json_str_bytes(c);
    }
    total
}

pub(crate) fn account_error_response(
    resp: HttpBatchResponse,
    budget: Option<&OutputBudget>,
) -> Result<HttpBatchResponse, String> {
    if let Some(ob) = budget {
        let bytes = estimate_response_envelope_bytes(
            resp.status,
            &resp.status_text,
            &resp.headers,
            &resp.raw_headers,
            resp.error.as_deref(),
            resp.code.as_deref(),
        );
        if !ob.try_reserve(bytes) {
            return Err(BATCH_OUTPUT_LIMIT_ERR.to_owned());
        }
    }
    Ok(resp)
}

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
    extra_header: Option<(&str, &str)>,
) -> Result<ureq::http::Response<ureq::Body>, Box<HttpBatchResponse>> {
    let mut builder = ureq::http::Request::builder()
        .method(state.method.clone())
        .uri(state.url.as_str());
    for (name, value) in &state.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    if let Some((name, value)) = extra_header {
        builder = builder.header(name, value);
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
        validate_http_url_with_hosts(next_url.as_str(), allowed_hosts, allow_literal_loopback)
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

enum RequestFailure {
    Response(Box<HttpBatchResponse>),
    BudgetExceeded,
}

struct BudgetedBase64Buf<'a> {
    buf: String,
    budget: Option<&'a OutputBudget>,
}

impl base64::write::StrConsumer for BudgetedBase64Buf<'_> {
    fn consume(&mut self, chunk: &str) {
        if let Some(budget) = self.budget
            && !budget.try_reserve(chunk.len())
        {
            self.buf.clear();
            self.buf.shrink_to_fit();
            return;
        }
        self.buf.push_str(chunk);
    }
}

fn read_bounded_body_base64(
    resp: &mut ureq::http::Response<ureq::Body>,
    deadline: Option<Instant>,
    output_budget: Option<&OutputBudget>,
) -> Result<String, RequestFailure> {
    if output_budget.is_some_and(OutputBudget::is_exceeded) {
        return Err(RequestFailure::BudgetExceeded);
    }
    let declared_len = resp
        .headers()
        .get(ureq::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    if let Some(len) = declared_len {
        if len > MAX_RESPONSE_BYTES {
            return Err(RequestFailure::Response(Box::new(batch_error(
                format!("HTTP response exceeds maximum {MAX_RESPONSE_BYTES} bytes"),
                "ERR_BAD_RESPONSE",
            ))));
        }
        if let Some(ob) = output_budget {
            let expected_b64 = len.div_ceil(3).saturating_mul(4);
            if expected_b64 > u64::try_from(ob.remaining()).unwrap_or(u64::MAX) {
                ob.mark_exceeded();
                return Err(RequestFailure::BudgetExceeded);
            }
        }
    }
    if deadline.is_some_and(|dl| Instant::now() >= dl) {
        return Err(RequestFailure::Response(Box::new(batch_error(
            "timeout exceeded".to_owned(),
            "ECONNABORTED",
        ))));
    }

    let max_prealloc = output_budget.map_or(MAX_PREALLOC_BYTES, |ob| {
        MAX_PREALLOC_BYTES.min(ob.remaining())
    });
    let initial_cap = declared_len
        .and_then(|n| usize::try_from(n).ok())
        .map_or(0, |n| n.div_ceil(3).saturating_mul(4).min(max_prealloc));
    let mut consumer = BudgetedBase64Buf {
        buf: String::with_capacity(initial_cap),
        budget: output_budget,
    };
    let mut encoder = base64::write::EncoderStringWriter::from_consumer(
        &mut consumer,
        &base64::engine::general_purpose::STANDARD,
    );
    let mut reader = resp.body_mut().as_reader().take(MAX_RESPONSE_BYTES + 1);
    let mut chunk = [0_u8; 16 * 1024];
    let mut total = 0_u64;

    loop {
        if output_budget.is_some_and(OutputBudget::is_exceeded) {
            return Err(RequestFailure::BudgetExceeded);
        }
        if deadline.is_some_and(|dl| Instant::now() >= dl) {
            return Err(RequestFailure::Response(Box::new(batch_error(
                "timeout exceeded".to_owned(),
                "ECONNABORTED",
            ))));
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
                if total > MAX_RESPONSE_BYTES {
                    return Err(RequestFailure::Response(Box::new(batch_error(
                        format!("HTTP response exceeds maximum {MAX_RESPONSE_BYTES} bytes"),
                        "ERR_BAD_RESPONSE",
                    ))));
                }
                if let Err(err) = encoder.write_all(&chunk[..n]) {
                    return Err(RequestFailure::Response(Box::new(batch_error(
                        err.to_string(),
                        "ERR_NETWORK",
                    ))));
                }
                if output_budget.is_some_and(OutputBudget::is_exceeded) {
                    return Err(RequestFailure::BudgetExceeded);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => {
                let code = if err.kind() == std::io::ErrorKind::TimedOut
                    || deadline.is_some_and(|dl| Instant::now() >= dl)
                {
                    "ECONNABORTED"
                } else {
                    "ERR_NETWORK"
                };
                return Err(RequestFailure::Response(Box::new(batch_error(
                    err.to_string(),
                    code,
                ))));
            }
        }
    }
    let _ = encoder.into_inner();
    if output_budget.is_some_and(OutputBudget::is_exceeded) {
        return Err(RequestFailure::BudgetExceeded);
    }
    Ok(consumer.buf)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal hop engine threads policy, deadline, cancel handle, extra header, and batch budget without extra heap boxing"
)]
fn run_http_hops(
    mut state: RequestState,
    allowed_hosts: Option<&[String]>,
    allow_literal_loopback: bool,
    follow_redirects: bool,
    deadline: Instant,
    cancel: Option<&RequestCancelHandle>,
    extra_hop_header: Option<(&str, &str)>,
    output_budget: Option<&OutputBudget>,
) -> Result<(ureq::http::Response<ureq::Body>, RequestState), RequestFailure> {
    let allow_loopback_hops = allow_literal_loopback && is_loopback_url(&state.url);
    let mut hops = 0;

    loop {
        if output_budget.is_some_and(OutputBudget::is_exceeded) {
            return Err(RequestFailure::BudgetExceeded);
        }
        if cancel.is_some_and(RequestCancelHandle::is_cancelled) {
            return Err(RequestFailure::Response(Box::new(batch_error(
                "request aborted".to_owned(),
                "ERR_NETWORK",
            ))));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if unlikely(remaining.is_zero()) {
            return Err(RequestFailure::Response(Box::new(batch_error(
                "timeout exceeded".to_owned(),
                "ECONNABORTED",
            ))));
        }
        let bypass_proxy = allow_loopback_hops && is_loopback_url(&state.url);
        let resp = if let Some(cancel_handle) = cancel {
            let owned_agent = build_http_agent(bypass_proxy, allow_loopback_hops);
            if !cancel_handle.register_agent(owned_agent.clone()) {
                return Err(RequestFailure::Response(Box::new(batch_error(
                    "request aborted".to_owned(),
                    "ERR_NETWORK",
                ))));
            }
            send_single_hop(&owned_agent, &state, remaining, extra_hop_header)
                .map_err(RequestFailure::Response)?
        } else {
            let agent = shared_agent(bypass_proxy, allow_loopback_hops);
            send_single_hop(agent, &state, remaining, extra_hop_header)
                .map_err(RequestFailure::Response)?
        };
        let status = resp.status().as_u16();

        if follow_redirects
            && matches!(status, 301..=303 | 307 | 308)
            && let Some(location) =
                single_redirect_location(&resp).map_err(RequestFailure::Response)?
        {
            apply_redirect_hop(
                &mut state,
                status,
                location,
                allowed_hosts,
                allow_loopback_hops,
                &mut hops,
            )
            .map_err(RequestFailure::Response)?;
            drop(resp);
            continue;
        }
        return Ok((resp, state));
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

pub(crate) fn execute_batch_request_with_budget(
    req: HttpBatchRequest,
    allowed_hosts: Option<&[String]>,
    batch_deadline: Option<Instant>,
    output_budget: Option<&OutputBudget>,
) -> Result<HttpBatchResponse, String> {
    execute_http_request_inner(
        req,
        allowed_hosts,
        default_allow_literal_loopback(),
        true,
        batch_deadline,
        output_budget,
    )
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
    execute_http_request_inner(
        req,
        allowed_hosts,
        allow_literal_loopback,
        include_raw_headers,
        None,
        None,
    )
    .unwrap_or_else(|err| batch_error(err, "ERR_BAD_RESPONSE"))
}

fn reserve_body_error_diff(
    err_resp: HttpBatchResponse,
    envelope_bytes: usize,
    output_budget: Option<&OutputBudget>,
) -> Result<HttpBatchResponse, String> {
    if let Some(ob) = output_budget {
        let err_bytes = estimate_response_envelope_bytes(
            err_resp.status,
            &err_resp.status_text,
            &err_resp.headers,
            &err_resp.raw_headers,
            err_resp.error.as_deref(),
            err_resp.code.as_deref(),
        );
        let extra = err_bytes.saturating_sub(envelope_bytes);
        if extra > 0 && !ob.try_reserve(extra) {
            return Err(BATCH_OUTPUT_LIMIT_ERR.to_owned());
        }
    }
    Ok(err_resp)
}

fn prepare_request_state(
    req: HttpBatchRequest,
    allowed_hosts: Option<&[String]>,
    allow_literal_loopback: bool,
) -> Result<RequestState, Box<HttpBatchResponse>> {
    let url = validate_http_url_with_hosts(&req.url, allowed_hosts, allow_literal_loopback)
        .map_err(|(msg, code)| Box::new(batch_error(msg, code)))?;
    let body_bytes = decode_request_body(req.body_base64.as_deref(), req.body)?;
    let method = parse_http_method(&req.method)?;
    Ok(RequestState {
        url,
        method,
        body_bytes,
        headers: req
            .headers
            .into_iter()
            .filter(|(k, _)| !is_restricted_request_header(k))
            .collect(),
    })
}

fn execute_http_request_inner(
    req: HttpBatchRequest,
    allowed_hosts: Option<&[String]>,
    allow_literal_loopback: bool,
    include_raw_headers: bool,
    batch_deadline: Option<Instant>,
    output_budget: Option<&OutputBudget>,
) -> Result<HttpBatchResponse, String> {
    if output_budget.is_some_and(OutputBudget::is_exceeded) {
        return Err(BATCH_OUTPUT_LIMIT_ERR.to_owned());
    }
    if batch_deadline.is_some_and(|dl| Instant::now() >= dl) {
        return account_error_response(
            batch_error("timeout exceeded".to_owned(), "ECONNABORTED"),
            output_budget,
        );
    }
    let timeout_ms = req.timeout_ms.unwrap_or(10_000).min(60_000);
    let follow_redirects = req.follow_redirects;
    let state = match prepare_request_state(req, allowed_hosts, allow_literal_loopback) {
        Ok(state) => state,
        Err(err_resp) => return account_error_response(*err_resp, output_budget),
    };

    let req_deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let deadline = batch_deadline.map_or(req_deadline, |dl| dl.min(req_deadline));
    if deadline.saturating_duration_since(Instant::now()).is_zero() {
        return account_error_response(
            batch_error("timeout exceeded".to_owned(), "ECONNABORTED"),
            output_budget,
        );
    }

    let (mut resp, _) = match run_http_hops(
        state,
        allowed_hosts,
        allow_literal_loopback,
        follow_redirects,
        deadline,
        None,
        None,
        output_budget,
    ) {
        Ok(pair) => pair,
        Err(RequestFailure::Response(err_resp)) => {
            return account_error_response(*err_resp, output_budget);
        }
        Err(RequestFailure::BudgetExceeded) => return Err(BATCH_OUTPUT_LIMIT_ERR.to_owned()),
    };

    let status = resp.status().as_u16();
    let status_text = resp.status().canonical_reason().unwrap_or("").to_owned();
    let (headers, raw_headers) = extract_response_headers(&resp, include_raw_headers);
    let envelope_bytes = if let Some(ob) = output_budget {
        let bytes = estimate_response_envelope_bytes(
            status,
            &status_text,
            &headers,
            &raw_headers,
            None,
            None,
        );
        if !ob.try_reserve(bytes) {
            return Err(BATCH_OUTPUT_LIMIT_ERR.to_owned());
        }
        bytes
    } else {
        0
    };

    let body_base64 = match read_bounded_body_base64(&mut resp, Some(deadline), output_budget) {
        Ok(encoded) => encoded,
        Err(RequestFailure::Response(err_resp)) => {
            return reserve_body_error_diff(*err_resp, envelope_bytes, output_budget);
        }
        Err(RequestFailure::BudgetExceeded) => return Err(BATCH_OUTPUT_LIMIT_ERR.to_owned()),
    };
    Ok(HttpBatchResponse {
        status,
        status_text,
        headers,
        raw_headers,
        body_base64,
        error: None,
        code: None,
    })
}

pub struct PreflightResult {
    pub url: String,
    pub headers: HashMap<String, String>,
}

fn run_safe_get_hops(
    raw_url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
    allow_literal_loopback: bool,
    cancel: Option<&RequestCancelHandle>,
    extra_hop_header: Option<(&str, &str)>,
    strip_host_and_range: bool,
) -> Result<(ureq::http::Response<ureq::Body>, RequestState), String> {
    let url = validate_http_url_with_hosts(raw_url, None, allow_literal_loopback)
        .map_err(|(msg, _)| msg)?;
    let state = RequestState {
        url,
        method: ureq::http::Method::GET,
        body_bytes: None,
        headers: headers
            .iter()
            .filter(|(k, _)| {
                !is_restricted_request_header(k)
                    && (!strip_host_and_range
                        || (!k.eq_ignore_ascii_case("host") && !k.eq_ignore_ascii_case("range")))
            })
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
    };
    let deadline = Instant::now() + timeout;
    run_http_hops(
        state,
        None,
        allow_literal_loopback,
        true,
        deadline,
        cancel,
        extra_hop_header,
        None,
    )
    .map_err(|failure| match failure {
        RequestFailure::Response(err_resp) => err_resp
            .error
            .unwrap_or_else(|| "request failed".to_owned()),
        RequestFailure::BudgetExceeded => BATCH_OUTPUT_LIMIT_ERR.to_owned(),
    })
}

/// # Errors
///
/// Returns an error if the URL fails SSRF/scheme validation, redirects fail validation, or the server returns a disallowed status
pub fn preflight_safe_get(
    raw_url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
    allow_literal_loopback: bool,
) -> Result<PreflightResult, String> {
    let (resp, final_state) = run_safe_get_hops(
        raw_url,
        headers,
        timeout,
        allow_literal_loopback,
        None,
        Some(("Range", "bytes=0-0")),
        true,
    )?;
    let status = resp.status().as_u16();
    drop(resp);
    if !(200..300).contains(&status) && status != 416 && status != 405 {
        return Err(format!("http status: {status}"));
    }
    let out_headers = final_state.headers.into_iter().collect();
    Ok(PreflightResult {
        url: final_state.url.into(),
        headers: out_headers,
    })
}

fn open_safe_get_inner(
    raw_url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
    allow_literal_loopback: bool,
    cancel: Option<&RequestCancelHandle>,
) -> Result<(ureq::http::Response<ureq::Body>, String), String> {
    let (resp, final_state) = run_safe_get_hops(
        raw_url,
        headers,
        timeout,
        allow_literal_loopback,
        cancel,
        None,
        false,
    )?;
    let status = resp.status().as_u16();
    if status >= 400 {
        return Err(format!("http status: {status}"));
    }
    Ok((resp, final_state.url.into()))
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
