use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use plugin_types::MediaSourceResponse;
use serde::{Deserialize, Serialize};

use crate::net::{
    MAX_AUDIO_STREAM_BYTES, copy_audio_stream_to_file, is_non_audio_content_type, open_media_stream,
};
use crate::types::CacheStatsDto;

pub(crate) const DEFAULT_CACHE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const SHORT_TTL_SECS: u64 = 3 * 24 * 60 * 60;
const PROMOTED_TTL_SECS: u64 = 180 * 24 * 60 * 60;
const PROMOTION_PLAY_COUNT: u32 = 20;
const MAX_CONFIGURABLE_CACHE_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const INDEX_FILE: &str = "index.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheEntry {
    platform: String,
    track_id: String,
    requested_quality: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    actual_quality: Option<String>,
    file_name: String,
    ext: String,
    size_bytes: u64,
    play_count: u32,
    last_played_at: u64,
    expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheManifest {
    #[serde(default = "default_max_bytes")]
    max_bytes: u64,
    #[serde(default)]
    entries: Vec<CacheEntry>,
}

const fn default_max_bytes() -> u64 {
    DEFAULT_CACHE_MAX_BYTES
}

impl Default for CacheManifest {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_CACHE_MAX_BYTES,
            entries: Vec::new(),
        }
    }
}

struct CacheState {
    manifest: CacheManifest,
    active_writers: usize,
}

pub(crate) struct CachedFileHit {
    pub(crate) path: PathBuf,
    pub(crate) ext: String,
    pub(crate) actual_quality: Option<String>,
}

pub(crate) struct CacheRequest {
    pub(crate) platform: String,
    pub(crate) track_id: String,
    pub(crate) requested_quality: String,
    pub(crate) media: MediaSourceResponse,
}

struct CommitSpec {
    platform: String,
    track_id: String,
    requested_quality: String,
    actual_quality: Option<String>,
    ext: String,
    part_path: PathBuf,
    size_bytes: u64,
    expected_stream_gen: Option<u64>,
}

struct WriterGuard {
    cache: Arc<AudioCache>,
    part_path: PathBuf,
}

impl Drop for WriterGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.part_path);
        let mut guard = self.cache.state.lock().expect("audio cache lock poisoned");
        guard.active_writers = guard.active_writers.saturating_sub(1);
        let is_idle = guard.active_writers == 0;
        drop(guard);
        if is_idle {
            self.cache.idle_cv.notify_all();
        }
    }
}

pub(crate) struct AudioCache {
    cache_dir: PathBuf,
    files_dir: PathBuf,
    state: Mutex<CacheState>,
    idle_cv: Condvar,
    stream_gen: AtomicU64,
    part_seq: AtomicU64,
    #[cfg(test)]
    test_now: AtomicU64,
}

impl AudioCache {
    pub(crate) fn open(data_dir: &Path) -> Self {
        let cache_dir = data_dir.join("audio-cache");
        let files_dir = cache_dir.join("files");
        let _ = fs::create_dir_all(&files_dir);

        let now = system_now_secs();
        let index_path = cache_dir.join(INDEX_FILE);
        let (mut manifest, mut dirty) = fs::read(&index_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<CacheManifest>(&bytes).ok())
            .map_or_else(|| (CacheManifest::default(), true), |m| (m, false));

        let clamped_max = manifest.max_bytes.min(MAX_CONFIGURABLE_CACHE_BYTES);
        if clamped_max != manifest.max_bytes {
            manifest.max_bytes = clamped_max;
            dirty = true;
        }

        if prune_entries(&files_dir, &mut manifest.entries, now, true) {
            dirty = true;
        }
        if evict_to_fit(&files_dir, &mut manifest.entries, manifest.max_bytes, 0) {
            dirty = true;
        }
        cleanup_orphan_files(&files_dir, &manifest.entries);
        if dirty {
            let _ = save_manifest(&cache_dir, &manifest);
        }

        Self {
            cache_dir,
            files_dir,
            state: Mutex::new(CacheState {
                manifest,
                active_writers: 0,
            }),
            idle_cv: Condvar::new(),
            stream_gen: AtomicU64::new(0),
            part_seq: AtomicU64::new(0),
            #[cfg(test)]
            test_now: AtomicU64::new(0),
        }
    }

    pub(crate) fn next_stream_gen(&self) -> u64 {
        self.stream_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn current_stream_gen(&self) -> u64 {
        self.stream_gen.load(Ordering::SeqCst)
    }

    fn next_part_seq(&self) -> u64 {
        self.part_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    #[cfg(test)]
    pub(crate) fn set_test_now(&self, secs: u64) {
        self.test_now.store(secs, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn wait_idle(&self) {
        let mut guard = self.state.lock().expect("audio cache lock poisoned");
        while guard.active_writers > 0 {
            guard = self
                .idle_cv
                .wait(guard)
                .expect("audio cache condvar wait failed");
        }
        drop(guard);
    }

    #[cfg_attr(
        not(test),
        expect(clippy::unused_self, reason = "test builds read self.test_now")
    )]
    fn now_secs(&self) -> u64 {
        #[cfg(test)]
        {
            let override_now = self.test_now.load(Ordering::SeqCst);
            if override_now > 0 {
                return override_now;
            }
        }
        system_now_secs()
    }

    fn effective_track_cap(&self) -> u64 {
        let guard = self.state.lock().expect("audio cache lock poisoned");
        let cap = guard.manifest.max_bytes.min(MAX_AUDIO_STREAM_BYTES);
        drop(guard);
        cap
    }

    pub(crate) fn lookup_and_touch(
        &self,
        platform: &str,
        track_id: &str,
        quality: &str,
    ) -> Option<MediaSourceResponse> {
        let now = self.now_secs();
        let mut guard = self.state.lock().expect("audio cache lock poisoned");
        let mut dirty = prune_entries(&self.files_dir, &mut guard.manifest.entries, now, false);
        if guard.manifest.max_bytes == 0 {
            if dirty {
                let _ = save_manifest(&self.cache_dir, &guard.manifest);
            }
            drop(guard);
            return None;
        }

        let (found_idx, removed_broken) = locate_valid_entry_index(
            &self.files_dir,
            &mut guard.manifest.entries,
            platform,
            track_id,
            quality,
        );
        dirty |= removed_broken;

        let Some(idx) = found_idx else {
            if dirty {
                let _ = save_manifest(&self.cache_dir, &guard.manifest);
            }
            drop(guard);
            return None;
        };

        let mut entry = guard.manifest.entries.remove(idx);
        let file_path = self.files_dir.join(&entry.file_name);
        entry.play_count = entry.play_count.saturating_add(1);
        entry.last_played_at = now;
        let ttl = ttl_for_play_count(entry.play_count);
        entry.expires_at = entry.expires_at.max(now.saturating_add(ttl));
        let actual_quality = entry.actual_quality.clone();
        guard.manifest.entries.push(entry);
        let _ = save_manifest(&self.cache_dir, &guard.manifest);
        drop(guard);

        Some(MediaSourceResponse {
            url: file_path.to_string_lossy().into_owned(),
            headers: HashMap::new(),
            user_agent: None,
            quality: actual_quality,
        })
    }

    pub(crate) fn peek_file(
        &self,
        platform: &str,
        track_id: &str,
        quality: &str,
    ) -> Option<CachedFileHit> {
        let now = self.now_secs();
        let mut guard = self.state.lock().expect("audio cache lock poisoned");
        let mut dirty = prune_entries(&self.files_dir, &mut guard.manifest.entries, now, false);
        let (found_idx, removed_broken) = locate_valid_entry_index(
            &self.files_dir,
            &mut guard.manifest.entries,
            platform,
            track_id,
            quality,
        );
        dirty |= removed_broken;
        let found = found_idx.map(|idx| {
            let entry = &guard.manifest.entries[idx];
            CachedFileHit {
                path: self.files_dir.join(&entry.file_name),
                ext: entry.ext.clone(),
                actual_quality: entry.actual_quality.clone(),
            }
        });
        if dirty {
            let _ = save_manifest(&self.cache_dir, &guard.manifest);
        }
        drop(guard);
        found
    }

    pub(crate) fn ingest_existing_file(
        &self,
        platform: &str,
        track_id: &str,
        requested_quality: &str,
        actual_quality: Option<String>,
        ext: &str,
        src_path: &Path,
    ) {
        let Ok(meta) = fs::metadata(src_path) else {
            return;
        };
        let size_bytes = meta.len();
        if !meta.is_file() || size_bytes == 0 {
            return;
        }
        let max_bytes = {
            let guard = self.state.lock().expect("audio cache lock poisoned");
            let cap = guard.manifest.max_bytes;
            drop(guard);
            cap
        };
        if max_bytes == 0 || size_bytes > max_bytes || size_bytes > MAX_AUDIO_STREAM_BYTES {
            return;
        }
        if fs::create_dir_all(&self.files_dir).is_err() {
            return;
        }
        let stem = cache_file_stem(platform, track_id, requested_quality);
        let seq = self.next_part_seq();
        let part_path = self.files_dir.join(format!("{stem}.ingest-{seq}.part"));
        if fs::copy(src_path, &part_path).is_err() {
            let _ = fs::remove_file(&part_path);
            return;
        }
        self.commit_part_file(CommitSpec {
            platform: platform.to_owned(),
            track_id: track_id.to_owned(),
            requested_quality: requested_quality.to_owned(),
            actual_quality,
            ext: ext.to_owned(),
            part_path: part_path.clone(),
            size_bytes,
            expected_stream_gen: None,
        });
        let _ = fs::remove_file(part_path);
    }

    pub(crate) fn spawn_cache_stream(cache: &Arc<Self>, stream_gen: u64, req: CacheRequest) {
        let stem = cache_file_stem(&req.platform, &req.track_id, &req.requested_quality);
        let part_path = cache.files_dir.join(format!("{stem}.{stream_gen}.part"));
        {
            let mut guard = cache.state.lock().expect("audio cache lock poisoned");
            if cache.current_stream_gen() != stream_gen || guard.manifest.max_bytes == 0 {
                drop(guard);
                return;
            }
            guard.active_writers = guard.active_writers.saturating_add(1);
            drop(guard);
        }

        let writer_guard = WriterGuard {
            cache: Arc::clone(cache),
            part_path,
        };
        let _ = std::thread::Builder::new()
            .name("unimusic-audio-cache".to_owned())
            .spawn(move || stream_cache_worker(stream_gen, req, &writer_guard));
    }

    fn commit_part_file(&self, spec: CommitSpec) {
        let now = self.now_secs();
        let stem = cache_file_stem(&spec.platform, &spec.track_id, &spec.requested_quality);
        let file_name = format!("{stem}.{}", spec.ext);
        let final_path = self.files_dir.join(&file_name);

        let mut guard = self.state.lock().expect("audio cache lock poisoned");
        if let Some(expected_gen) = spec.expected_stream_gen
            && self.current_stream_gen() != expected_gen
        {
            drop(guard);
            return;
        }
        let mut dirty = prune_entries(&self.files_dir, &mut guard.manifest.entries, now, false);
        let max_bytes = guard.manifest.max_bytes;
        if max_bytes == 0 || spec.size_bytes == 0 || spec.size_bytes > max_bytes {
            if dirty {
                let _ = save_manifest(&self.cache_dir, &guard.manifest);
            }
            drop(guard);
            return;
        }

        if let Some(old_idx) = guard.manifest.entries.iter().position(|e| {
            e.platform == spec.platform
                && e.track_id == spec.track_id
                && e.requested_quality == spec.requested_quality
        }) {
            if spec.expected_stream_gen.is_none()
                && entry_file_valid(&self.files_dir, &guard.manifest.entries[old_idx], now)
            {
                if dirty {
                    let _ = save_manifest(&self.cache_dir, &guard.manifest);
                }
                drop(guard);
                return;
            }
            let old = guard.manifest.entries.remove(old_idx);
            if old.file_name != file_name {
                let _ = fs::remove_file(self.files_dir.join(&old.file_name));
            }
            dirty = true;
        }

        let _evicted = evict_to_fit(
            &self.files_dir,
            &mut guard.manifest.entries,
            max_bytes,
            spec.size_bytes,
        );
        let _ = fs::create_dir_all(&self.files_dir);
        if fs::rename(&spec.part_path, &final_path).is_err() {
            if dirty {
                let _ = save_manifest(&self.cache_dir, &guard.manifest);
            }
            drop(guard);
            return;
        }

        guard.manifest.entries.push(CacheEntry {
            platform: spec.platform,
            track_id: spec.track_id,
            requested_quality: spec.requested_quality,
            actual_quality: spec.actual_quality,
            file_name,
            ext: spec.ext,
            size_bytes: spec.size_bytes,
            play_count: 1,
            last_played_at: now,
            expires_at: now.saturating_add(SHORT_TTL_SECS),
        });
        let _ = save_manifest(&self.cache_dir, &guard.manifest);
        drop(guard);
    }

    pub(crate) fn stats(&self) -> CacheStatsDto {
        let now = self.now_secs();
        let mut guard = self.state.lock().expect("audio cache lock poisoned");
        if prune_entries(&self.files_dir, &mut guard.manifest.entries, now, false) {
            let _ = save_manifest(&self.cache_dir, &guard.manifest);
        }
        let dto = stats_from_manifest(&guard.manifest);
        drop(guard);
        dto
    }

    pub(crate) fn set_max_bytes(&self, max_bytes: i64) -> Result<CacheStatsDto, String> {
        if max_bytes < 0 {
            return Err("缓存上限不能为负数".to_owned());
        }
        let requested = u64::try_from(max_bytes).unwrap_or(0);
        let clamped = requested.min(MAX_CONFIGURABLE_CACHE_BYTES);
        if clamped == 0 {
            let _ = self.next_stream_gen();
        }
        let now = self.now_secs();
        let mut guard = self.state.lock().expect("audio cache lock poisoned");
        let pruned = prune_entries(&self.files_dir, &mut guard.manifest.entries, now, false);
        let cap_changed = guard.manifest.max_bytes != clamped;
        if cap_changed {
            guard.manifest.max_bytes = clamped;
        }
        let evicted = evict_to_fit(&self.files_dir, &mut guard.manifest.entries, clamped, 0);
        if pruned || cap_changed || evicted {
            save_manifest(&self.cache_dir, &guard.manifest)?;
        }
        let dto = stats_from_manifest(&guard.manifest);
        drop(guard);
        Ok(dto)
    }

    pub(crate) fn clear(&self) -> Result<CacheStatsDto, String> {
        let _ = self.next_stream_gen();
        let mut guard = self.state.lock().expect("audio cache lock poisoned");
        let entries = std::mem::take(&mut guard.manifest.entries);
        for entry in entries {
            let _ = fs::remove_file(self.files_dir.join(&entry.file_name));
        }
        save_manifest(&self.cache_dir, &guard.manifest)?;
        let dto = stats_from_manifest(&guard.manifest);
        drop(guard);
        Ok(dto)
    }
}

fn stream_cache_worker(stream_gen: u64, req: CacheRequest, writer_guard: &WriterGuard) {
    let cache = &writer_guard.cache;
    if cache.current_stream_gen() != stream_gen {
        return;
    }
    let Ok(mut stream) = open_media_stream(&req.media) else {
        return;
    };
    if is_non_audio_content_type(stream.content_type.as_deref()) {
        return;
    }
    let current_max = cache.effective_track_cap();
    if current_max == 0 {
        return;
    }
    if let Some(len) = stream.content_length
        && (len == 0 || len > current_max)
    {
        return;
    }
    if fs::create_dir_all(&cache.files_dir).is_err() {
        return;
    }
    let Ok(written) = copy_audio_stream_to_file(
        stream.response.body_mut().as_reader(),
        &writer_guard.part_path,
        current_max,
        || cache.current_stream_gen() != stream_gen,
    ) else {
        return;
    };
    if let Some(expected_len) = stream.content_length
        && written != expected_len
    {
        return;
    }

    cache.commit_part_file(CommitSpec {
        platform: req.platform,
        track_id: req.track_id,
        requested_quality: req.requested_quality,
        actual_quality: req.media.quality,
        ext: stream.ext.to_owned(),
        part_path: writer_guard.part_path.clone(),
        size_bytes: written,
        expected_stream_gen: Some(stream_gen),
    });
}

fn system_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

const fn is_promoted(entry: &CacheEntry) -> bool {
    entry.play_count >= PROMOTION_PLAY_COUNT
}

const fn ttl_for_play_count(play_count: u32) -> u64 {
    if play_count >= PROMOTION_PLAY_COUNT {
        PROMOTED_TTL_SECS
    } else {
        SHORT_TTL_SECS
    }
}

fn fnv1a_parts(seed: u64, parts: &[&str]) -> u64 {
    let mut hash = seed;
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        for &b in part.as_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

fn cache_file_stem(platform: &str, track_id: &str, quality: &str) -> String {
    let hi = fnv1a_parts(0xcbf2_9ce4_8422_2325, &[platform, track_id, quality]);
    let lo = fnv1a_parts(0x9e37_79b9_7f4a_7c15, &[quality, platform, track_id]);
    format!("{hi:016x}{lo:016x}")
}

fn find_entry_index(
    entries: &[CacheEntry],
    platform: &str,
    track_id: &str,
    quality: &str,
) -> Option<usize> {
    entries
        .iter()
        .position(|e| {
            e.platform == platform && e.track_id == track_id && e.requested_quality == quality
        })
        .or_else(|| {
            entries.iter().position(|e| {
                e.platform == platform
                    && e.track_id == track_id
                    && e.actual_quality.as_deref() == Some(quality)
            })
        })
}

fn locate_valid_entry_index(
    files_dir: &Path,
    entries: &mut Vec<CacheEntry>,
    platform: &str,
    track_id: &str,
    quality: &str,
) -> (Option<usize>, bool) {
    let mut dirty = false;
    while let Some(idx) = find_entry_index(entries, platform, track_id, quality) {
        let file_path = files_dir.join(&entries[idx].file_name);
        let expected_size = entries[idx].size_bytes;
        let valid_on_disk = fs::metadata(&file_path)
            .is_ok_and(|meta| meta.is_file() && meta.len() == expected_size);
        if valid_on_disk {
            return (Some(idx), dirty);
        }
        let removed = entries.remove(idx);
        let _ = fs::remove_file(files_dir.join(&removed.file_name));
        dirty = true;
    }
    (None, dirty)
}

fn entry_file_valid(files_dir: &Path, entry: &CacheEntry, now: u64) -> bool {
    if now >= entry.expires_at || entry.size_bytes == 0 {
        return false;
    }
    let path = files_dir.join(&entry.file_name);
    fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() == entry.size_bytes)
}

fn prune_entries(
    files_dir: &Path,
    entries: &mut Vec<CacheEntry>,
    now: u64,
    verify_files: bool,
) -> bool {
    let before = entries.len();
    entries.retain(|entry| {
        let valid = if verify_files {
            entry_file_valid(files_dir, entry, now)
        } else {
            now < entry.expires_at && entry.size_bytes > 0
        };
        if valid {
            true
        } else {
            let _ = fs::remove_file(files_dir.join(&entry.file_name));
            false
        }
    });
    entries.len() != before
}

fn cleanup_orphan_files(files_dir: &Path, entries: &[CacheEntry]) {
    let Ok(read_dir) = fs::read_dir(files_dir) else {
        return;
    };
    let live: HashSet<&str> = entries.iter().map(|e| e.file_name.as_str()).collect();
    for item in read_dir.flatten() {
        let name_os = item.file_name();
        let Some(name) = name_os.to_str() else {
            let _ = fs::remove_file(item.path());
            continue;
        };
        if !live.contains(name) {
            let _ = fs::remove_file(item.path());
        }
    }
}

fn total_used_bytes(entries: &[CacheEntry]) -> u64 {
    entries
        .iter()
        .fold(0_u64, |acc, e| acc.saturating_add(e.size_bytes))
}

fn evict_to_fit(
    files_dir: &Path,
    entries: &mut Vec<CacheEntry>,
    max_bytes: u64,
    incoming_bytes: u64,
) -> bool {
    let mut changed = false;
    let mut used = total_used_bytes(entries);
    while used.saturating_add(incoming_bytes) > max_bytes {
        let Some((victim_idx, _)) = entries
            .iter()
            .enumerate()
            .min_by_key(|(idx, e)| (is_promoted(e), e.last_played_at, *idx))
        else {
            break;
        };
        let removed = entries.remove(victim_idx);
        used = used.saturating_sub(removed.size_bytes);
        let _ = fs::remove_file(files_dir.join(&removed.file_name));
        changed = true;
    }
    changed
}

fn stats_from_manifest(manifest: &CacheManifest) -> CacheStatsDto {
    let used = total_used_bytes(&manifest.entries);
    let promoted = manifest.entries.iter().filter(|e| is_promoted(e)).count();
    CacheStatsDto {
        used_bytes: i64::try_from(used).unwrap_or(i64::MAX),
        max_bytes: i64::try_from(manifest.max_bytes).unwrap_or(i64::MAX),
        entry_count: i64::try_from(manifest.entries.len()).unwrap_or(i64::MAX),
        promoted_count: i64::try_from(promoted).unwrap_or(i64::MAX),
    }
}

fn save_manifest(cache_dir: &Path, manifest: &CacheManifest) -> Result<(), String> {
    fs::create_dir_all(cache_dir).map_err(|e| format!("create cache dir: {e}"))?;
    let json = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?;
    let tmp = cache_dir.join("index.json.tmp");
    let final_path = cache_dir.join(INDEX_FILE);
    fs::write(&tmp, json).map_err(|e| format!("write cache index: {e}"))?;
    fs::rename(&tmp, &final_path).map_err(|e| format!("save cache index: {e}"))
}
