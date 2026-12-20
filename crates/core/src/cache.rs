use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use plugin_http::RequestCancelHandle;
use plugin_types::MediaSourceResponse;
use serde::{Deserialize, Serialize};

use crate::net::{
    MAX_AUDIO_STREAM_BYTES, copy_audio_stream_to_file, is_http_url, is_non_audio_content_type,
    open_media_stream_cancellable,
};
use crate::storage::{atomic_write_bytes, create_unique_temp_file, is_plain_filename};
use crate::types::CacheStatsDto;

pub(crate) const DEFAULT_CACHE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const SHORT_TTL_SECS: u64 = 3 * 24 * 60 * 60;
const PROMOTED_TTL_SECS: u64 = 180 * 24 * 60 * 60;
const PROMOTION_PLAY_COUNT: u32 = 20;
const MAX_CONFIGURABLE_CACHE_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const INDEX_FILE: &str = "index.json";
const TOUCH_FLUSH_COALESCE: Duration = Duration::from_secs(2);
const TOUCH_FLUSH_BATCH: u32 = 16;
const MAX_PENDING_INGESTS: usize = 64;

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
#[serde(default, rename_all = "camelCase")]
struct CacheManifest {
    max_bytes: u64,
    entries: Vec<CacheEntry>,
}

impl Default for CacheManifest {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_CACHE_MAX_BYTES,
            entries: Vec::new(),
        }
    }
}

struct PendingStream {
    stream_gen: u64,
    req: CacheRequest,
    cancel: Arc<RequestCancelHandle>,
}

struct IngestJob {
    clear_gen: u64,
    platform: String,
    track_id: String,
    requested_quality: String,
    actual_quality: Option<String>,
    ext: String,
    src_path: PathBuf,
}

struct CacheState {
    manifest: CacheManifest,
    exact_index: HashMap<u128, usize>,
    track_index: HashMap<u128, Vec<usize>>,
    used_bytes: u64,
    promoted_count: usize,
    next_expiry: u64,
    manifest_rev: u64,
    structural_rev: u64,
    persisted_rev: u64,
    pending_touches: u32,
    pending_stream: Option<PendingStream>,
    active_streams: usize,
    active_stream_cancel: Option<Arc<RequestCancelHandle>>,
    pending_ingests: VecDeque<IngestJob>,
    active_ingests: usize,
    flush_due_at: Option<Instant>,
    stopped: bool,
}

impl CacheState {
    fn from_manifest(manifest: CacheManifest, dirty: bool) -> Self {
        let initial_rev = u64::from(dirty);
        let mut state = Self {
            manifest,
            exact_index: HashMap::new(),
            track_index: HashMap::new(),
            used_bytes: 0,
            promoted_count: 0,
            next_expiry: u64::MAX,
            manifest_rev: initial_rev,
            structural_rev: initial_rev,
            persisted_rev: 0,
            pending_touches: 0,
            pending_stream: None,
            active_streams: 0,
            active_stream_cancel: None,
            pending_ingests: VecDeque::new(),
            active_ingests: 0,
            flush_due_at: None,
            stopped: false,
        };
        state.rebuild_summaries();
        state
    }

    const fn mark_structural(&mut self) {
        self.manifest_rev += 1;
        self.structural_rev = self.manifest_rev;
    }

    const fn mark_touch(&mut self) {
        self.manifest_rev += 1;
        self.pending_touches = self.pending_touches.saturating_add(1);
    }

    const fn has_unpersisted(&self) -> bool {
        self.persisted_rev < self.manifest_rev
    }

    const fn has_unpersisted_structural(&self) -> bool {
        self.persisted_rev < self.structural_rev
    }

    const fn is_idle(&self) -> bool {
        self.active_streams == 0
            && self.pending_stream.is_none()
            && self.active_ingests == 0
            && self.pending_ingests.is_empty()
    }

    fn rebuild_summaries(&mut self) {
        self.exact_index.clear();
        self.exact_index.reserve(self.manifest.entries.len());
        self.track_index.clear();
        self.used_bytes = 0;
        self.promoted_count = 0;
        self.next_expiry = u64::MAX;
        for (idx, entry) in self.manifest.entries.iter().enumerate() {
            let key = cache_key_id(&entry.platform, &entry.track_id, &entry.requested_quality);
            self.exact_index.insert(key, idx);
            let tkey = track_key_id(&entry.platform, &entry.track_id);
            self.track_index.entry(tkey).or_default().push(idx);
            self.used_bytes = self.used_bytes.saturating_add(entry.size_bytes);
            if is_promoted(entry) {
                self.promoted_count += 1;
            }
            if entry.expires_at < self.next_expiry {
                self.next_expiry = entry.expires_at;
            }
        }
    }

    fn stats(&self) -> CacheStatsDto {
        CacheStatsDto {
            used_bytes: i64::try_from(self.used_bytes).unwrap_or(i64::MAX),
            max_bytes: i64::try_from(self.manifest.max_bytes).unwrap_or(i64::MAX),
            entry_count: i64::try_from(self.manifest.entries.len()).unwrap_or(i64::MAX),
            promoted_count: i64::try_from(self.promoted_count).unwrap_or(i64::MAX),
        }
    }

    fn find_exact_entry_index(
        &self,
        platform: &str,
        track_id: &str,
        quality: &str,
    ) -> Option<usize> {
        let key = cache_key_id(platform, track_id, quality);
        let &idx = self.exact_index.get(&key)?;
        if let Some(e) = self.manifest.entries.get(idx)
            && e.platform == platform
            && e.track_id == track_id
            && e.requested_quality == quality
        {
            return Some(idx);
        }
        // Only fall back to the track bucket on a 128-bit hash collision
        let tkey = track_key_id(platform, track_id);
        self.track_index.get(&tkey)?.iter().copied().find(|&i| {
            self.manifest.entries.get(i).is_some_and(|e| {
                e.platform == platform && e.track_id == track_id && e.requested_quality == quality
            })
        })
    }

    fn find_entry_index(&self, platform: &str, track_id: &str, quality: &str) -> Option<usize> {
        if let Some(idx) = self.find_exact_entry_index(platform, track_id, quality) {
            return Some(idx);
        }
        let tkey = track_key_id(platform, track_id);
        self.track_index.get(&tkey)?.iter().copied().find(|&idx| {
            self.manifest.entries.get(idx).is_some_and(|e| {
                e.platform == platform
                    && e.track_id == track_id
                    && e.actual_quality.as_deref() == Some(quality)
            })
        })
    }

    fn prune_expired(&mut self, now: u64, to_delete: &mut Vec<String>) -> bool {
        if now < self.next_expiry {
            return false;
        }
        let before = self.manifest.entries.len();
        self.manifest.entries.retain(|entry| {
            let valid = now < entry.expires_at && entry.size_bytes > 0;
            if !valid {
                to_delete.push(entry.file_name.clone());
            }
            valid
        });
        let changed = self.manifest.entries.len() != before;
        if changed {
            self.mark_structural();
            self.rebuild_summaries();
        }
        changed
    }

    fn plan_evictions(
        &self,
        skip_idx: Option<usize>,
        max_bytes: u64,
        incoming_bytes: u64,
    ) -> Vec<usize> {
        let skipped_bytes = skip_idx.map_or(0, |i| self.manifest.entries[i].size_bytes);
        let base_used = self.used_bytes.saturating_sub(skipped_bytes);
        if base_used.saturating_add(incoming_bytes) <= max_bytes {
            return Vec::new();
        }

        let entries = &self.manifest.entries;
        let mut order: Vec<usize> = (0..entries.len())
            .filter(|&idx| Some(idx) != skip_idx)
            .collect();
        order.sort_unstable_by_key(|&idx| {
            let e = &entries[idx];
            (is_promoted(e), e.last_played_at, idx)
        });

        let mut remaining_used = base_used;
        let mut victims = Vec::new();
        for idx in order {
            if remaining_used.saturating_add(incoming_bytes) <= max_bytes {
                break;
            }
            remaining_used = remaining_used.saturating_sub(entries[idx].size_bytes);
            victims.push(idx);
        }
        victims
    }

    fn remove_masked_entries(
        &mut self,
        drop_mask: &[bool],
        preserve_file_name: Option<&str>,
        to_delete: &mut Vec<String>,
    ) -> bool {
        let before = self.manifest.entries.len();
        let mut idx = 0_usize;
        self.manifest.entries.retain(|entry| {
            let keep = !drop_mask[idx];
            idx += 1;
            if !keep && preserve_file_name != Some(entry.file_name.as_str()) {
                to_delete.push(entry.file_name.clone());
            }
            keep
        });
        let changed = self.manifest.entries.len() != before;
        if changed {
            self.mark_structural();
        }
        changed
    }

    fn evict_to_fit(
        &mut self,
        max_bytes: u64,
        incoming_bytes: u64,
        to_delete: &mut Vec<String>,
    ) -> bool {
        let victims = self.plan_evictions(None, max_bytes, incoming_bytes);
        if victims.is_empty() {
            return false;
        }
        let mut drop_mask = vec![false; self.manifest.entries.len()];
        for idx in victims {
            drop_mask[idx] = true;
        }
        if self.remove_masked_entries(&drop_mask, None, to_delete) {
            self.rebuild_summaries();
            return true;
        }
        false
    }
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
    expected_clear_gen: u64,
}

struct StreamGuard {
    cache: Arc<AudioCache>,
    part_path: PathBuf,
    cancel: Arc<RequestCancelHandle>,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.part_path);
        let mut guard = self.cache.state.lock().expect("audio cache lock poisoned");
        guard.active_streams = guard.active_streams.saturating_sub(1);
        if let Some(ref current) = guard.active_stream_cancel
            && Arc::ptr_eq(current, &self.cancel)
        {
            guard.active_stream_cancel = None;
        }
        let is_idle = guard.is_idle();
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
    persist_lock: Mutex<()>,
    stream_cv: Condvar,
    maint_cv: Condvar,
    idle_cv: Condvar,
    workers: Mutex<Vec<JoinHandle<()>>>,
    stream_gen: AtomicU64,
    clear_gen: AtomicU64,
    part_seq: AtomicU64,
    #[cfg(test)]
    test_now: AtomicU64,
}

impl AudioCache {
    pub(crate) fn open(data_dir: &Path) -> Arc<Self> {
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

        let before_len = manifest.entries.len();
        manifest.entries.retain(|entry| {
            if !is_plain_filename(&entry.file_name) {
                return false;
            }
            if entry_file_valid(&files_dir, entry, now) {
                true
            } else {
                let _ = fs::remove_file(files_dir.join(&entry.file_name));
                false
            }
        });
        if manifest.entries.len() != before_len {
            dirty = true;
        }

        let mut state = CacheState::from_manifest(manifest, dirty);
        let mut to_delete = Vec::new();
        let max_bytes = state.manifest.max_bytes;
        state.evict_to_fit(max_bytes, 0, &mut to_delete);
        delete_cache_files(&files_dir, &to_delete);
        cleanup_orphan_files(&files_dir, &state.manifest.entries);
        if state.has_unpersisted()
            && let Ok(bytes) = serde_json::to_vec(&state.manifest)
            && atomic_write_bytes(&index_path, &bytes).is_ok()
        {
            state.persisted_rev = state.manifest_rev;
        }

        let cache = Arc::new(Self {
            cache_dir,
            files_dir,
            state: Mutex::new(state),
            persist_lock: Mutex::new(()),
            stream_cv: Condvar::new(),
            maint_cv: Condvar::new(),
            idle_cv: Condvar::new(),
            workers: Mutex::new(Vec::new()),
            stream_gen: AtomicU64::new(0),
            clear_gen: AtomicU64::new(0),
            part_seq: AtomicU64::new(0),
            #[cfg(test)]
            test_now: AtomicU64::new(0),
        });

        let weak_stream = Arc::downgrade(&cache);
        let weak_maint = Arc::downgrade(&cache);
        let stream_handle = std::thread::Builder::new()
            .name("unimusic-cache-stream".to_owned())
            .spawn(move || cache_stream_loop(&weak_stream))
            .expect("spawn cache stream worker");
        let maint_handle = std::thread::Builder::new()
            .name("unimusic-cache-maint".to_owned())
            .spawn(move || cache_maint_loop(&weak_maint))
            .expect("spawn cache maintenance worker");
        cache
            .workers
            .lock()
            .expect("audio cache workers lock poisoned")
            .extend([stream_handle, maint_handle]);

        cache
    }

    pub(crate) fn shutdown(&self) {
        let _ = self.next_stream_gen();
        {
            let mut guard = self.state.lock().expect("audio cache lock poisoned");
            guard.stopped = true;
            drop(guard);
        }
        self.stream_cv.notify_all();
        self.maint_cv.notify_all();

        let handles = {
            let mut guard = self
                .workers
                .lock()
                .expect("audio cache workers lock poisoned");
            std::mem::take(&mut *guard)
        };
        for handle in handles {
            let _ = handle.join();
        }
        let _ = self.persist_manifest();
    }

    pub(crate) fn next_stream_gen(&self) -> u64 {
        let next = self.stream_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let prev_cancel = {
            let mut guard = self.state.lock().expect("audio cache lock poisoned");
            guard.pending_stream = None;
            let cancel = guard.active_stream_cancel.take();
            let is_idle = guard.is_idle();
            drop(guard);
            if is_idle {
                self.idle_cv.notify_all();
            }
            cancel
        };
        if let Some(cancel) = prev_cancel {
            cancel.cancel();
        }
        next
    }

    fn current_stream_gen(&self) -> u64 {
        self.stream_gen.load(Ordering::SeqCst)
    }

    fn next_clear_gen(&self) -> u64 {
        self.clear_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn current_clear_gen(&self) -> u64 {
        self.clear_gen.load(Ordering::SeqCst)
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
        while !guard.is_idle() {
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

    pub(crate) fn persist_manifest(&self) -> Result<(), String> {
        let _persist_guard = self
            .persist_lock
            .lock()
            .expect("audio cache persist lock poisoned");
        let (target_rev, bytes) = {
            let guard = self.state.lock().expect("audio cache lock poisoned");
            if !guard.has_unpersisted() {
                return Ok(());
            }
            let rev = guard.manifest_rev;
            let snapshot = guard.manifest.clone();
            drop(guard);
            let bytes = serde_json::to_vec(&snapshot).map_err(|e| e.to_string())?;
            (rev, bytes)
        };
        atomic_write_bytes(&self.cache_dir.join(INDEX_FILE), &bytes)?;
        let mut guard = self.state.lock().expect("audio cache lock poisoned");
        if target_rev > guard.persisted_rev {
            guard.persisted_rev = target_rev;
        }
        if !guard.has_unpersisted() {
            guard.pending_touches = 0;
            guard.flush_due_at = None;
        }
        drop(guard);
        Ok(())
    }

    fn schedule_background_flush(state: &mut CacheState, immediate: bool) -> bool {
        if !state.has_unpersisted() || state.stopped {
            return false;
        }
        let now = Instant::now();
        if immediate {
            state.flush_due_at = Some(now);
            return true;
        }
        if state.flush_due_at.is_none() {
            state.flush_due_at = Some(now + TOUCH_FLUSH_COALESCE);
            return true;
        }
        false
    }

    pub(crate) fn lookup_and_touch(
        &self,
        platform: &str,
        track_id: &str,
        quality: &str,
    ) -> Option<MediaSourceResponse> {
        let now = self.now_secs();
        let mut to_delete = Vec::new();
        let (result, wake_maint) = {
            let mut guard = self.state.lock().expect("audio cache lock poisoned");
            guard.prune_expired(now, &mut to_delete);
            let result = if guard.manifest.max_bytes == 0 {
                None
            } else {
                let idx_opt = locate_valid_entry_index(
                    &self.files_dir,
                    &mut guard,
                    platform,
                    track_id,
                    quality,
                    &mut to_delete,
                );
                idx_opt.map(|idx| {
                    let prev_expires = guard.manifest.entries[idx].expires_at;
                    let entry = &mut guard.manifest.entries[idx];
                    let file_path = self.files_dir.join(&entry.file_name);
                    let was_promoted = is_promoted(entry);
                    entry.play_count = entry.play_count.saturating_add(1);
                    entry.last_played_at = now;
                    let ttl = ttl_for_play_count(entry.play_count);
                    entry.expires_at = entry.expires_at.max(now.saturating_add(ttl));
                    let new_expires = entry.expires_at;
                    let now_promoted = is_promoted(entry);
                    let actual_quality = entry.actual_quality.clone();
                    if !was_promoted && now_promoted {
                        guard.promoted_count += 1;
                    }
                    if prev_expires == guard.next_expiry && new_expires != prev_expires {
                        guard.next_expiry = guard
                            .manifest
                            .entries
                            .iter()
                            .map(|e| e.expires_at)
                            .min()
                            .unwrap_or(u64::MAX);
                    }
                    guard.mark_touch();
                    if !was_promoted && now_promoted {
                        guard.structural_rev = guard.manifest_rev;
                    }
                    MediaSourceResponse {
                        url: file_path.to_string_lossy().into_owned(),
                        headers: HashMap::new(),
                        user_agent: None,
                        quality: actual_quality,
                    }
                })
            };
            let flush_now =
                guard.has_unpersisted_structural() || guard.pending_touches >= TOUCH_FLUSH_BATCH;
            let wake = Self::schedule_background_flush(&mut guard, flush_now);
            drop(guard);
            (result, wake)
        };

        delete_cache_files(&self.files_dir, &to_delete);
        if wake_maint {
            self.maint_cv.notify_one();
        }
        result
    }

    pub(crate) fn peek_file(
        &self,
        platform: &str,
        track_id: &str,
        quality: &str,
    ) -> Option<CachedFileHit> {
        let now = self.now_secs();
        let mut to_delete = Vec::new();
        let (found, wake_maint) = {
            let mut guard = self.state.lock().expect("audio cache lock poisoned");
            guard.prune_expired(now, &mut to_delete);
            let idx_opt = locate_valid_entry_index(
                &self.files_dir,
                &mut guard,
                platform,
                track_id,
                quality,
                &mut to_delete,
            );
            let hit = idx_opt.map(|idx| {
                let entry = &guard.manifest.entries[idx];
                CachedFileHit {
                    path: self.files_dir.join(&entry.file_name),
                    ext: entry.ext.clone(),
                    actual_quality: entry.actual_quality.clone(),
                }
            });
            let wake = guard.has_unpersisted_structural()
                && Self::schedule_background_flush(&mut guard, true);
            drop(guard);
            (hit, wake)
        };
        delete_cache_files(&self.files_dir, &to_delete);
        if wake_maint {
            self.maint_cv.notify_one();
        }
        found
    }

    pub(crate) fn enqueue_ingest(
        &self,
        platform: &str,
        track_id: &str,
        requested_quality: &str,
        actual_quality: Option<String>,
        ext: &str,
        src_path: PathBuf,
    ) {
        let mut guard = self.state.lock().expect("audio cache lock poisoned");
        if guard.stopped
            || guard.manifest.max_bytes == 0
            || guard.pending_ingests.len() >= MAX_PENDING_INGESTS
        {
            return;
        }
        let clear_gen = self.current_clear_gen();
        guard.pending_ingests.push_back(IngestJob {
            clear_gen,
            platform: platform.to_owned(),
            track_id: track_id.to_owned(),
            requested_quality: requested_quality.to_owned(),
            actual_quality,
            ext: ext.to_owned(),
            src_path,
        });
        drop(guard);
        self.maint_cv.notify_one();
    }

    fn run_ingest_job(&self, job: IngestJob) {
        if job.clear_gen != self.current_clear_gen() {
            return;
        }
        let Ok(meta) = fs::symlink_metadata(&job.src_path) else {
            return;
        };
        let size_bytes = meta.len();
        if meta.file_type().is_symlink() || !meta.is_file() || size_bytes == 0 {
            return;
        }
        let max_bytes = {
            let guard = self.state.lock().expect("audio cache lock poisoned");
            guard.manifest.max_bytes
        };
        if max_bytes == 0 || size_bytes > max_bytes || size_bytes > MAX_AUDIO_STREAM_BYTES {
            return;
        }
        if fs::create_dir_all(&self.files_dir).is_err() {
            return;
        }
        let stem = cache_file_stem(&job.platform, &job.track_id, &job.requested_quality);
        let seq = self.next_part_seq();
        let Ok((part_path, mut part_file)) =
            create_unique_temp_file(&self.files_dir, &format!("{stem}.ingest-{seq}"))
        else {
            return;
        };
        let copy_ok = fs::File::open(&job.src_path)
            .and_then(|mut src| {
                io::copy(&mut src, &mut part_file)?;
                io::Write::flush(&mut part_file)
            })
            .is_ok();
        drop(part_file);
        if !copy_ok || job.clear_gen != self.current_clear_gen() {
            let _ = fs::remove_file(&part_path);
            return;
        }
        self.commit_part_file(CommitSpec {
            platform: job.platform,
            track_id: job.track_id,
            requested_quality: job.requested_quality,
            actual_quality: job.actual_quality,
            ext: job.ext,
            part_path: part_path.clone(),
            size_bytes,
            expected_stream_gen: None,
            expected_clear_gen: job.clear_gen,
        });
        let _ = fs::remove_file(part_path);
    }

    pub(crate) fn enqueue_cache_stream(&self, stream_gen: u64, req: CacheRequest) {
        if !is_http_url(req.media.url.trim()) {
            return;
        }
        let cancel = Arc::new(RequestCancelHandle::new());
        let mut guard = self.state.lock().expect("audio cache lock poisoned");
        if guard.stopped || self.current_stream_gen() != stream_gen || guard.manifest.max_bytes == 0
        {
            return;
        }
        guard.pending_stream = Some(PendingStream {
            stream_gen,
            req,
            cancel,
        });
        drop(guard);
        self.stream_cv.notify_one();
    }

    fn commit_part_file(&self, spec: CommitSpec) {
        let now = self.now_secs();
        let stem = cache_file_stem(&spec.platform, &spec.track_id, &spec.requested_quality);
        let file_name = format!("{stem}.{}", spec.ext);
        let final_path = self.files_dir.join(&file_name);
        let mut to_delete = Vec::new();
        let needs_persist = {
            let mut guard = self.state.lock().expect("audio cache lock poisoned");
            self.commit_part_locked(
                &mut guard,
                spec,
                now,
                &file_name,
                &final_path,
                &mut to_delete,
            )
        };

        delete_cache_files(&self.files_dir, &to_delete);
        if needs_persist {
            let _ = self.persist_manifest();
        }
    }

    fn commit_part_locked(
        &self,
        guard: &mut CacheState,
        spec: CommitSpec,
        now: u64,
        file_name: &str,
        final_path: &Path,
        to_delete: &mut Vec<String>,
    ) -> bool {
        if self.current_clear_gen() != spec.expected_clear_gen {
            return false;
        }
        if let Some(expected_gen) = spec.expected_stream_gen
            && self.current_stream_gen() != expected_gen
        {
            return false;
        }
        guard.prune_expired(now, to_delete);
        let max_bytes = guard.manifest.max_bytes;
        if max_bytes == 0 || spec.size_bytes == 0 || spec.size_bytes > max_bytes {
            return guard.has_unpersisted_structural();
        }

        let old_idx =
            guard.find_exact_entry_index(&spec.platform, &spec.track_id, &spec.requested_quality);
        if let Some(idx) = old_idx
            && spec.expected_stream_gen.is_none()
            && entry_file_valid(&self.files_dir, &guard.manifest.entries[idx], now)
        {
            return guard.has_unpersisted_structural();
        }

        // Publish the incoming file before removing any old or evicted metadata entries
        let victims = guard.plan_evictions(old_idx, max_bytes, spec.size_bytes);
        let _ = fs::create_dir_all(&self.files_dir);
        if fs::rename(&spec.part_path, final_path).is_err() {
            return guard.has_unpersisted_structural();
        }

        let displaced = old_idx.is_some() || !victims.is_empty();
        if displaced {
            let mut drop_mask = vec![false; guard.manifest.entries.len()];
            if let Some(idx) = old_idx {
                drop_mask[idx] = true;
            }
            for idx in victims {
                drop_mask[idx] = true;
            }
            guard.remove_masked_entries(&drop_mask, Some(file_name), to_delete);
        }

        let expires_at = now.saturating_add(SHORT_TTL_SECS);
        let key = cache_key_id(&spec.platform, &spec.track_id, &spec.requested_quality);
        let tkey = track_key_id(&spec.platform, &spec.track_id);
        let new_idx = guard.manifest.entries.len();
        guard.manifest.entries.push(CacheEntry {
            platform: spec.platform,
            track_id: spec.track_id,
            requested_quality: spec.requested_quality,
            actual_quality: spec.actual_quality,
            file_name: file_name.to_owned(),
            ext: spec.ext,
            size_bytes: spec.size_bytes,
            play_count: 1,
            last_played_at: now,
            expires_at,
        });
        guard.mark_structural();
        if displaced {
            guard.rebuild_summaries();
        } else {
            guard.exact_index.insert(key, new_idx);
            guard.track_index.entry(tkey).or_default().push(new_idx);
            guard.used_bytes = guard.used_bytes.saturating_add(spec.size_bytes);
            if expires_at < guard.next_expiry {
                guard.next_expiry = expires_at;
            }
        }
        true
    }

    pub(crate) fn stats(&self) -> CacheStatsDto {
        let now = self.now_secs();
        let mut to_delete = Vec::new();
        let (dto, wake_maint) = {
            let mut guard = self.state.lock().expect("audio cache lock poisoned");
            guard.prune_expired(now, &mut to_delete);
            let dto = guard.stats();
            let wake = guard.has_unpersisted_structural()
                && Self::schedule_background_flush(&mut guard, true);
            drop(guard);
            (dto, wake)
        };
        delete_cache_files(&self.files_dir, &to_delete);
        if wake_maint {
            self.maint_cv.notify_one();
        }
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
        let mut to_delete = Vec::new();
        let (dto, needs_persist) = {
            let mut guard = self.state.lock().expect("audio cache lock poisoned");
            guard.prune_expired(now, &mut to_delete);
            if guard.manifest.max_bytes != clamped {
                guard.manifest.max_bytes = clamped;
                guard.mark_structural();
            }
            guard.evict_to_fit(clamped, 0, &mut to_delete);
            let dto = guard.stats();
            let dirty = guard.has_unpersisted();
            drop(guard);
            (dto, dirty)
        };
        delete_cache_files(&self.files_dir, &to_delete);
        if needs_persist {
            self.persist_manifest()?;
        }
        Ok(dto)
    }

    pub(crate) fn clear(&self) -> Result<CacheStatsDto, String> {
        let _ = self.next_stream_gen();
        let (to_delete, dto, is_idle) = {
            let mut guard = self.state.lock().expect("audio cache lock poisoned");
            let _ = self.next_clear_gen();
            guard.pending_ingests.clear();
            let entries = std::mem::take(&mut guard.manifest.entries);
            guard.exact_index.clear();
            guard.track_index.clear();
            guard.used_bytes = 0;
            guard.promoted_count = 0;
            guard.next_expiry = u64::MAX;
            guard.mark_structural();
            let dto = guard.stats();
            let is_idle = guard.is_idle();
            drop(guard);
            (entries, dto, is_idle)
        };
        if is_idle {
            self.idle_cv.notify_all();
        }
        for entry in to_delete {
            if is_plain_filename(&entry.file_name) {
                let _ = fs::remove_file(self.files_dir.join(&entry.file_name));
            }
        }
        self.persist_manifest()?;
        Ok(dto)
    }
}

impl Drop for AudioCache {
    fn drop(&mut self) {
        let _ = self.persist_manifest();
    }
}

fn cache_stream_loop(weak: &Weak<AudioCache>) {
    while let Some(cache) = weak.upgrade() {
        let (pending, part_path) = {
            let mut guard = cache.state.lock().expect("audio cache lock poisoned");
            loop {
                if guard.stopped {
                    return;
                }
                if let Some(pending) = guard.pending_stream.take() {
                    if cache.current_stream_gen() != pending.stream_gen
                        || guard.manifest.max_bytes == 0
                    {
                        if guard.is_idle() {
                            cache.idle_cv.notify_all();
                        }
                        continue;
                    }
                    let stem = cache_file_stem(
                        &pending.req.platform,
                        &pending.req.track_id,
                        &pending.req.requested_quality,
                    );
                    let part_path = cache.files_dir.join(format!(
                        ".{stem}.{}.{}.part",
                        std::process::id(),
                        pending.stream_gen
                    ));
                    guard.active_streams = guard.active_streams.saturating_add(1);
                    guard.active_stream_cancel = Some(Arc::clone(&pending.cancel));
                    break (pending, part_path);
                }
                guard = cache
                    .stream_cv
                    .wait(guard)
                    .expect("audio cache condvar wait failed");
            }
        };

        let guard = StreamGuard {
            cache: Arc::clone(&cache),
            part_path,
            cancel: Arc::clone(&pending.cancel),
        };
        run_stream_job(pending.stream_gen, pending.req, &guard);
    }
}

fn cache_maint_loop(weak: &Weak<AudioCache>) {
    enum MaintAction {
        Ingest(IngestJob),
        Flush,
    }

    while let Some(cache) = weak.upgrade() {
        let action = {
            let mut guard = cache.state.lock().expect("audio cache lock poisoned");
            loop {
                if let Some(job) = guard.pending_ingests.pop_front() {
                    guard.active_ingests = guard.active_ingests.saturating_add(1);
                    break Some(MaintAction::Ingest(job));
                }
                if let Some(due) = guard.flush_due_at {
                    let now = Instant::now();
                    if now >= due || guard.stopped {
                        guard.flush_due_at = None;
                        break Some(MaintAction::Flush);
                    }
                    let wait_for = due.saturating_duration_since(now);
                    let (next, _) = cache
                        .maint_cv
                        .wait_timeout(guard, wait_for)
                        .expect("audio cache condvar wait failed");
                    guard = next;
                    continue;
                }
                if guard.stopped {
                    break None;
                }
                guard = cache
                    .maint_cv
                    .wait(guard)
                    .expect("audio cache condvar wait failed");
            }
        };

        match action {
            Some(MaintAction::Ingest(job)) => {
                cache.run_ingest_job(job);
                let mut guard = cache.state.lock().expect("audio cache lock poisoned");
                guard.active_ingests = guard.active_ingests.saturating_sub(1);
                let is_idle = guard.is_idle();
                drop(guard);
                if is_idle {
                    cache.idle_cv.notify_all();
                }
            }
            Some(MaintAction::Flush) => {
                let _ = cache.persist_manifest();
            }
            None => break,
        }
    }
}

fn run_stream_job(stream_gen: u64, req: CacheRequest, stream_guard: &StreamGuard) {
    let cache = &stream_guard.cache;
    let clear_gen = cache.current_clear_gen();
    if cache.current_stream_gen() != stream_gen {
        return;
    }
    let Ok(mut stream) = open_media_stream_cancellable(&req.media, &stream_guard.cancel) else {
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
    let Ok(mut part_file) = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stream_guard.part_path)
    else {
        return;
    };
    let copy_res = copy_audio_stream_to_file(
        stream.response.body_mut().as_reader(),
        &mut part_file,
        current_max,
        || cache.current_stream_gen() != stream_gen,
    );
    drop(part_file);
    let Ok(written) = copy_res else {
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
        part_path: stream_guard.part_path.clone(),
        size_bytes: written,
        expected_stream_gen: Some(stream_gen),
        expected_clear_gen: clear_gen,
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

fn track_key_id(platform: &str, track_id: &str) -> u128 {
    let hi = fnv1a_parts(0xcbf2_9ce4_8422_2325, &[platform, track_id]);
    let lo = fnv1a_parts(0x9e37_79b9_7f4a_7c15, &[track_id, platform]);
    (u128::from(hi) << 64) | u128::from(lo)
}

fn cache_key_id(platform: &str, track_id: &str, quality: &str) -> u128 {
    let hi = fnv1a_parts(0xcbf2_9ce4_8422_2325, &[platform, track_id, quality]);
    let lo = fnv1a_parts(0x9e37_79b9_7f4a_7c15, &[quality, platform, track_id]);
    (u128::from(hi) << 64) | u128::from(lo)
}

fn cache_file_stem(platform: &str, track_id: &str, quality: &str) -> String {
    format!("{:032x}", cache_key_id(platform, track_id, quality))
}

fn locate_valid_entry_index(
    files_dir: &Path,
    state: &mut CacheState,
    platform: &str,
    track_id: &str,
    quality: &str,
    to_delete: &mut Vec<String>,
) -> Option<usize> {
    while let Some(idx) = state.find_entry_index(platform, track_id, quality) {
        let entry = &state.manifest.entries[idx];
        let valid_on_disk = is_plain_filename(&entry.file_name) && {
            let file_path = files_dir.join(&entry.file_name);
            let expected_size = entry.size_bytes;
            fs::symlink_metadata(&file_path).is_ok_and(|meta| {
                !meta.file_type().is_symlink() && meta.is_file() && meta.len() == expected_size
            })
        };
        if valid_on_disk {
            return Some(idx);
        }
        let removed = state.manifest.entries.remove(idx);
        if is_plain_filename(&removed.file_name) {
            to_delete.push(removed.file_name);
        }
        state.mark_structural();
        state.rebuild_summaries();
    }
    None
}

fn entry_file_valid(files_dir: &Path, entry: &CacheEntry, now: u64) -> bool {
    if now >= entry.expires_at || entry.size_bytes == 0 || !is_plain_filename(&entry.file_name) {
        return false;
    }
    let path = files_dir.join(&entry.file_name);
    fs::symlink_metadata(&path).is_ok_and(|meta| {
        !meta.file_type().is_symlink() && meta.is_file() && meta.len() == entry.size_bytes
    })
}

fn delete_cache_files(files_dir: &Path, names: &[String]) {
    for name in names {
        if is_plain_filename(name) {
            let _ = fs::remove_file(files_dir.join(name));
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    struct CacheTempDir(PathBuf);

    impl Drop for CacheTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn stale_clear_gen_prevents_inflight_ingest_and_commit_from_reappearing() {
        let dir = CacheTempDir(std::env::temp_dir().join(format!(
            "unimusic-cache-gen-{}-{}",
            std::process::id(),
            system_now_secs()
        )));
        fs::create_dir_all(&dir.0).expect("mkdir temp");
        let cache = AudioCache::open(&dir.0);

        let src_path = dir.0.join("song.flac");
        fs::write(&src_path, b"FLAC_STALE_INGEST_BYTES").expect("write src");
        let stale_gen = cache.current_clear_gen();
        cache.clear().expect("clear advances clear_gen");
        assert_ne!(cache.current_clear_gen(), stale_gen);

        // 1. Stale clear_gen in run_ingest_job is ignored
        cache.run_ingest_job(IngestJob {
            clear_gen: stale_gen,
            platform: "Mock".to_owned(),
            track_id: "stale-1".to_owned(),
            requested_quality: "flac".to_owned(),
            actual_quality: None,
            ext: "flac".to_owned(),
            src_path,
        });
        assert_eq!(cache.stats().entry_count, 0);

        // 2. Stale expected_clear_gen inside commit_part_locked refuses rename/publish
        let part_path = cache.files_dir.join("stale.part");
        fs::write(&part_path, b"FLAC_PART").expect("write part");
        cache.commit_part_file(CommitSpec {
            platform: "Mock".to_owned(),
            track_id: "stale-2".to_owned(),
            requested_quality: "flac".to_owned(),
            actual_quality: None,
            ext: "flac".to_owned(),
            part_path: part_path.clone(),
            size_bytes: 9,
            expected_stream_gen: None,
            expected_clear_gen: stale_gen,
        });
        let _ = fs::remove_file(&part_path);
        assert_eq!(cache.stats().entry_count, 0);
        assert!(cache.peek_file("Mock", "stale-2", "flac").is_none());

        cache.shutdown();
    }
}
