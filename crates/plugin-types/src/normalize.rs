use crate::models::{LyricResponse, MediaSourceResponse, SearchResponse};

fn is_valid_id_value(id: Option<&serde_json::Value>) -> bool {
    match id {
        Some(serde_json::Value::String(s)) => !s.is_empty(),
        Some(serde_json::Value::Number(n)) => {
            n.is_i64() || n.is_u64() || n.as_f64().is_some_and(f64::is_finite)
        }
        _ => false,
    }
}

#[must_use]
pub fn has_valid_item_id(item: &serde_json::Value) -> bool {
    is_valid_id_value(item.as_object().and_then(|map| map.get("id")))
}

fn apply_identity_fields(map: &mut serde_json::Map<String, serde_json::Value>, platform: &str) {
    map.remove("$");
    match map.get_mut("platform") {
        Some(serde_json::Value::String(existing)) => {
            if existing != platform {
                existing.clear();
                existing.push_str(platform);
            }
        }
        Some(slot) => *slot = serde_json::Value::String(platform.to_owned()),
        None => {
            map.insert(
                "platform".to_owned(),
                serde_json::Value::String(platform.to_owned()),
            );
        }
    }
    if let Some(id_val) = map.get_mut("id")
        && let Some(num) = id_val.as_number()
    {
        *id_val = serde_json::Value::String(num.to_string());
    }
}

fn normalize_header_item(item: Option<serde_json::Value>, platform: &str) -> serde_json::Value {
    match item {
        Some(serde_json::Value::Object(mut map)) => {
            apply_identity_fields(&mut map, platform);
            serde_json::Value::Object(map)
        }
        _ => serde_json::Value::Null,
    }
}

pub fn normalize_item_identity(item: &mut serde_json::Value, platform: &str) -> bool {
    let Some(map) = item.as_object_mut() else {
        return false;
    };
    if !is_valid_id_value(map.get("id")) {
        return false;
    }
    apply_identity_fields(map, platform);
    true
}

#[must_use]
pub fn normalize_media_items(
    mut items: Vec<serde_json::Value>,
    platform: &str,
) -> Vec<serde_json::Value> {
    items.retain_mut(|item| normalize_item_identity(item, platform));
    items
}

/// # Errors
///
/// Returns an error if the non-null search payload does not match `SearchResponse`
pub fn normalize_search_response(
    val: serde_json::Value,
    platform: &str,
) -> Result<SearchResponse, String> {
    if val.is_null() {
        return Ok(SearchResponse {
            is_end: true,
            data: Vec::new(),
        });
    }
    let mut resp: SearchResponse =
        serde_json::from_value(val).map_err(|e| format!("decode search response: {e}"))?;
    resp.data = normalize_media_items(resp.data, platform);
    Ok(resp)
}

fn take_array_field(
    map: &mut serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Vec<serde_json::Value> {
    for &key in keys {
        if let Some(serde_json::Value::Array(arr)) = map.remove(key) {
            return arr;
        }
    }
    Vec::new()
}

#[must_use]
pub fn normalize_top_lists_response(val: serde_json::Value, platform: &str) -> serde_json::Value {
    let serde_json::Value::Array(mut groups) = val else {
        return serde_json::Value::Array(Vec::new());
    };
    groups.retain_mut(|g| {
        let serde_json::Value::Object(map) = g else {
            return false;
        };
        let items = normalize_media_items(take_array_field(map, &["data"]), platform);
        map.insert("data".to_owned(), serde_json::Value::Array(items));
        true
    });
    serde_json::Value::Array(groups)
}

fn build_list_envelope(
    is_end: bool,
    header_key: &str,
    header: serde_json::Value,
    items: Vec<serde_json::Value>,
    platform: &str,
) -> serde_json::Value {
    let mut out = serde_json::Map::with_capacity(3);
    out.insert("isEnd".to_owned(), serde_json::Value::Bool(is_end));
    out.insert(header_key.to_owned(), header);
    out.insert(
        "musicList".to_owned(),
        serde_json::Value::Array(normalize_media_items(items, platform)),
    );
    serde_json::Value::Object(out)
}

#[must_use]
pub fn normalize_top_list_detail_response(
    val: serde_json::Value,
    platform: &str,
) -> serde_json::Value {
    let mut map = match val {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    let is_end = map
        .get("isEnd")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let top_list_item = normalize_header_item(map.remove("topListItem"), platform);
    let list_raw = take_array_field(&mut map, &["musicList", "data"]);
    build_list_envelope(is_end, "topListItem", top_list_item, list_raw, platform)
}

#[must_use]
pub fn normalize_playlist_info_response(
    val: serde_json::Value,
    platform: &str,
) -> serde_json::Value {
    let serde_json::Value::Object(mut map) = val else {
        return serde_json::Value::Null;
    };
    let is_end = map
        .get("isEnd")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let header = normalize_header_item(
        map.remove("playlistItem")
            .or_else(|| map.remove("sheetItem")),
        platform,
    );
    let list_raw = take_array_field(&mut map, &["musicList"]);
    build_list_envelope(is_end, "playlistItem", header, list_raw, platform)
}

#[must_use]
pub fn normalize_import_music_item_response(
    mut val: serde_json::Value,
    platform: &str,
) -> serde_json::Value {
    if normalize_item_identity(&mut val, platform) {
        val
    } else {
        serde_json::Value::Null
    }
}

/// # Errors
///
/// Returns an error if the playlist payload is neither null, an array, nor a playlist object
pub fn normalize_import_playlist_response(
    val: serde_json::Value,
    platform: &str,
) -> Result<Vec<serde_json::Value>, String> {
    match val {
        serde_json::Value::Null => Ok(Vec::new()),
        serde_json::Value::Array(arr) => Ok(normalize_media_items(arr, platform)),
        serde_json::Value::Object(mut map) => {
            let list = take_array_field(&mut map, &["musicList", "data"]);
            Ok(normalize_media_items(list, platform))
        }
        _ => Err("decode imported playlist: expected array or playlist object".to_owned()),
    }
}

/// # Errors
///
/// Returns an error if the non-null payload cannot be deserialized into `MediaSourceResponse`
pub fn decode_optional_media_source(
    val: serde_json::Value,
) -> Result<Option<MediaSourceResponse>, String> {
    if val.is_null() {
        return Ok(None);
    }
    serde_json::from_value(val)
        .map(Some)
        .map_err(|e| format!("decode media source: {e}"))
}

/// # Errors
///
/// Returns an error if the non-null payload cannot be deserialized into `LyricResponse`
pub fn decode_optional_lyric(val: serde_json::Value) -> Result<Option<LyricResponse>, String> {
    if val.is_null() {
        return Ok(None);
    }
    serde_json::from_value(val)
        .map(Some)
        .map_err(|e| format!("decode lyric: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_search_and_item_identities() {
        let val = serde_json::json!({
            "data": [
                { "id": 9_007_199_254_740_995_u64, "title": "Big", "$": "internal" },
                { "id": "", "title": "Empty" },
                { "title": "MissingId" }
            ]
        });
        let resp = normalize_search_response(val, "TestPlat").expect("normalize search");
        assert!(resp.is_end);
        assert_eq!(resp.data.len(), 1);
        assert_eq!(resp.data[0]["id"], "9007199254740995");
        assert_eq!(resp.data[0]["platform"], "TestPlat");
        assert!(resp.data[0].get("$").is_none());
    }

    #[test]
    fn normalizes_top_list_detail_and_import_playlist_shapes() {
        let detail = normalize_top_list_detail_response(
            serde_json::json!({
                "topListItem": { "id": 7, "title": "Chart" },
                "data": [
                    { "id": 10, "title": "Track" },
                    { "title": "Bad" }
                ]
            }),
            "ChartPlat",
        );
        assert_eq!(detail["isEnd"], true);
        assert_eq!(detail["topListItem"]["id"], "7");
        assert_eq!(detail["topListItem"]["platform"], "ChartPlat");
        assert_eq!(detail["musicList"].as_array().expect("list").len(), 1);
        assert_eq!(detail["musicList"][0]["id"], "10");

        let obj_playlist = normalize_import_playlist_response(
            serde_json::json!({
                "data": [{ "id": 42, "title": "Song" }]
            }),
            "SheetPlat",
        )
        .expect("import playlist object");
        assert_eq!(obj_playlist.len(), 1);
        assert_eq!(obj_playlist[0]["id"], "42");
        assert_eq!(obj_playlist[0]["platform"], "SheetPlat");

        let top_lists = normalize_top_lists_response(
            serde_json::json!([
                { "title": "Hot", "data": [{ "id": 1, "platform": "OldPlat" }, { "title": "NoId" }] },
                "ignored"
            ]),
            "NewPlat",
        );
        let groups = top_lists.as_array().expect("groups");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["data"][0]["id"], "1");
        assert_eq!(groups[0]["data"][0]["platform"], "NewPlat");
    }
}
