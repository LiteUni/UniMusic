use std::collections::HashMap;

use base64::Engine as _;
use plugin_types::{HttpBatchRequest, HttpBatchResponse};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{Error, host_abi};

#[derive(Debug, Clone)]
pub struct Request(HttpBatchRequest);

impl Request {
    #[must_use]
    pub fn new(method: impl Into<String>, url: impl Into<String>) -> Self {
        Self(HttpBatchRequest {
            method: method.into(),
            url: url.into(),
            headers: HashMap::new(),
            body: None,
            body_base64: None,
            timeout_ms: None,
            follow_redirects: true,
        })
    }

    #[must_use]
    pub fn header(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.0.headers.insert(key.into(), value.into());
        self
    }

    #[must_use]
    pub fn headers<I, K, V>(mut self, headers: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        for (k, v) in headers {
            self.0.headers.insert(k.into(), v.into());
        }
        self
    }

    #[must_use]
    pub fn text_body(mut self, body: impl Into<String>) -> Self {
        self.0.body_base64 = None;
        self.0.body = Some(body.into());
        self
    }

    /// # Errors
    ///
    /// Returns an error if `value` cannot be serialized to JSON
    pub fn json_body<T: Serialize>(mut self, value: &T) -> Result<Self, Error> {
        let has_ct = self
            .0
            .headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("content-type"));
        if !has_ct {
            self.0
                .headers
                .insert("content-type".to_owned(), "application/json".to_owned());
        }
        self.0.body_base64 = None;
        self.0.body = Some(serde_json::to_string(value)?);
        Ok(self)
    }

    #[must_use]
    pub fn binary_body(mut self, bytes: impl AsRef<[u8]>) -> Self {
        self.0.body = None;
        self.0.body_base64 = Some(base64::engine::general_purpose::STANDARD.encode(bytes.as_ref()));
        self
    }

    #[must_use]
    pub const fn timeout_ms(mut self, ms: u64) -> Self {
        self.0.timeout_ms = Some(ms);
        self
    }

    #[must_use]
    pub const fn follow_redirects(mut self, follow: bool) -> Self {
        self.0.follow_redirects = follow;
        self
    }

    /// # Errors
    ///
    /// Returns an error if the host HTTP request fails
    pub fn send(self) -> Result<HttpResp, Error> {
        send(self)
    }
}

impl From<Request> for HttpBatchRequest {
    fn from(req: Request) -> Self {
        req.0
    }
}

impl From<HttpBatchRequest> for Request {
    fn from(req: HttpBatchRequest) -> Self {
        Self(req)
    }
}

#[must_use]
pub fn request(method: impl Into<String>, url: impl Into<String>) -> Request {
    Request::new(method, url)
}

#[must_use]
pub fn get(url: impl Into<String>) -> Request {
    Request::new("GET", url)
}

#[must_use]
pub fn post(url: impl Into<String>) -> Request {
    Request::new("POST", url)
}

#[derive(Debug, Clone)]
pub struct HttpResp {
    inner: HttpBatchResponse,
    decoded_body: Vec<u8>,
}

impl HttpResp {
    /// # Errors
    ///
    /// Returns an error if `inner.body_base64` contains invalid base64
    pub fn from_batch_response(mut inner: HttpBatchResponse) -> Result<Self, Error> {
        let encoded = std::mem::take(&mut inner.body_base64);
        let decoded_body = if encoded.is_empty() {
            Vec::new()
        } else {
            base64::engine::general_purpose::STANDARD.decode(encoded.trim())?
        };
        drop(encoded);
        Ok(Self {
            inner,
            decoded_body,
        })
    }

    #[must_use]
    pub const fn status(&self) -> u16 {
        self.inner.status
    }

    #[must_use]
    pub fn status_text(&self) -> &str {
        &self.inner.status_text
    }

    #[must_use]
    pub const fn is_success(&self) -> bool {
        self.inner.status >= 200 && self.inner.status < 300
    }

    /// # Errors
    ///
    /// Returns an error if the transport reported an error or HTTP status is `>= 400`
    pub fn ensure_success(self) -> Result<Self, Error> {
        if let Some(ref err) = self.inner.error {
            return Err(Error::msg(err.clone()));
        }
        if self.inner.status >= 400 {
            return Err(Error::msg(format!(
                "HTTP request failed with status {}",
                self.inner.status
            )));
        }
        Ok(self)
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.decoded_body
    }

    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.decoded_body
    }

    /// # Errors
    ///
    /// Returns an error if the response body is not valid UTF-8
    pub fn text(&self) -> Result<String, Error> {
        Ok(String::from_utf8(self.decoded_body.clone())?)
    }

    /// # Errors
    ///
    /// Returns an error if the response body is not valid UTF-8
    pub fn into_text(self) -> Result<String, Error> {
        Ok(String::from_utf8(self.decoded_body)?)
    }

    /// # Errors
    ///
    /// Returns an error if the response body cannot be deserialized as JSON
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, Error> {
        Ok(serde_json::from_slice(&self.decoded_body)?)
    }

    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        let fast = if name.bytes().any(|b| b.is_ascii_uppercase()) {
            self.inner.headers.get(&name.to_ascii_lowercase())
        } else {
            self.inner.headers.get(name)
        };
        fast.map(String::as_str).or_else(|| {
            self.inner
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        })
    }

    #[must_use]
    pub fn header_values(&self, name: &str) -> Vec<&str> {
        self.inner
            .raw_headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.inner.error.as_deref()
    }
}

/// # Errors
///
/// Returns an error if the host batch call fails or the response contains a transport error
pub fn send(req: impl Into<HttpBatchRequest>) -> Result<HttpResp, Error> {
    let mut resps = send_batch([req.into()])?;
    let resp = resps
        .pop()
        .ok_or_else(|| Error::msg("missing response from host http_batch"))?;
    if let Some(err) = resp.error() {
        return Err(Error::msg(err.to_owned()));
    }
    Ok(resp)
}

/// # Errors
///
/// Returns an error if request serialization, host invocation, or response decoding fails
pub fn send_batch<I, R>(reqs: I) -> Result<Vec<HttpResp>, Error>
where
    I: IntoIterator<Item = R>,
    R: Into<HttpBatchRequest>,
{
    let raw_resps = {
        let encoded = {
            let batch: Vec<HttpBatchRequest> = reqs.into_iter().map(Into::into).collect();
            if batch.is_empty() {
                return Ok(Vec::new());
            }
            serde_json::to_vec(&batch)?
        };
        host_abi::call_http_batch(&encoded)?
    };
    let parsed: Vec<HttpBatchResponse> = serde_json::from_slice(&raw_resps)?;
    drop(raw_resps);
    parsed
        .into_iter()
        .map(HttpResp::from_batch_response)
        .collect()
}
