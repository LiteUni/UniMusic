use std::collections::HashMap;

use plugin_wasm_pdk::{
    Error, FnResult, Json, LyricResponse, MediaSourceInput, MediaSourceResponse, MusicTrack,
    PluginMeta, SearchInput, SearchResponse, UserVariableDef, WasmPluginInfo, env, extism_pdk,
    http, kv, plugin_fn, url,
};
use serde::{Deserialize, Serialize};

const DEFAULT_API_BASE: &str = "https://archive.org";
const ROWS_PER_PAGE: i64 = 20;
const MAX_SEARCH_QUERY_CHARS: usize = 512;

#[derive(Deserialize)]
struct ArchiveSearchRaw {
    #[serde(default)]
    response: ArchiveSearchBody,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveSearchBody {
    #[serde(default)]
    num_found: i64,
    #[serde(default)]
    docs: Vec<ArchiveDoc>,
}

#[derive(Deserialize)]
struct ArchiveDoc {
    identifier: String,
    title: Option<String>,
    creator: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct ArchiveMetadataRaw {
    #[serde(default)]
    files: Vec<ArchiveFile>,
}

#[derive(Deserialize)]
struct ArchiveFile {
    name: Option<String>,
    format: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
struct CachedQualityFiles {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    flac: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    low_mp3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vbr_mp3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fallback_mp3: Option<String>,
}

fn api_base() -> Result<String, Error> {
    let raw = env::var_or("apiBase", DEFAULT_API_BASE)?;
    let trimmed = raw.trim();
    let has_http_scheme = trimmed
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || trimmed
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    if !has_http_scheme
        || trimmed.contains(['?', '#', '\\'])
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        || url::extract_host(trimmed).is_none()
    {
        return Err(Error::msg("invalid apiBase URL"));
    }
    Ok(trimmed.trim_end_matches('/').to_owned())
}

fn format_creator(val: Option<serde_json::Value>) -> String {
    match val {
        Some(serde_json::Value::String(s)) => s,
        Some(serde_json::Value::Array(items)) => {
            let mut out = String::new();
            for item in items {
                let Some(text) = item.as_str() else {
                    continue;
                };
                if text.is_empty() {
                    continue;
                }
                if !out.is_empty() {
                    out.push_str(", ");
                }
                out.push_str(text);
            }
            out
        }
        _ => String::new(),
    }
}

fn contains_ascii_ignore_case(haystack: &str, needle: &[u8]) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|win| win.eq_ignore_ascii_case(needle))
}

fn is_safe_item_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains(['/', '\\', '\0'])
        && !id.chars().any(char::is_control)
}

fn is_safe_relative_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains('\\')
        && !name.chars().any(char::is_control)
        && name
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn push_quoted_token(query: &mut String, token: &mut String, has_token: &mut bool) {
    if token.is_empty() {
        return;
    }
    if *has_token {
        query.push(' ');
    }
    query.push('"');
    query.push_str(token);
    query.push('"');
    token.clear();
    *has_token = true;
}

fn build_lucene_title_query(raw: &str) -> Option<String> {
    let mut query = String::with_capacity(raw.len().min(MAX_SEARCH_QUERY_CHARS) + 40);
    query.push_str("title:(");
    let mut has_token = false;
    let mut current = String::new();

    for ch in raw.chars().take(MAX_SEARCH_QUERY_CHARS) {
        if ch.is_control() || ch.is_whitespace() {
            push_quoted_token(&mut query, &mut current, &mut has_token);
            continue;
        }
        if ch == '\\' || ch == '"' {
            current.push('\\');
        }
        current.push(ch);
    }
    push_quoted_token(&mut query, &mut current, &mut has_token);
    if !has_token {
        return None;
    }
    query.push_str(") AND mediatype:audio");
    Some(query)
}

fn resolve_quality_cache(files: Vec<ArchiveFile>) -> CachedQualityFiles {
    let mut cached = CachedQualityFiles::default();
    for file in files {
        let Some(name) = file.name.filter(|n| is_safe_relative_file_name(n)) else {
            continue;
        };
        let Some(fmt) = file.format.as_deref() else {
            continue;
        };
        if cached.flac.is_none() && contains_ascii_ignore_case(fmt, b"flac") {
            cached.flac = Some(name);
            continue;
        }
        let is_mp3 = fmt.contains("MP3");
        if !is_mp3 {
            continue;
        }
        if cached.low_mp3.is_none() && (fmt.contains("128Kbps MP3") || fmt.contains("64Kbps MP3")) {
            cached.low_mp3 = Some(name.clone());
        }
        if cached.vbr_mp3.is_none() && fmt.contains("VBR MP3") {
            cached.vbr_mp3 = Some(name.clone());
        }
        if cached.fallback_mp3.is_none() {
            cached.fallback_mp3 = Some(name);
        }
    }
    cached
}

fn select_file_for_quality<'a>(cached: &'a CachedQualityFiles, quality: &str) -> Option<&'a str> {
    let selected = match quality {
        "flac" => cached.flac.as_deref(),
        "128k" => cached.low_mp3.as_deref().or(cached.fallback_mp3.as_deref()),
        _ => cached.vbr_mp3.as_deref().or(cached.fallback_mp3.as_deref()),
    };
    selected.filter(|name| is_safe_relative_file_name(name))
}

/// # Errors
///
/// Returns an error if reading plugin environment configuration fails
#[plugin_fn]
pub fn info() -> FnResult<Json<WasmPluginInfo>> {
    let base = api_base()?;
    let mut allowed_hosts = vec!["archive.org".to_owned(), "*.archive.org".to_owned()];
    if let Some(host) = url::extract_host(&base)
        && !allowed_hosts.iter().any(|h| h == &host)
    {
        allowed_hosts.push(host);
    }
    Ok(Json(WasmPluginInfo {
        meta: PluginMeta {
            platform: "Archive.org".to_owned(),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            author: Some("UniMusic".to_owned()),
            supported_search_type: Some(vec!["music".to_owned()]),
            supported_qualities: vec!["128k".to_owned(), "320k".to_owned(), "flac".to_owned()],
            user_variables: vec![UserVariableDef {
                key: "apiBase".to_owned(),
                name: Some("API Base".to_owned()),
                hint: None,
            }],
            ..Default::default()
        },
        allowed_hosts,
    }))
}

/// # Errors
///
/// Returns an error if the Archive.org HTTP search or JSON decoding fails
#[plugin_fn]
pub fn search(Json(input): Json<SearchInput>) -> FnResult<Json<SearchResponse>> {
    if !input.search_type.is_empty() && input.search_type != "music" {
        return Ok(Json(SearchResponse {
            is_end: true,
            data: Vec::new(),
        }));
    }

    let Some(lucene_query) = build_lucene_title_query(&input.query) else {
        return Ok(Json(SearchResponse {
            is_end: true,
            data: Vec::new(),
        }));
    };

    let base = api_base()?;
    let page = input.page.max(1);
    let q = url::encode_component(&lucene_query);
    let req_url = format!(
        "{base}/advancedsearch.php?q={q}&fl[]=identifier&fl[]=title&fl[]=creator&rows={ROWS_PER_PAGE}&page={page}&output=json"
    );

    let resp = http::get(req_url).send()?.ensure_success()?;
    let raw: ArchiveSearchRaw = resp.json()?;
    let is_end = page * ROWS_PER_PAGE >= raw.response.num_found;
    let data = raw
        .response
        .docs
        .into_iter()
        .filter(|doc| is_safe_item_id(&doc.identifier))
        .map(|doc| {
            let id = doc.identifier;
            let title = doc.title.unwrap_or_else(|| id.clone());
            let artist = format_creator(doc.creator);
            let artwork = format!("{base}/services/img/{}", url::encode_component(&id));
            MusicTrack::new(id, title)
                .artist(artist)
                .artwork(artwork)
                .into_value()
        })
        .collect();

    Ok(Json(SearchResponse { is_end, data }))
}

/// # Errors
///
/// Returns an error if fetching item metadata from Archive.org fails
#[plugin_fn]
pub fn get_media_source(
    Json(input): Json<MediaSourceInput>,
) -> FnResult<Json<Option<MediaSourceResponse>>> {
    let Some(id) = input
        .music_item
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|id| is_safe_item_id(id))
    else {
        return Ok(Json(None));
    };
    let base = api_base()?;
    let cache_key = format!("meta:{base}:{id}");
    let cached = if let Ok(Some(hit)) = kv::get_json::<CachedQualityFiles>(&cache_key) {
        hit
    } else {
        let req_url = format!("{base}/metadata/{}", url::encode_component(id));
        let fetched: ArchiveMetadataRaw = http::get(req_url).send()?.ensure_success()?.json()?;
        let compact = resolve_quality_cache(fetched.files);
        let _ = kv::set_json(&cache_key, &compact);
        compact
    };

    let Some(file_name) = select_file_for_quality(&cached, &input.quality) else {
        return Ok(Json(None));
    };

    Ok(Json(Some(MediaSourceResponse {
        url: format!(
            "{base}/download/{}/{}",
            url::encode_component(id),
            url::encode_path(file_name)
        ),
        headers: HashMap::new(),
        user_agent: None,
        quality: Some(input.quality),
    })))
}

mod lyric_export {
    #![expect(
        clippy::unnecessary_wraps,
        reason = "Extism #[plugin_fn] macro requires FnResult return"
    )]

    use super::{FnResult, Json, LyricResponse, extism_pdk, plugin_fn};

    /// # Errors
    ///
    /// Required by Extism `#[plugin_fn]` ABI signature
    #[plugin_fn]
    pub fn get_lyric(_: Json<serde_json::Value>) -> FnResult<Json<Option<LyricResponse>>> {
        Ok(Json(None))
    }
}

pub use lyric_export::get_lyric;
