use std::collections::HashMap;

use plugin_wasm_pdk::{
    Error, FnResult, Json, LyricResponse, MediaSourceInput, MediaSourceResponse, MusicTrack,
    PluginMeta, SearchInput, SearchResponse, UserVariableDef, WasmPluginInfo, env, extism_pdk,
    http, kv, plugin_fn, url,
};
use serde::{Deserialize, Serialize};

const DEFAULT_API_BASE: &str = "https://archive.org";
const ROWS_PER_PAGE: i64 = 20;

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

#[derive(Deserialize, Serialize)]
struct ArchiveMetadataRaw {
    #[serde(default)]
    files: Vec<ArchiveFile>,
}

#[derive(Deserialize, Serialize)]
struct ArchiveFile {
    name: Option<String>,
    format: Option<String>,
}

fn api_base() -> Result<String, Error> {
    let base = env::var_or("apiBase", DEFAULT_API_BASE)?;
    Ok(base.trim_end_matches('/').to_owned())
}

fn format_creator(val: Option<serde_json::Value>) -> String {
    match val {
        Some(serde_json::Value::String(s)) => s,
        Some(serde_json::Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    }
}

fn find_file_matching(files: &[ArchiveFile], predicate: impl Fn(&str) -> bool) -> Option<&str> {
    files.iter().find_map(|file| {
        let name = file.name.as_deref()?;
        let fmt = file.format.as_deref()?;
        predicate(fmt).then_some(name)
    })
}

fn find_file_for_quality<'a>(files: &'a [ArchiveFile], quality: &str) -> Option<&'a str> {
    match quality {
        "flac" => find_file_matching(files, |fmt| fmt.to_ascii_lowercase().contains("flac")),
        "128k" => find_file_matching(files, |fmt| {
            fmt.contains("128Kbps MP3") || fmt.contains("64Kbps MP3")
        })
        .or_else(|| find_file_matching(files, |fmt| fmt.contains("MP3"))),
        _ => find_file_matching(files, |fmt| fmt.contains("VBR MP3"))
            .or_else(|| find_file_matching(files, |fmt| fmt.contains("MP3"))),
    }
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

    let base = api_base()?;
    let page = input.page.max(1);
    let q = url::encode_component(&format!("title:({}) AND mediatype:audio", input.query));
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
    let Some(id) = input.music_item.get("id").and_then(|v| v.as_str()) else {
        return Ok(Json(None));
    };
    let base = api_base()?;
    let cache_key = format!("meta:{base}:{id}");
    let meta = if let Ok(Some(cached)) = kv::get_json::<ArchiveMetadataRaw>(&cache_key) {
        cached
    } else {
        let req_url = format!("{base}/metadata/{}", url::encode_component(id));
        let fetched: ArchiveMetadataRaw = http::get(req_url).send()?.ensure_success()?.json()?;
        let _ = kv::set_json(&cache_key, &fetched);
        fetched
    };

    let Some(file_name) = find_file_for_quality(&meta.files, &input.quality) else {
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
