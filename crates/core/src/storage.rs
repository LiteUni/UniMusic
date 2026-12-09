use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::net::{is_http_url, normalize_http_url};
use crate::types::{Entry, PersistedPlugin, SubscriptionRecord};

pub(crate) fn read_manifest(plugins_dir: &Path) -> Vec<PersistedPlugin> {
    let Ok(bytes) = fs::read(plugins_dir.join("plugins.json")) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

pub(crate) fn save_manifest(plugins_dir: &Path, entries: &[Entry]) -> Result<(), String> {
    fs::create_dir_all(plugins_dir).map_err(|e| format!("create plugins dir: {e}"))?;
    let records: Vec<&PersistedPlugin> = entries.iter().map(|e| &e.record).collect();
    let json = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
    fs::write(plugins_dir.join("plugins.json"), json)
        .map_err(|e| format!("write plugins.json: {e}"))
}

pub(crate) fn read_subscriptions(plugins_dir: &Path) -> Vec<SubscriptionRecord> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StoredSubscription {
        Record(SubscriptionRecord),
        Url(String),
    }

    let Ok(bytes) = fs::read(plugins_dir.join("subscriptions.json")) else {
        return Vec::new();
    };
    let parsed: Vec<StoredSubscription> = serde_json::from_slice(&bytes).unwrap_or_default();
    let mut out: Vec<SubscriptionRecord> = Vec::new();
    for item in parsed {
        let (name, raw_url) = match item {
            StoredSubscription::Record(rec) => (rec.name, rec.url),
            StoredSubscription::Url(url) => (String::new(), url),
        };
        let trimmed = raw_url.trim();
        if !is_http_url(trimmed) {
            continue;
        }
        let url = normalize_http_url(trimmed);
        let clean_name = name.trim().to_owned();
        if let Some(existing) = out.iter_mut().find(|s| s.url == url) {
            if existing.name.is_empty() && !clean_name.is_empty() {
                existing.name = clean_name;
            }
        } else {
            out.push(SubscriptionRecord {
                name: clean_name,
                url,
            });
        }
    }
    out
}

pub(crate) fn save_subscriptions(
    plugins_dir: &Path,
    subs: &[SubscriptionRecord],
) -> Result<(), String> {
    fs::create_dir_all(plugins_dir).map_err(|e| format!("create plugins dir: {e}"))?;
    let json = serde_json::to_string_pretty(subs).map_err(|e| e.to_string())?;
    fs::write(plugins_dir.join("subscriptions.json"), json)
        .map_err(|e| format!("write subscriptions.json: {e}"))
}

pub(crate) fn sanitize_filename(name: &str) -> String {
    if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return name.to_owned();
    }
    let prefix: String = name
        .chars()
        .take(32)
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stem = if prefix.is_empty() { "plugin" } else { &prefix };
    let mut hash: u32 = 0x811c_9dc5;
    for &b in name.as_bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{stem}-{hash:08x}")
}

pub(crate) fn sanitize_track_stem(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => ' ',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "track".to_owned()
    } else {
        trimmed.chars().take(120).collect()
    }
}
