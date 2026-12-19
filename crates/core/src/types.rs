use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use plugin_types::UserVariableDef;
use serde::{Deserialize, Serialize};

use crate::runtime::LoadedPlugin;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PluginKind {
    Js,
    Wasm,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersistedPlugin {
    pub(crate) platform: String,
    pub(crate) kind: PluginKind,
    pub(crate) file: String,
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) variables: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) granted_hosts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) src_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) declared_src_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) subscription_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) author: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) user_variables: Vec<UserVariableDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) supported_qualities: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) supported_methods: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) preferred_quality: Option<String>,
}

pub(crate) struct Entry {
    pub(crate) record: PersistedPlugin,
    pub(crate) loaded: Option<Arc<LoadedPlugin>>,
    pub(crate) error: Option<String>,
    pub(crate) bytes_digest: Option<u128>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginListItem {
    pub(crate) platform: String,
    pub(crate) version: Option<String>,
    pub(crate) author: Option<String>,
    pub(crate) kind: PluginKind,
    pub(crate) enabled: bool,
    pub(crate) user_variables: Vec<UserVariableDef>,
    pub(crate) variables: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) supported_qualities: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) supported_methods: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) preferred_quality: Option<String>,
    pub(crate) updatable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopListItemDto {
    pub(crate) platform: String,
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) artwork: String,
    pub(crate) raw: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopListGroupDto {
    pub(crate) title: String,
    pub(crate) data: Vec<TopListItemDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CacheStatsDto {
    pub(crate) used_bytes: i64,
    pub(crate) max_bytes: i64,
    pub(crate) entry_count: i64,
    pub(crate) promoted_count: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DownloadOutcome {
    pub(crate) path: String,
    pub(crate) quality: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TrackItem {
    pub(crate) platform: String,
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) album: String,
    pub(crate) artwork: String,
    pub(crate) duration: i64,
    pub(crate) raw: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FlattenedSearchResult {
    pub(crate) platform: String,
    pub(crate) is_end: bool,
    pub(crate) data: Vec<TrackItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubscriptionRecord {
    #[serde(default)]
    pub(crate) name: String,
    pub(crate) url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubscriptionSyncOutcome {
    pub(crate) subscriptions: Vec<SubscriptionRecord>,
    pub(crate) plugins: Vec<PluginListItem>,
}

pub(crate) fn take_string(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> String {
    match obj.remove(key) {
        Some(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}

fn join_artist_array(arr: &[serde_json::Value]) -> String {
    let mut count = 0usize;
    let mut total_bytes = 0usize;
    for val in arr {
        if let Some(s) = val.as_str() {
            if count > 0 {
                total_bytes += 2;
            }
            total_bytes += s.len();
            count += 1;
        }
    }
    let mut out = String::with_capacity(total_bytes);
    let mut first = true;
    for val in arr {
        if let Some(s) = val.as_str() {
            if !first {
                out.push_str(", ");
            }
            first = false;
            out.push_str(s);
        }
    }
    out
}

pub(crate) fn track_filename_stem_raw(item: &serde_json::Value) -> String {
    let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let artist = match item.get("artist") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(arr)) => join_artist_array(arr),
        _ => String::new(),
    };
    if artist.is_empty() {
        title.to_owned()
    } else {
        format!("{artist} - {title}")
    }
}

fn extract_common_item_fields_owned(
    item: &mut serde_json::Value,
    fallback_platform: &str,
) -> (String, String, String, String, String) {
    let raw = serde_json::to_string(item).unwrap_or_default();
    let Some(obj) = item.as_object_mut() else {
        return (
            raw,
            fallback_platform.to_owned(),
            String::new(),
            String::new(),
            String::new(),
        );
    };
    let platform = match obj.remove("platform") {
        Some(serde_json::Value::String(s)) if !s.is_empty() => s,
        _ => fallback_platform.to_owned(),
    };
    let id = match obj.remove("id") {
        Some(serde_json::Value::String(s)) => s,
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let title = take_string(obj, "title");
    let artwork = {
        let primary = take_string(obj, "artwork");
        if primary.is_empty() {
            take_string(obj, "coverImg")
        } else {
            primary
        }
    };
    (raw, platform, id, title, artwork)
}

pub(crate) fn flatten_top_list_item_owned(
    mut item: serde_json::Value,
    fallback_platform: &str,
) -> TopListItemDto {
    let (raw, platform, id, title, artwork) =
        extract_common_item_fields_owned(&mut item, fallback_platform);
    let description = item
        .as_object_mut()
        .map_or_else(String::new, |obj| take_string(obj, "description"));
    TopListItemDto {
        platform,
        id,
        title,
        description,
        artwork,
        raw,
    }
}

pub(crate) fn flatten_track_owned(
    mut item: serde_json::Value,
    fallback_platform: &str,
) -> TrackItem {
    let (raw, platform, id, title, artwork) =
        extract_common_item_fields_owned(&mut item, fallback_platform);
    let Some(obj) = item.as_object_mut() else {
        return TrackItem {
            platform,
            id,
            title,
            artist: String::new(),
            album: String::new(),
            artwork,
            duration: 0,
            raw,
        };
    };
    let artist = match obj.remove("artist") {
        Some(serde_json::Value::String(s)) => s,
        Some(serde_json::Value::Array(arr)) => join_artist_array(&arr),
        _ => String::new(),
    };
    let album = take_string(obj, "album");
    let duration = parse_duration(obj.get("duration"));

    TrackItem {
        platform,
        id,
        title,
        artist,
        album,
        artwork,
        duration,
        raw,
    }
}

pub(crate) fn track_cache_id_cow(item: &serde_json::Value) -> Cow<'_, str> {
    match item.get("id") {
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Cow::Borrowed(trimmed);
            }
        }
        Some(serde_json::Value::Number(n)) => return Cow::Owned(n.to_string()),
        _ => {}
    }
    Cow::Owned(serde_json::to_string(item).unwrap_or_default())
}

const fn round_seconds_to_i64(secs: f64) -> i64 {
    if !secs.is_finite() {
        return 0;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped to safe finite integer seconds within i64 range"
    )]
    let rounded = secs.round().clamp(-1e15, 1e15) as i64;
    rounded
}

fn parse_duration(val: Option<&serde_json::Value>) -> i64 {
    match val {
        Some(serde_json::Value::Number(n)) => n
            .as_i64()
            .unwrap_or_else(|| n.as_f64().map_or(0, round_seconds_to_i64)),
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if let Ok(secs) = trimmed.parse::<f64>() {
                return round_seconds_to_i64(secs);
            }
            let mut total = 0_i64;
            for part in trimmed.split(':') {
                let Ok(n) = part.trim().parse::<i64>() else {
                    return 0;
                };
                let Some(next) = total.checked_mul(60).and_then(|t| t.checked_add(n)) else {
                    return 0;
                };
                total = next;
            }
            total
        }
        _ => 0,
    }
}
