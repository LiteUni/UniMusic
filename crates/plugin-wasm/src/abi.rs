use plugin_types::{lookup_method_pair, normalize_media_items};

pub(crate) fn resolve_export_name(plugin: &extism::Plugin, name: &str) -> Option<String> {
    if plugin.function_exists(name) {
        return Some(name.to_owned());
    }
    let (mf_name, wasm_name) = lookup_method_pair(name)?;
    if plugin.function_exists(wasm_name) {
        Some(wasm_name.to_owned())
    } else if plugin.function_exists(mf_name) {
        Some(mf_name.to_owned())
    } else {
        None
    }
}

pub(crate) fn should_adapt_playlist_to_sheet(search_types: Option<&[String]>) -> bool {
    let Some(types) = search_types else {
        return false;
    };
    types.iter().any(|t| t == "sheet") && !types.iter().any(|t| t == "playlist")
}

pub(crate) fn adapt_search_type_to_sheet(payload: &mut serde_json::Value) {
    if let Some(obj) = payload.as_object_mut()
        && obj.get("type").and_then(|v| v.as_str()) == Some("playlist")
    {
        obj.insert(
            "type".to_owned(),
            serde_json::Value::String("sheet".to_owned()),
        );
    }
}

pub(crate) fn normalize_list_field(val: &mut serde_json::Value, key: &str, platform: &str) {
    let Some(map) = val.as_object_mut() else {
        return;
    };
    if let Some(serde_json::Value::Array(arr)) = map.remove(key) {
        map.insert(
            key.to_owned(),
            serde_json::Value::Array(normalize_media_items(arr, platform)),
        );
    }
}

fn paged_item_payload(key: &str, arr: &[serde_json::Value]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert(
        key.to_owned(),
        arr.first().cloned().unwrap_or(serde_json::Value::Null),
    );
    map.insert(
        "page".to_owned(),
        arr.get(1).cloned().unwrap_or_else(|| serde_json::json!(1)),
    );
    serde_json::Value::Object(map)
}

pub(crate) fn normalize_args_payload(name: &str, json: serde_json::Value) -> serde_json::Value {
    let serde_json::Value::Array(arr) = json else {
        return json;
    };
    let canonical = lookup_method_pair(name).map_or(name, |(mf, _)| mf);
    match canonical {
        "search" => serde_json::json!({
            "query": arr.first().cloned().unwrap_or(serde_json::Value::Null),
            "page": arr.get(1).cloned().unwrap_or_else(|| serde_json::json!(1)),
            "type": arr.get(2).cloned().unwrap_or_else(|| serde_json::json!("music")),
        }),
        "getMediaSource" => serde_json::json!({
            "musicItem": arr.first().cloned().unwrap_or(serde_json::Value::Null),
            "quality": arr.get(1).cloned().unwrap_or_else(|| serde_json::json!("standard")),
        }),
        "getLyric" | "getMusicInfo" => serde_json::json!({
            "musicItem": arr.first().cloned().unwrap_or(serde_json::Value::Null),
        }),
        "getAlbumInfo" => paged_item_payload("albumItem", &arr),
        "getArtistWorks" => serde_json::json!({
            "artistItem": arr.first().cloned().unwrap_or(serde_json::Value::Null),
            "page": arr.get(1).cloned().unwrap_or_else(|| serde_json::json!(1)),
            "type": arr.get(2).cloned().unwrap_or_else(|| serde_json::json!("music")),
        }),
        "getPlaylistInfo" => paged_item_payload("playlistItem", &arr),
        "getTopLists" | "getRecommendPlaylistTags" => serde_json::json!({}),
        "getTopListDetail" => paged_item_payload("topListItem", &arr),
        "getRecommendPlaylistsByTag" => paged_item_payload("tag", &arr),
        "getMusicComments" => paged_item_payload("musicItem", &arr),
        "importMusicItem" | "importPlaylist" => serde_json::json!({
            "urlLike": arr.first().cloned().unwrap_or(serde_json::Value::Null),
        }),
        _ => serde_json::Value::Array(arr),
    }
}
