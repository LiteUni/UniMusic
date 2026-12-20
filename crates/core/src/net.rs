use std::collections::HashMap;
use std::fs::File;
use std::hint::likely;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use plugin_http::{PreflightResult, RequestCancelHandle};
use plugin_types::MediaSourceResponse;

pub(crate) const MAX_PLUGIN_FETCH_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const MAX_SUBSCRIPTION_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_AUDIO_STREAM_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PREALLOC_BYTES: usize = 256 * 1024;
const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
const USER_AGENT_VALUE: &str = concat!("UniMusic/", env!("CARGO_PKG_VERSION"));

pub(crate) fn is_http_url(input: &str) -> bool {
    input
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || input
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
}

pub(crate) fn normalize_http_url(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b == b'\r' || b == b'\n' {
            continue;
        }
        if likely(b != b' ' && b < 0x80) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX_UPPER[usize::from(b >> 4)] as char);
            out.push(HEX_UPPER[usize::from(b & 0x0F)] as char);
        }
    }
    out
}

pub(crate) fn normalize_optional_http_url(url: Option<&str>) -> Option<String> {
    url.map(str::trim)
        .filter(|u| is_http_url(u))
        .map(normalize_http_url)
}

pub(crate) fn url_base(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

pub(crate) fn push_unique_http(list: &mut Vec<String>, candidate: Option<&str>) {
    let Some(raw) = candidate else {
        return;
    };
    let trimmed = raw.trim();
    if !is_http_url(trimmed) {
        return;
    }
    let normalized = normalize_http_url(trimmed);
    if !list.iter().any(|u| u == &normalized) {
        list.push(normalized);
    }
}

fn with_cache_buster(url: &str) -> String {
    let (without_frag, frag) = match url.split_once('#') {
        Some((head, tail)) => (head, Some(tail)),
        None => (url, None),
    };
    if let Some((_, query)) = without_frag.split_once('?')
        && (query.contains("Signature=") || query.contains("signature="))
    {
        return url.to_owned();
    }
    let sep = if without_frag.contains('?') { '&' } else { '?' };
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    frag.map_or_else(
        || format!("{without_frag}{sep}_={ms}"),
        |tail| format!("{without_frag}{sep}_={ms}#{tail}"),
    )
}

fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn looks_like_html(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let tail = &bytes[i..];
    starts_with_ignore_ascii_case(tail, b"<!doctype html")
        || starts_with_ignore_ascii_case(tail, b"<html")
}

fn read_bounded_response_bytes(
    mut resp: ureq::http::Response<ureq::Body>,
    url: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let declared_len = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    if let Some(len) = declared_len
        && len > max_bytes
    {
        return Err(format!("response {url} exceeds maximum {max_bytes} bytes"));
    }

    let initial_cap = declared_len
        .and_then(|n| usize::try_from(n).ok())
        .map_or(0, |n| n.min(MAX_PREALLOC_BYTES));
    let mut bytes = Vec::with_capacity(initial_cap);
    resp.body_mut()
        .as_reader()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read response {url}: {e}"))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("response {url} exceeds maximum {max_bytes} bytes"));
    }
    Ok(bytes)
}

pub(crate) fn fetch_http_bytes_limited(
    raw_url: &str,
    bust_cache: bool,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let trimmed = raw_url.trim();
    if !is_http_url(trimmed) {
        return Err(format!("invalid HTTP URL: {trimmed}"));
    }
    let url = normalize_http_url(trimmed);
    let fetch_url = if bust_cache {
        with_cache_buster(&url)
    } else {
        url.clone()
    };
    let (resp, _) = plugin_http::open_safe_get(
        &fetch_url,
        &[
            ("User-Agent", USER_AGENT_VALUE),
            ("Cache-Control", "no-cache"),
        ],
        Duration::from_secs(30),
        plugin_http::default_allow_literal_loopback(),
    )
    .map_err(|e| format!("download {url}: {e}"))?;

    let bytes = read_bounded_response_bytes(resp, &url, max_bytes)?;
    if looks_like_html(&bytes) {
        return Err("目标地址返回了 HTML 网页而非插件或订阅源码".to_owned());
    }
    Ok(bytes)
}

pub(crate) fn fetch_public_http_bytes_bounded(
    raw_url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let trimmed = raw_url.trim();
    if !is_http_url(trimmed) || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return Err("invalid HTTP URL".to_owned());
    }
    let url = normalize_http_url(trimmed);
    let (resp, _) = plugin_http::open_safe_get(
        &url,
        &[("User-Agent", USER_AGENT_VALUE)],
        Duration::from_secs(30),
        plugin_http::default_allow_literal_loopback(),
    )?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("http status: {status}"));
    }
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    read_bounded_response_bytes(resp, &url, limit)
}

fn has_crlf_or_nul(s: &str) -> bool {
    s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

pub(crate) fn preflight_media_url(
    raw_url: &str,
    headers_json: &str,
    user_agent: &str,
) -> Result<PreflightResult, String> {
    let trimmed = raw_url.trim();
    if !is_http_url(trimmed) || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return Err("Invalid media URL".to_owned());
    }
    let mut header_map: HashMap<String, String> = if headers_json.trim().is_empty() {
        HashMap::new()
    } else {
        serde_json::from_str(headers_json).map_err(|e| format!("invalid headers JSON: {e}"))?
    };
    for (k, v) in &header_map {
        if k.trim().is_empty() || k.bytes().any(|b| b.is_ascii_control()) || has_crlf_or_nul(v) {
            return Err(format!("invalid HTTP header: {k}"));
        }
    }
    let ua = user_agent.trim();
    if !ua.is_empty() {
        if has_crlf_or_nul(ua) {
            return Err("invalid User-Agent header".to_owned());
        }
        header_map.retain(|k, _| !k.eq_ignore_ascii_case("user-agent"));
        header_map.insert("User-Agent".to_owned(), ua.to_owned());
    }
    let pairs: Vec<(&str, &str)> = header_map
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let norm = normalize_http_url(trimmed);
    plugin_http::preflight_safe_get(
        &norm,
        &pairs,
        Duration::from_secs(15),
        plugin_http::default_allow_literal_loopback(),
    )
}

pub(crate) fn fetch_http_bytes(raw_url: &str, bust_cache: bool) -> Result<Vec<u8>, String> {
    fetch_http_bytes_limited(raw_url, bust_cache, MAX_PLUGIN_FETCH_BYTES)
}

pub(crate) struct MediaHttpStream {
    pub(crate) response: ureq::http::Response<ureq::Body>,
    pub(crate) content_type: Option<String>,
    pub(crate) content_length: Option<u64>,
    pub(crate) ext: &'static str,
}

pub(crate) fn is_cacheable_media_url(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    if !is_http_url(trimmed) {
        return false;
    }
    let bytes = url_base(trimmed).as_bytes();
    !bytes
        .get(bytes.len().saturating_sub(5)..)
        .is_some_and(|tail| tail.eq_ignore_ascii_case(b".m3u8"))
}

pub(crate) fn is_non_audio_content_type(content_type: Option<&str>) -> bool {
    let Some(ct) = content_type else {
        return false;
    };
    let lower = ct.to_ascii_lowercase();
    lower.contains("text/html") || lower.contains("application/json") || lower.contains("mpegurl")
}

pub(crate) fn detect_audio_ext(content_type: Option<&str>, url: &str) -> &'static str {
    if let Some(ct) = content_type {
        let lower = ct.to_ascii_lowercase();
        if lower.contains("flac") {
            return "flac";
        }
        if lower.contains("mp4") || lower.contains("m4a") || lower.contains("aac") {
            return "m4a";
        }
        if lower.contains("ogg") || lower.contains("opus") {
            return "ogg";
        }
        if lower.contains("wav") {
            return "wav";
        }
        if lower.contains("mpeg") || lower.contains("mp3") {
            return "mp3";
        }
    }
    let path = url_base(url);
    if let Some((_, ext)) = path.rsplit_once('.') {
        match ext.to_ascii_lowercase().as_str() {
            "flac" => return "flac",
            "m4a" | "mp4" => return "m4a",
            "aac" => return "aac",
            "ogg" | "opus" => return "ogg",
            "wav" => return "wav",
            "mp3" => return "mp3",
            _ => {}
        }
    }
    "mp3"
}

pub(crate) fn open_media_stream(media: &MediaSourceResponse) -> Result<MediaHttpStream, String> {
    open_media_stream_with(media, None)
}

pub(crate) fn open_media_stream_cancellable(
    media: &MediaSourceResponse,
    cancel: &RequestCancelHandle,
) -> Result<MediaHttpStream, String> {
    open_media_stream_with(media, Some(cancel))
}

fn open_media_stream_with(
    media: &MediaSourceResponse,
    cancel: Option<&RequestCancelHandle>,
) -> Result<MediaHttpStream, String> {
    let trimmed = media.url.trim();
    if !is_http_url(trimmed) {
        return Err("媒体链接必须是 http:// 或 https://".to_owned());
    }
    let dl_url = normalize_http_url(trimmed);
    let mut header_pairs: Vec<(&str, &str)> = Vec::with_capacity(media.headers.len() + 1);
    let mut has_ua = false;
    for (k, v) in &media.headers {
        if k.eq_ignore_ascii_case("user-agent") {
            has_ua = true;
        }
        header_pairs.push((k.as_str(), v.as_str()));
    }
    if let Some(ref ua) = media.user_agent
        && !ua.is_empty()
    {
        header_pairs.retain(|(k, _)| !k.eq_ignore_ascii_case("user-agent"));
        header_pairs.push(("User-Agent", ua.as_str()));
    } else if !has_ua {
        header_pairs.push(("User-Agent", USER_AGENT_VALUE));
    }

    let allow_loopback = plugin_http::default_allow_literal_loopback();
    let timeout = Duration::from_secs(120);
    let res = cancel.map_or_else(
        || plugin_http::open_safe_get(&dl_url, &header_pairs, timeout, allow_loopback),
        |handle| {
            plugin_http::open_safe_get_cancellable(
                &dl_url,
                &header_pairs,
                timeout,
                allow_loopback,
                handle,
            )
        },
    );
    let (resp, final_url) = res.map_err(|e| format!("download track: {e}"))?;
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let content_length = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let ext = detect_audio_ext(content_type.as_deref(), &final_url);
    Ok(MediaHttpStream {
        response: resp,
        content_type,
        content_length,
        ext,
    })
}

pub(crate) fn copy_audio_stream_to_file(
    reader: impl std::io::Read,
    part_file: &mut File,
    max_bytes: u64,
    should_abort: impl Fn() -> bool,
) -> Result<u64, String> {
    let mut limited = reader.take(max_bytes.saturating_add(1));
    let mut buf = vec![0_u8; 32 * 1024].into_boxed_slice();
    let mut checked_header = false;
    let mut written = 0_u64;

    loop {
        if should_abort() {
            return Err("stream aborted".to_owned());
        }
        let n = limited
            .read(&mut buf)
            .map_err(|e| format!("write audio: {e}"))?;
        if n == 0 {
            break;
        }
        if !checked_header {
            checked_header = true;
            if looks_like_html(&buf[..n]) {
                return Err("目标地址返回了网页而非音频文件".to_owned());
            }
        }
        let chunk_len = u64::try_from(n).unwrap_or(u64::MAX);
        let next_written = written.saturating_add(chunk_len);
        if next_written > max_bytes {
            return Err("音频文件超出大小限制".to_owned());
        }
        part_file
            .write_all(&buf[..n])
            .map_err(|e| format!("write audio: {e}"))?;
        written = next_written;
    }

    part_file.flush().map_err(|e| format!("flush audio: {e}"))?;
    if written == 0 {
        return Err("音频文件为空".to_owned());
    }
    Ok(written)
}

pub(crate) fn read_bounded_local_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("stat {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("not a regular file: {}", path.display()));
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "file {} exceeds maximum {max_bytes} bytes",
            path.display()
        ));
    }
    let cap = usize::try_from(meta.len()).unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!(
            "file {} exceeds maximum {max_bytes} bytes",
            path.display()
        ));
    }
    Ok(bytes)
}

pub(crate) fn read_source_bytes(url_or_path: &str) -> Result<Vec<u8>, String> {
    let trimmed = url_or_path.trim();
    if is_http_url(trimmed) {
        return fetch_http_bytes(trimmed, true);
    }

    let path = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    read_bounded_local_file(Path::new(path), MAX_PLUGIN_FETCH_BYTES)
}
