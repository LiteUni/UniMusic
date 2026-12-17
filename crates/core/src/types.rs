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

fn extract_common_item_fields(
    item: &serde_json::Value,
    fallback_platform: &str,
) -> (String, String, String, String, String) {
    let raw = serde_json::to_string(item).expect("serialize item JSON");
    let platform = item
        .get("platform")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_platform)
        .to_owned();
    let id = match item.get("id") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let title = str_field(item, "title");
    let artwork = {
        let primary = str_field(item, "artwork");
        if primary.is_empty() {
            str_field(item, "coverImg")
        } else {
            primary
        }
    };
    (raw, platform, id, title, artwork)
}

pub(crate) fn flatten_top_list_item(
    item: &serde_json::Value,
    fallback_platform: &str,
) -> TopListItemDto {
    let (raw, platform, id, title, artwork) = extract_common_item_fields(item, fallback_platform);
    let description = str_field(item, "description");
    TopListItemDto {
        platform,
        id,
        title,
        description,
        artwork,
        raw,
    }
}

pub(crate) fn flatten_track(item: &serde_json::Value, fallback_platform: &str) -> TrackItem {
    let (raw, platform, id, title, artwork) = extract_common_item_fields(item, fallback_platform);
    let artist = match item.get("artist") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(serde_json::Value::as_str)
            .intersperse(", ")
            .collect(),
        _ => String::new(),
    };
    let album = str_field(item, "album");
    let duration = parse_duration(item.get("duration"));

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

pub(crate) fn track_cache_id(item: &serde_json::Value) -> String {
    let id = match item.get("id") {
        Some(serde_json::Value::String(s)) => s.trim().to_owned(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    if !id.is_empty() {
        return id;
    }
    serde_json::to_string(item).unwrap_or_default()
}

pub(crate) fn str_field(obj: &serde_json::Value, key: &str) -> String {
    obj.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned()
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
                total = total * 60 + n;
            }
            total
        }
        _ => 0,
    }
}
