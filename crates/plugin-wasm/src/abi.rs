use std::borrow::Cow;
use std::collections::HashSet;

use plugin_types::{
    QUALITY_LADDER, canonical_quality, lookup_method_pair, normalize_media_items, quality_rank,
    to_legacy_quality,
};

pub(crate) fn resolve_export_name(
    plugin: &extism::Plugin,
    name: &str,
) -> Option<Cow<'static, str>> {
    if let Some((mf_name, wasm_name)) = lookup_method_pair(name) {
        if plugin.function_exists(wasm_name) {
            return Some(Cow::Borrowed(wasm_name));
        }
        if plugin.function_exists(mf_name) {
            return Some(Cow::Borrowed(mf_name));
        }
        return None;
    }
    plugin
        .function_exists(name)
        .then(|| Cow::Owned(name.to_owned()))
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

pub(crate) fn select_candidate_qualities(
    requested: &str,
    normalized_supported: &[String],
    legacy_mode: bool,
    music_item: &serde_json::Value,
) -> Vec<String> {
    let req_trimmed = requested.trim();
    let req = if req_trimmed.is_empty() {
        "320k"
    } else {
        req_trimmed
    };
    if legacy_mode {
        return vec![to_legacy_quality(req).to_owned()];
    }

    let target = canonical_quality(req);
    let target_rank = QUALITY_LADDER
        .iter()
        .position(|&q| q == target)
        .unwrap_or_else(|| quality_rank("320k"));
    if normalized_supported.is_empty() {
        return vec![target.to_owned()];
    }

    let split = normalized_supported.partition_point(|q| quality_rank(q) <= target_rank);
    let base_order: Vec<&str> = if split > 0 {
        normalized_supported[..split]
            .iter()
            .rev()
            .map(String::as_str)
            .collect()
    } else {
        normalized_supported.iter().map(String::as_str).collect()
    };

    let mut out = Vec::with_capacity(3);
    if let Some(qualities) = music_item.get("qualities").and_then(|v| v.as_object())
        && !qualities.is_empty()
    {
        let track_set: HashSet<&str> = qualities.keys().map(|k| canonical_quality(k)).collect();
        for &q in &base_order {
            if track_set.contains(q) {
                out.push(q.to_owned());
                if out.len() == 3 {
                    return out;
                }
            }
        }
        for &q in &base_order {
            if !track_set.contains(q) {
                out.push(q.to_owned());
                if out.len() == 3 {
                    return out;
                }
            }
        }
    } else {
        for q in base_order.into_iter().take(3) {
            out.push(q.to_owned());
        }
    }
    out
}

fn take_or_null(iter: &mut impl Iterator<Item = serde_json::Value>) -> serde_json::Value {
    iter.next().unwrap_or(serde_json::Value::Null)
}

fn take_or_default_page(iter: &mut impl Iterator<Item = serde_json::Value>) -> serde_json::Value {
    iter.next().unwrap_or_else(|| serde_json::Value::from(1))
}

fn take_or_default_str(
    iter: &mut impl Iterator<Item = serde_json::Value>,
    fallback: &str,
) -> serde_json::Value {
    iter.next()
        .unwrap_or_else(|| serde_json::Value::String(fallback.to_owned()))
}

fn map_with_entries<const N: usize>(pairs: [(&str, serde_json::Value); N]) -> serde_json::Value {
    let mut map = serde_json::Map::with_capacity(N);
    for (k, v) in pairs {
        map.insert(k.to_owned(), v);
    }
    serde_json::Value::Object(map)
}

fn paged_item_payload(key: &str, arr: Vec<serde_json::Value>) -> serde_json::Value {
    let mut iter = arr.into_iter();
    map_with_entries([
        (key, take_or_null(&mut iter)),
        ("page", take_or_default_page(&mut iter)),
    ])
}

pub(crate) fn normalize_args_payload(name: &str, json: serde_json::Value) -> serde_json::Value {
    let serde_json::Value::Array(arr) = json else {
        return json;
    };
    let canonical = lookup_method_pair(name).map_or(name, |(mf, _)| mf);
    match canonical {
        "search" => {
            let mut iter = arr.into_iter();
            map_with_entries([
                ("query", take_or_null(&mut iter)),
                ("page", take_or_default_page(&mut iter)),
                ("type", take_or_default_str(&mut iter, "music")),
            ])
        }
        "getMediaSource" => {
            let mut iter = arr.into_iter();
            map_with_entries([
                ("musicItem", take_or_null(&mut iter)),
                ("quality", take_or_default_str(&mut iter, "standard")),
            ])
        }
        "getLyric" | "getMusicInfo" => {
            let mut iter = arr.into_iter();
            map_with_entries([("musicItem", take_or_null(&mut iter))])
        }
        "getAlbumInfo" => paged_item_payload("albumItem", arr),
        "getArtistWorks" => {
            let mut iter = arr.into_iter();
            map_with_entries([
                ("artistItem", take_or_null(&mut iter)),
                ("page", take_or_default_page(&mut iter)),
                ("type", take_or_default_str(&mut iter, "music")),
            ])
        }
        "getPlaylistInfo" => paged_item_payload("playlistItem", arr),
        "getTopLists" | "getRecommendPlaylistTags" => {
            serde_json::Value::Object(serde_json::Map::new())
        }
        "getTopListDetail" => paged_item_payload("topListItem", arr),
        "getRecommendPlaylistsByTag" => paged_item_payload("tag", arr),
        "getMusicComments" => paged_item_payload("musicItem", arr),
        "importMusicItem" | "importPlaylist" => {
            let mut iter = arr.into_iter();
            map_with_entries([("urlLike", take_or_null(&mut iter))])
        }
        _ => serde_json::Value::Array(arr),
    }
}

#[cfg(test)]
mod tests {
    use plugin_types::{candidate_qualities, normalize_supported_qualities};

    use super::select_candidate_qualities;

    #[test]
    fn select_candidate_qualities_matches_plugin_types_behavior() {
        let supported = normalize_supported_qualities(&[
            "master".to_owned(),
            "128k".to_owned(),
            "flac".to_owned(),
            "320k".to_owned(),
        ]);
        let item_with_map = serde_json::json!({ "qualities": { "128k": {}, "320k": {} } });
        let empty_item = serde_json::json!({});

        for (req, legacy, item) in [
            ("master", false, &item_with_map),
            ("hires", false, &empty_item),
            ("low", false, &empty_item),
            ("64k", false, &empty_item),
            ("flac", true, &empty_item),
        ] {
            assert_eq!(
                select_candidate_qualities(req, &supported, legacy, item),
                candidate_qualities(req, &supported, legacy, item),
                "mismatch for req={req}, legacy={legacy}"
            );
        }
        assert_eq!(
            select_candidate_qualities("high", &[], false, &empty_item),
            candidate_qualities("high", &[], false, &empty_item)
        );
    }
}
