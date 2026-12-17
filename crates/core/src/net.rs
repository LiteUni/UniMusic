use std::fs;
use std::hint::likely;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use plugin_types::MediaSourceResponse;

pub(crate) const MAX_AUDIO_STREAM_BYTES: u64 = 512 * 1024 * 1024;
const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

static CORE_PROXY_AGENT: OnceLock<ureq::Agent> = OnceLock::new();
static CORE_DIRECT_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

pub(crate) fn is_http_url(input: &str) -> bool {
    input.starts_with("http://") || input.starts_with("https://")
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

fn build_core_http_agent(bypass_proxy: bool) -> ureq::Agent {
    let mut builder = ureq::Agent::config_builder().tls_config(plugin_http::default_tls_config());
    if bypass_proxy {
        builder = builder.proxy(None);
    }
    ureq::Agent::new_with_config(builder.build())
}

fn core_http_agent(target_url: &str) -> &'static ureq::Agent {
    if plugin_http::is_loopback_url_str(target_url) {
        CORE_DIRECT_AGENT.get_or_init(|| build_core_http_agent(true))
    } else {
        CORE_PROXY_AGENT.get_or_init(|| build_core_http_agent(false))
    }
}

pub(crate) fn fetch_http_bytes(raw_url: &str, bust_cache: bool) -> Result<Vec<u8>, String> {
    let url = normalize_http_url(raw_url.trim());
    let fetch_url = if bust_cache {
        with_cache_buster(&url)
    } else {
        url.clone()
    };
    let agent = core_http_agent(&fetch_url);
    let mut resp = agent
        .get(&fetch_url)
        .config()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .header(
            "User-Agent",
            concat!("UniMusic/", env!("CARGO_PKG_VERSION")),
        )
        .header("Cache-Control", "no-cache")
        .call()
        .map_err(|e| format!("download {url}: {e}"))?;
    let mut bytes = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(32 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read response {url}: {e}"))?;
    if looks_like_html(&bytes) {
        return Err("目标地址返回了 HTML 网页而非插件或订阅源码".to_owned());
    }
    Ok(bytes)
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
    let dl_url = normalize_http_url(media.url.trim());
    let agent = core_http_agent(&dl_url);
    let mut req = agent
        .get(&dl_url)
        .config()
        .timeout_global(Some(Duration::from_secs(120)))
        .build();
    let mut has_ua = false;
    for (k, v) in &media.headers {
        if k.eq_ignore_ascii_case("user-agent") {
            has_ua = true;
        }
        req = req.header(k, v);
    }
    if let Some(ref ua) = media.user_agent
        && !ua.is_empty()
    {
        req = req.header("User-Agent", ua);
    } else if !has_ua {
        req = req.header(
            "User-Agent",
            concat!("UniMusic/", env!("CARGO_PKG_VERSION")),
        );
    }
    let resp = req.call().map_err(|e| format!("download track: {e}"))?;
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
    let ext = detect_audio_ext(content_type.as_deref(), &dl_url);
    Ok(MediaHttpStream {
        response: resp,
        content_type,
        content_length,
        ext,
    })
}

pub(crate) fn copy_audio_stream_to_file(
    reader: impl std::io::Read,
    part_path: &Path,
    max_bytes: u64,
    should_abort: impl Fn() -> bool,
) -> Result<u64, String> {
    let mut file = fs::File::create(part_path).map_err(|e| format!("create audio file: {e}"))?;
    let mut limited = reader.take(max_bytes);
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
        file.write_all(&buf[..n])
            .map_err(|e| format!("write audio: {e}"))?;
        written = next_written;
    }

    file.flush().map_err(|e| format!("flush audio: {e}"))?;
    if written == 0 {
        return Err("音频文件为空".to_owned());
    }
    Ok(written)
}

pub(crate) fn read_source_bytes(url_or_path: &str) -> Result<Vec<u8>, String> {
    let trimmed = url_or_path.trim();
    if is_http_url(trimmed) {
        return fetch_http_bytes(trimmed, true);
    }

    let path = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    fs::read(path).map_err(|e| format!("read {path}: {e}"))
}
