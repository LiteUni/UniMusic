use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use plugin_types::{HttpBatchRequest, HttpBatchResponse};
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, parse_pem};
use url::Url;

use crate::policy::{is_loopback_url, origin_key, validate_http_url};

const MAX_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_REDIRECT_HOPS: usize = 10;

static TLS_CONFIG: OnceLock<TlsConfig> = OnceLock::new();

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
) -> Result<ureq::http::Response<ureq::Body>, Box<HttpBatchResponse>> {
    let req = builder
        .body(body)
        .map_err(|err| Box::new(batch_error(err.to_string(), "ERR_BAD_REQUEST")))?;
    agent.run(req).map_err(|err| match err {
        ureq::Error::Timeout(_) => {
            Box::new(batch_error("timeout exceeded".to_owned(), "ECONNABORTED"))
        }
        other => Box::new(batch_error(other.to_string(), "ERR_NETWORK")),
    })
}

fn send_single_hop(
    agent: &ureq::Agent,
    state: &RequestState,
) -> Result<ureq::http::Response<ureq::Body>, Box<HttpBatchResponse>> {
    let mut builder = ureq::http::Request::builder()
        .method(state.method.clone())
        .uri(state.url.as_str());
    for (name, value) in &state.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    match state.body_bytes.as_deref() {
        Some(bytes) => send_request_body(agent, builder, bytes),
        None if matches!(state.method.as_str(), "POST" | "PUT" | "PATCH") => {
            send_request_body(agent, builder, b"".as_slice())
        }
        None => send_request_body(agent, builder, ()),
    }
}

fn extract_response_headers(
    resp: &ureq::http::Response<ureq::Body>,
) -> (HashMap<String, String>, Vec<(String, String)>) {
    let mut headers = HashMap::new();
    let mut raw_headers = Vec::new();
    for (name, value) in resp.headers() {
        if let Ok(text) = value.to_str() {
            let lower = name.as_str().to_ascii_lowercase();
            raw_headers.push((lower.clone(), text.to_owned()));
            headers
                .entry(lower)
                .and_modify(|existing: &mut String| {
                    existing.push_str(", ");
                    existing.push_str(text);
                })
                .or_insert_with(|| text.to_owned());
        }
    }
    (headers, raw_headers)
}

fn apply_redirect_hop(
    state: &mut RequestState,
    status: u16,
    location: &str,
    allowed_hosts: Option<&[String]>,
    hops: &mut usize,
) -> Result<(), Box<HttpBatchResponse>> {
    if *hops >= MAX_REDIRECT_HOPS {
        return Err(Box::new(batch_error(
            "too many redirects".to_owned(),
            "ERR_TOO_MANY_REDIRECTS",
        )));
    }
    let next_url = state.url.join(location.trim()).map_err(|err| {
        Box::new(batch_error(
            format!("Invalid redirect URL: {err}"),
            "ERR_BAD_REQUEST",
        ))
    })?;
    if let Err((msg, code)) = validate_http_url(next_url.as_str(), allowed_hosts) {
        return Err(Box::new(batch_error(msg, code)));
    }
    if origin_key(&next_url) != origin_key(&state.url) {
        state.headers.retain(|(k, _)| {
            !k.eq_ignore_ascii_case("authorization") && !k.eq_ignore_ascii_case("cookie")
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

fn read_bounded_body(
    resp: &mut ureq::http::Response<ureq::Body>,
) -> Result<Vec<u8>, Box<HttpBatchResponse>> {
    let mut bytes = Vec::new();
    if let Err(err) = resp
        .body_mut()
        .as_reader()
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut bytes)
    {
        return Err(Box::new(batch_error(err.to_string(), "ERR_NETWORK")));
    }
    if bytes.len() as u64 > MAX_RESPONSE_BYTES {
        return Err(Box::new(batch_error(
            format!("HTTP response exceeds maximum {MAX_RESPONSE_BYTES} bytes"),
            "ERR_BAD_RESPONSE",
        )));
    }
    Ok(bytes)
}

#[must_use]
pub fn execute_batch_request(
    req: HttpBatchRequest,
    allowed_hosts: Option<&[String]>,
) -> HttpBatchResponse {
    let url = match validate_http_url(&req.url, allowed_hosts) {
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
    let mut state = RequestState {
        url,
        method,
        body_bytes,
        headers: req.headers.into_iter().collect(),
    };

    let timeout_ms = req.timeout_ms.unwrap_or(10_000).clamp(100, 60_000);
    let total_budget = Duration::from_millis(timeout_ms);
    let deadline = Instant::now() + total_budget;
    let mut direct_agent: Option<ureq::Agent> = None;
    let mut proxy_agent: Option<ureq::Agent> = None;
    let mut hops = 0;

    loop {
        if Instant::now() >= deadline {
            return batch_error("timeout exceeded".to_owned(), "ECONNABORTED");
        }
        let agent = if is_loopback_url(&state.url) {
            direct_agent.get_or_insert_with(|| build_http_agent(total_budget, true))
        } else {
            proxy_agent.get_or_insert_with(|| build_http_agent(total_budget, false))
        };
        let mut resp = match send_single_hop(agent, &state) {
            Ok(resp) => resp,
            Err(err_resp) => return *err_resp,
        };
        let status = resp.status().as_u16();
        let status_text = resp.status().canonical_reason().unwrap_or("").to_owned();
        let (headers, raw_headers) = extract_response_headers(&resp);

        if req.follow_redirects
            && matches!(status, 301..=303 | 307 | 308)
            && let Some(location) = headers.get("location").map(String::as_str)
        {
            if let Err(err_resp) =
                apply_redirect_hop(&mut state, status, location, allowed_hosts, &mut hops)
            {
                return *err_resp;
            }
            drop(resp);
            continue;
        }

        let bytes = match read_bounded_body(&mut resp) {
            Ok(bytes) => bytes,
            Err(err_resp) => return *err_resp,
        };
        return HttpBatchResponse {
            status,
            status_text,
            headers,
            raw_headers,
            body_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            error: None,
            code: None,
        };
    }
}

fn build_http_agent(timeout: Duration, bypass_proxy: bool) -> ureq::Agent {
    let mut builder = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(0)
        .tls_config(default_tls_config());
    if bypass_proxy {
        // Loopback targets (local API servers and test servers) must bypass HTTP_PROXY env vars
        builder = builder.proxy(None);
    }
    ureq::Agent::new_with_config(builder.build())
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
