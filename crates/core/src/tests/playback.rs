use std::collections::HashMap;
use std::fs;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use plugin_types::UserVariableDef;

use crate::cache::DEFAULT_CACHE_MAX_BYTES;
use crate::registry::Core;
use crate::storage::read_manifest;
use crate::types::{CacheStatsDto, PersistedPlugin, PluginKind};

use super::TempDir;
use super::mock_server::MockSubServer;

#[test]
fn top_lists_import_playlist_and_download_track_work() {
    let srv = MockSubServer::start();
    let dir = TempDir::new("charts-import-dl");
    let core = Core::open(&dir.0);

    let src = dir.0.join("full.js");
    let plugin_js = format!(
        r"module.exports = {{
            platform: 'FullMock',
            supportedQualities: ['128k', '320k', 'flac'],
            async getTopLists() {{
                return [{{ title: 'Hot', data: [{{ id: 'top1', title: 'Daily Top', description: 'Desc', coverImg: 'http://img/top.png' }}] }}];
            }},
            async getTopListDetail(item, page) {{
                return {{ isEnd: page >= 2, musicList: [{{ id: 's' + page, title: item.title + '-' + page, artist: 'Singer' }}] }};
            }},
            async importPlaylist(urlLike) {{
                if (urlLike.indexOf('sheet-42') >= 0) {{
                    return [{{ id: 'p1', title: 'Imported Song', artist: 'Band' }}];
                }}
                return [];
            }},
            async getMediaSource(item, quality) {{
                return {{ url: '{}/audio/1?q=' + quality, quality }};
            }},
            async getLyric() {{
                return {{ rawLrc: '[00:01.00]Downloaded Lyric' }};
            }},
        }};",
        srv.base_url
    );
    fs::write(&src, plugin_js).expect("write full.js");

    let items = core
        .install(src.to_str().expect("utf8 path"))
        .expect("install full");
    assert!(
        items[0]
            .supported_methods
            .contains(&"getTopLists".to_owned())
    );
    assert!(
        items[0]
            .supported_methods
            .contains(&"importPlaylist".to_owned())
    );

    let lists = core.top_lists("FullMock").expect("top lists");
    assert_eq!(lists.len(), 1);
    assert_eq!(lists[0].title, "Hot");
    assert_eq!(lists[0].data[0].artwork, "http://img/top.png");

    let detail = core
        .top_list_detail("FullMock", &lists[0].data[0].raw, 1)
        .expect("top list detail");
    assert!(!detail.is_end);
    assert_eq!(detail.data[0].title, "Daily Top-1");

    let imported = core
        .import_playlist("*", "https://example.com/sheet-42")
        .expect("import playlist");
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].title, "Imported Song");

    let dl_dir = dir.0.join("downloads");
    let outcome = core
        .download_track(
            "FullMock",
            &imported[0].raw,
            "flac",
            dl_dir.to_str().expect("utf8 dl dir"),
        )
        .expect("download track");
    assert!(outcome.path.ends_with("Band - Imported Song.flac"));
    assert_eq!(
        fs::read_to_string(&outcome.path).expect("read flac"),
        "FAKE_FLAC_BYTES"
    );
    let lrc_path = dl_dir.join("Band - Imported Song.lrc");
    assert_eq!(
        fs::read_to_string(lrc_path).expect("read lrc"),
        "[00:01.00]Downloaded Lyric"
    );
    core.cache.wait_idle();
    assert_eq!(core.cache_stats().entry_count, 1);
}

#[test]
fn persisted_plugin_manifest_preserves_qualities_variables_and_hosts() {
    let dir = TempDir::new("persisted-wasm-meta");
    let plugins_dir = dir.0.join("plugins");
    fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    fs::write(plugins_dir.join("MockWasm.wasm"), b"").expect("write dummy");

    let persisted = vec![PersistedPlugin {
        platform: "MockWasm".to_owned(),
        kind: PluginKind::Wasm,
        file: "MockWasm.wasm".to_owned(),
        enabled: false,
        variables: HashMap::from([("apiBase".to_owned(), "https://mirror.example".to_owned())]),
        granted_hosts: Some(vec!["mirror.example".to_owned()]),
        src_url: Some("https://example.com/mock.wasm".to_owned()),
        declared_src_url: None,
        subscription_url: None,
        version: Some("1.0.0".to_owned()),
        author: Some("Tester".to_owned()),
        user_variables: vec![UserVariableDef {
            key: "apiBase".to_owned(),
            name: Some("API Base".to_owned()),
            hint: None,
        }],
        supported_qualities: vec!["128k".to_owned(), "320k".to_owned(), "flac".to_owned()],
        supported_methods: vec!["search".to_owned(), "getMediaSource".to_owned()],
        preferred_quality: Some("flac".to_owned()),
    }];
    fs::write(
        plugins_dir.join("plugins.json"),
        serde_json::to_string_pretty(&persisted).expect("json"),
    )
    .expect("write manifest");

    let core = Core::open(&dir.0);
    let items = core.list_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].platform, "MockWasm");
    assert_eq!(items[0].kind, PluginKind::Wasm);
    assert!(!items[0].enabled);
    assert_eq!(
        items[0].supported_qualities,
        vec!["128k".to_owned(), "320k".to_owned(), "flac".to_owned()]
    );
    assert_eq!(items[0].preferred_quality.as_deref(), Some("flac"));
    assert_eq!(
        items[0].variables.get("apiBase").map(String::as_str),
        Some("https://mirror.example")
    );

    core.set_preferred_quality("MockWasm", "320k")
        .expect("set quality");
    drop(core);

    let reloaded = read_manifest(&plugins_dir);
    assert_eq!(reloaded[0].preferred_quality.as_deref(), Some("320k"));
    assert_eq!(
        reloaded[0].granted_hosts.as_deref(),
        Some(&["mirror.example".to_owned()][..])
    );
}

const DAY_SECS: u64 = 86_400;

fn install_cache_mock_plugin(core: &Core, dir: &std::path::Path, base_url: &str) {
    let src = dir.join("cache_mock.js");
    let js = format!(
        r"let resolveCalls = 0;
        module.exports = {{
            platform: 'CacheMock',
            supportedQualities: ['320k', 'flac'],
            async getMediaSource(item, quality) {{
                resolveCalls += 1;
                return {{
                    url: '{base_url}/audio/' + item.id,
                    quality,
                    headers: {{ 'x-resolve-calls': String(resolveCalls) }},
                }};
            }},
            async getLyric() {{
                return {{ rawLrc: '[00:01.00]Cached Lyric' }};
            }},
        }};"
    );
    fs::write(&src, js).expect("write cache_mock.js");
    core.install(src.to_str().expect("utf8 path"))
        .expect("install cache mock");
}

fn cache_track_until_ready(core: &Core, raw_item: &str, quality: &str) -> String {
    let res = core
        .media_source("CacheMock", raw_item, quality)
        .expect("media source")
        .expect("some source");
    core.cache.wait_idle();
    res.url
}

fn touch_cached_n_times(core: &Core, raw_item: &str, quality: &str, count: usize, start_ts: u64) {
    for idx in 0..count {
        core.cache
            .set_test_now(start_ts + u64::try_from(idx).unwrap_or(0));
        let hit = core
            .media_source("CacheMock", raw_item, quality)
            .expect("cached hit")
            .expect("some source");
        assert!(
            !hit.url.starts_with("http"),
            "expected local cache hit, got {}",
            hit.url
        );
    }
}

#[test]
fn audio_cache_renews_three_day_ttl_promotes_at_twenty_plays_and_reuses_for_download() {
    let srv = MockSubServer::start();
    let dir = TempDir::new("audio-cache-ttl");
    let core = Core::open(&dir.0);
    install_cache_mock_plugin(&core, &dir.0, &srv.base_url);

    let default_cap = i64::try_from(DEFAULT_CACHE_MAX_BYTES).expect("default cap fits i64");
    assert_eq!(
        core.cache_stats(),
        CacheStatsDto {
            used_bytes: 0,
            max_bytes: default_cap,
            entry_count: 0,
            promoted_count: 0,
        }
    );

    let mut now = 1_700_000_000_u64;
    core.cache.set_test_now(now);
    let raw_a = r#"{"id":"a","title":"Song A","artist":"Singer"}"#;

    let first = core
        .media_source("CacheMock", raw_a, "320k")
        .expect("play 1")
        .expect("some");
    assert_eq!(first.url, format!("{}/audio/a", srv.base_url));
    assert_eq!(
        first.headers.get("x-resolve-calls").map(String::as_str),
        Some("1")
    );
    core.cache.wait_idle();
    assert_eq!(srv.audio_hits.load(Ordering::SeqCst), 1);

    for play in 2..=19 {
        now += 2 * DAY_SECS;
        core.cache.set_test_now(now);
        let hit = core
            .media_source("CacheMock", raw_a, "320k")
            .expect("cached play")
            .expect("some");
        assert!(
            !hit.url.starts_with("http"),
            "play {play} should reuse cache"
        );
        assert_eq!(
            fs::read_to_string(&hit.url).expect("read cached a"),
            "A".repeat(64)
        );
    }
    assert_eq!(srv.audio_hits.load(Ordering::SeqCst), 1);
    assert_eq!(core.cache_stats().promoted_count, 0);

    now += 2 * DAY_SECS;
    core.cache.set_test_now(now);
    let hit20 = core
        .media_source("CacheMock", raw_a, "320k")
        .expect("play 20")
        .expect("some");
    assert!(!hit20.url.starts_with("http"));
    assert_eq!(core.cache_stats().promoted_count, 1);

    now += 120 * DAY_SECS;
    core.cache.set_test_now(now);
    let hit21 = core
        .media_source("CacheMock", raw_a, "320k")
        .expect("play 21")
        .expect("some");
    assert!(!hit21.url.starts_with("http"));
    assert_eq!(srv.audio_hits.load(Ordering::SeqCst), 1);

    let dl_dir = dir.0.join("downloads");
    let dl = core
        .download_track("CacheMock", raw_a, "320k", dl_dir.to_str().expect("utf8"))
        .expect("download from cache");
    assert_eq!(
        fs::read_to_string(&dl.path).expect("read downloaded a"),
        "A".repeat(64)
    );
    assert_eq!(srv.audio_hits.load(Ordering::SeqCst), 1);

    now += 181 * DAY_SECS;
    core.cache.set_test_now(now);
    let after_expiry = core
        .media_source("CacheMock", raw_a, "320k")
        .expect("re-resolve")
        .expect("some");
    assert_eq!(after_expiry.url, format!("{}/audio/a", srv.base_url));
    assert_eq!(
        after_expiry
            .headers
            .get("x-resolve-calls")
            .map(String::as_str),
        Some("2")
    );
    core.cache.wait_idle();
}

#[test]
fn audio_cache_expires_unrenewed_short_ttl_and_skips_non_audio() {
    let srv = MockSubServer::start();
    let dir = TempDir::new("audio-cache-expiry");
    let core = Core::open(&dir.0);
    install_cache_mock_plugin(&core, &dir.0, &srv.base_url);

    let now = 1_700_000_000_u64;
    core.cache.set_test_now(now);
    let raw_a = r#"{"id":"a","title":"Song A","artist":"Singer"}"#;
    let raw_b = r#"{"id":"b","title":"Song B","artist":"Singer"}"#;
    let _ = cache_track_until_ready(&core, raw_a, "320k");
    let _ = cache_track_until_ready(&core, raw_b, "320k");
    assert_eq!(core.cache_stats().entry_count, 2);

    touch_cached_n_times(&core, raw_a, "320k", 1, now + DAY_SECS);
    core.cache.set_test_now(now + 3 * DAY_SECS);
    assert_eq!(core.cache_stats().entry_count, 1);

    let _ = cache_track_until_ready(&core, r#"{"id":"html","title":"H","artist":"X"}"#, "320k");
    let _ = cache_track_until_ready(
        &core,
        r#"{"id":"stream.m3u8","title":"M","artist":"X"}"#,
        "320k",
    );
    assert_eq!(core.cache_stats().entry_count, 1);
}

#[test]
fn audio_cache_two_tier_lru_eviction_limits_persistence_and_clear() {
    let srv = MockSubServer::start();
    let dir = TempDir::new("audio-cache-lru");
    let core = Core::open(&dir.0);
    install_cache_mock_plugin(&core, &dir.0, &srv.base_url);

    let t0 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let raw_a = r#"{"id":"a","title":"A","artist":"X"}"#;
    let raw_b = r#"{"id":"b","title":"B","artist":"X"}"#;
    let raw_c = r#"{"id":"c","title":"C","artist":"X"}"#;

    core.cache.set_test_now(t0);
    let url_a = cache_track_until_ready(&core, raw_a, "320k");
    assert!(url_a.starts_with("http"));
    touch_cached_n_times(&core, raw_a, "320k", 19, t0 + 1);

    core.cache.set_test_now(t0 + 100);
    let _ = cache_track_until_ready(&core, raw_b, "320k");
    core.cache.set_test_now(t0 + 200);
    let _ = cache_track_until_ready(&core, raw_c, "320k");

    let before_shrink = core.cache_stats();
    assert_eq!(before_shrink.used_bytes, 192);
    assert_eq!(before_shrink.entry_count, 3);
    assert_eq!(before_shrink.promoted_count, 1);

    let after_128 = core.set_cache_max_bytes(128).expect("shrink to 128");
    assert_eq!(
        after_128,
        CacheStatsDto {
            used_bytes: 128,
            max_bytes: 128,
            entry_count: 2,
            promoted_count: 1,
        }
    );

    touch_cached_n_times(&core, raw_a, "320k", 1, t0 + 300);
    touch_cached_n_times(&core, raw_c, "320k", 19, t0 + 310);

    let after_64 = core.set_cache_max_bytes(64).expect("shrink to 64");
    assert_eq!(
        after_64,
        CacheStatsDto {
            used_bytes: 64,
            max_bytes: 64,
            entry_count: 1,
            promoted_count: 1,
        }
    );
    drop(core);

    let reopened = Core::open(&dir.0);
    reopened.cache.set_test_now(t0 + 400);
    assert_eq!(
        reopened.cache_stats(),
        CacheStatsDto {
            used_bytes: 64,
            max_bytes: 64,
            entry_count: 1,
            promoted_count: 1,
        }
    );
    touch_cached_n_times(&reopened, raw_c, "320k", 1, t0 + 401);

    let cleared = reopened.clear_cache().expect("clear cache");
    assert_eq!(
        cleared,
        CacheStatsDto {
            used_bytes: 0,
            max_bytes: 64,
            entry_count: 0,
            promoted_count: 0,
        }
    );

    assert!(reopened.set_cache_max_bytes(-1).is_err());
    let disabled = reopened.set_cache_max_bytes(0).expect("disable cache");
    assert_eq!(disabled.max_bytes, 0);
    let _ = cache_track_until_ready(&reopened, raw_b, "320k");
    assert_eq!(reopened.cache_stats().entry_count, 0);
}

#[test]
fn cache_rejects_traversal_index_and_symlinks_without_touching_external_files() {
    let dir = TempDir::new("cache-traversal");
    let external = dir.0.join("keep.flac");
    fs::write(&external, "KEEP_ME").expect("write external");

    let cache_dir = dir.0.join("audio-cache");
    let files_dir = cache_dir.join("files");
    fs::create_dir_all(&files_dir).expect("mkdir files");

    #[cfg(unix)]
    std::os::unix::fs::symlink(&external, files_dir.join("linked.flac")).expect("symlink");

    fs::write(
        cache_dir.join("index.json"),
        serde_json::json!({
            "maxBytes": 1_048_576,
            "entries": [
                {
                    "platform": "Mock",
                    "trackId": "t1",
                    "requestedQuality": "flac",
                    "fileName": "../keep.flac",
                    "ext": "flac",
                    "sizeBytes": 7,
                    "playCount": 1,
                    "lastPlayedAt": 1,
                    "expiresAt": 9_999_999_999_u64
                },
                {
                    "platform": "Mock",
                    "trackId": "t2",
                    "requestedQuality": "flac",
                    "fileName": "linked.flac",
                    "ext": "flac",
                    "sizeBytes": 7,
                    "playCount": 1,
                    "lastPlayedAt": 1,
                    "expiresAt": 9_999_999_999_u64
                }
            ]
        })
        .to_string(),
    )
    .expect("write tampered index");

    let core = Core::open(&dir.0);
    assert_eq!(core.cache_stats().entry_count, 0);
    assert_eq!(
        fs::read_to_string(&external).expect("external untouched"),
        "KEEP_ME"
    );

    let track = crate::types::flatten_track_owned(
        serde_json::json!({
            "id": "1",
            "title": "T",
            "artist": ["A", "B"],
            "duration": "999999999999999999999:0"
        }),
        "Mock",
    );
    assert_eq!(track.artist, "A, B");
    assert_eq!(track.duration, 0);
    assert_eq!(crate::storage::sanitize_track_stem(".."), "track");
}

#[test]
fn media_source_rejects_ssrf_and_non_http_urls() {
    let dir = TempDir::new("media-ssrf");
    let core = Core::open(&dir.0);
    let src = dir.0.join("ssrf_media.js");
    fs::write(
        &src,
        r"module.exports = {
            platform: 'SsrfMedia',
            async getMediaSource(item) {
                return { url: item.id };
            },
        };",
    )
    .expect("write plugin");
    core.install(src.to_str().expect("utf8")).expect("install");

    let blocked = [
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.1/internal.mp3",
        "http://localhost/admin.mp3",
        "http://127.0.0.2/song.mp3",
        "file:///etc/passwd",
        "ftp://example.com/song.mp3",
    ];
    for url in blocked {
        let raw_item = serde_json::json!({ "id": url, "title": "T" }).to_string();
        assert!(
            core.media_source("SsrfMedia", &raw_item, "320k").is_err(),
            "expected media_source to reject {url}"
        );
    }
}

#[test]
fn clear_cache_cancels_queued_and_inflight_ingests_while_track_switch_keeps_them() {
    use crate::cache::AudioCache;

    let dir = TempDir::new("cache-clear-ingest");
    let cache = AudioCache::open(&dir.0);
    let dl_file = dir.0.join("downloaded.flac");
    fs::write(&dl_file, b"FLAC_TEST_DATA_12345").expect("write downloaded file");

    // Normal track switch (next_stream_gen) must not cancel download ingests
    cache.enqueue_ingest("Mock", "t1", "flac", None, "flac", dl_file);
    let _ = cache.next_stream_gen();
    cache.wait_idle();
    assert_eq!(cache.stats().entry_count, 1);

    // Clear must drain queued ingests and block stale clear_gen writes
    cache.clear().expect("clear 1");
    assert_eq!(cache.stats().entry_count, 0);

    let big_file = dir.0.join("big.flac");
    fs::write(&big_file, vec![b'Z'; 512 * 1024]).expect("write big file");
    for i in 0..8 {
        cache.enqueue_ingest(
            "Mock",
            &format!("queued-{i}"),
            "flac",
            None,
            "flac",
            big_file.clone(),
        );
    }
    cache.clear().expect("clear during queued/inflight ingests");
    cache.wait_idle();
    assert_eq!(cache.stats().entry_count, 0);

    cache.shutdown();
    let reopened = AudioCache::open(&dir.0);
    assert_eq!(reopened.stats().entry_count, 0);
    reopened.shutdown();
}
