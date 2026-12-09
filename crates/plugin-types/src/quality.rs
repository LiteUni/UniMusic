use std::collections::HashSet;

pub const QUALITY_LADDER: &[&str] = &[
    "32k",
    "64k",
    "96k",
    "128k",
    "192k",
    "256k",
    "320k",
    "flac",
    "flac24bit",
    "hires",
    "vinyl",
    "dolby",
    "atmos",
    "atmos_plus",
    "master",
];

pub const DEFAULT_PRO_QUALITIES: &[&str] = &["128k", "320k", "flac", "flac24bit"];

#[must_use]
pub fn canonical_quality(raw: &str) -> &str {
    match raw.trim() {
        "low" => "128k",
        "standard" => "320k",
        "high" => "flac",
        "super" => "flac24bit",
        other => other,
    }
}

#[must_use]
pub fn to_legacy_quality(quality: &str) -> &'static str {
    match quality.trim() {
        "low" | "32k" | "64k" | "96k" | "128k" => "low",
        "standard" | "192k" | "256k" | "320k" => "standard",
        "high" | "flac" => "high",
        _ => "super",
    }
}

#[must_use]
pub fn quality_rank(quality: &str) -> usize {
    QUALITY_LADDER
        .iter()
        .position(|&q| q == quality)
        .unwrap_or(QUALITY_LADDER.len())
}

#[must_use]
pub fn normalize_supported_qualities(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in raw {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        let canon = canonical_quality(trimmed);
        if seen.insert(canon.to_owned()) {
            out.push(canon.to_owned());
        }
    }
    out.sort_by_key(|q| quality_rank(q));
    out
}

#[must_use]
pub fn candidate_qualities(
    requested: &str,
    supported: &[String],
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
    let sorted = normalize_supported_qualities(supported);

    let mut le: Vec<String> = sorted
        .iter()
        .filter(|q| quality_rank(q) <= target_rank)
        .cloned()
        .collect();
    le.reverse();
    let gt: Vec<String> = sorted
        .iter()
        .filter(|q| quality_rank(q) > target_rank)
        .cloned()
        .collect();
    let base_order = if le.is_empty() { gt } else { le };

    let ordered = if let Some(qualities) = music_item.get("qualities").and_then(|v| v.as_object())
        && !qualities.is_empty()
    {
        let track_set: HashSet<&str> = qualities.keys().map(|k| canonical_quality(k)).collect();
        let mut preferred = Vec::new();
        let mut rest = Vec::new();
        for q in base_order {
            if track_set.contains(q.as_str()) {
                preferred.push(q);
            } else {
                rest.push(q);
            }
        }
        preferred.extend(rest);
        preferred
    } else {
        base_order
    };

    if ordered.is_empty() {
        vec![target.to_owned()]
    } else {
        ordered.into_iter().take(3).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_orders_supported_qualities_and_candidates() {
        let raw = vec![
            " master ".to_owned(),
            "high".to_owned(),
            "128k".to_owned(),
            "high".to_owned(),
            String::new(),
            "320k".to_owned(),
        ];
        let normalized = normalize_supported_qualities(&raw);
        assert_eq!(normalized, vec!["128k", "320k", "flac", "master"]);

        let track_restricted = serde_json::json!({
            "id": "1",
            "qualities": { "low": {}, "standard": {} }
        });
        assert_eq!(
            candidate_qualities("master", &normalized, false, &track_restricted),
            vec!["320k", "128k", "master"]
        );

        let no_track_qualities = serde_json::json!({ "id": "2" });
        assert_eq!(
            candidate_qualities("hires", &normalized, false, &no_track_qualities),
            vec!["flac", "320k", "128k"]
        );
        assert_eq!(
            candidate_qualities("hires", &[], true, &no_track_qualities),
            vec!["super"]
        );
    }
}
