use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;

use crate::net::{is_http_url, normalize_http_url};
use crate::types::{PersistedPlugin, SubscriptionRecord};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn is_plain_filename(name: &str) -> bool {
    if name.is_empty() || name.contains(['/', '\\', '\0']) {
        return false;
    }
    let mut comps = Path::new(name).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

pub(crate) fn ensure_no_symlink(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("refusing symlink path: {}", path.display()))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("stat {}: {err}", path.display())),
    }
}

pub(crate) fn create_unique_temp_file(dir: &Path, prefix: &str) -> Result<(PathBuf, File), String> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dir.join(format!(".{prefix}.{pid}.{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(file) => return Ok((tmp_path, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("create temp file {}: {err}", tmp_path.display())),
        }
    }
    Err(format!("exhausted temp file attempts in {}", dir.display()))
}

pub(crate) fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    fs::create_dir_all(dir).map_err(|e| format!("create dir {}: {e}", dir.display()))?;
    ensure_no_symlink(path)?;

    let (tmp_path, mut file) = create_unique_temp_file(dir, stem)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.flush()) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("write {}: {err}", path.display()));
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("save {}: {err}", path.display()));
    }
    Ok(())
}

pub(crate) fn read_manifest(plugins_dir: &Path) -> Vec<PersistedPlugin> {
    let Ok(bytes) = fs::read(plugins_dir.join("plugins.json")) else {
        return Vec::new();
    };
    let mut records: Vec<PersistedPlugin> = serde_json::from_slice(&bytes).unwrap_or_default();
    records.retain(|r| is_plain_filename(&r.file));
    records
}

pub(crate) fn save_manifest_records(
    plugins_dir: &Path,
    records: &[PersistedPlugin],
) -> Result<(), String> {
    let json = serde_json::to_vec(records).map_err(|e| e.to_string())?;
    atomic_write_bytes(&plugins_dir.join("plugins.json"), &json)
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
    let json = serde_json::to_vec(subs).map_err(|e| e.to_string())?;
    atomic_write_bytes(&plugins_dir.join("subscriptions.json"), &json)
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
    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() {
        "track".to_owned()
    } else {
        trimmed.chars().take(120).collect()
    }
}
