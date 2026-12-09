use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use plugin_wasm::WasmPlugin;
use tiny_http::{Header, Response, Server};

const ARCHIVE_ORG_WASM: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../target/wasm32-unknown-unknown/release/archive_org.wasm"
));

struct MockServer {
    base_url: String,
    metadata_hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockServer {
    fn start() -> Self {
        let server = Server::http("127.0.0.1:0").expect("bind tiny_http");
        let addr = server.server_addr().to_ip().expect("ip addr");
        let base_url = format!("http://{addr}");
        let stop = Arc::new(AtomicBool::new(false));
        let metadata_hits = Arc::new(AtomicUsize::new(0));
        let stop_flag = Arc::clone(&stop);
        let hits_ref = Arc::clone(&metadata_hits);

        let handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                let Ok(Some(req)) = server.recv_timeout(Duration::from_millis(50)) else {
                    continue;
                };
                let url = req.url().to_owned();
                let body = if url.starts_with("/advancedsearch.php?") {
                    assert!(url.contains("output=json"));
                    serde_json::json!({
                        "response": {
                            "numFound": 2,
                            "docs": [
                                {
                                    "identifier": "symphony-no-5",
                                    "title": "Symphony No. 5",
                                    "creator": "Beethoven"
                                },
                                {
                                    "identifier": "duet-piece",
                                    "title": "Duet Piece",
                                    "creator": ["Alice", "Bob"]
                                }
                            ]
                        }
                    })
                    .to_string()
                } else if url == "/metadata/symphony-no-5" {
                    hits_ref.fetch_add(1, Ordering::Relaxed);
                    serde_json::json!({
                        "files": [
                            { "name": "low.mp3", "format": "64Kbps MP3" },
                            { "name": "track 01.mp3", "format": "VBR MP3" }
                        ]
                    })
                    .to_string()
                } else {
                    serde_json::json!({ "files": [] }).to_string()
                };

                let resp = Response::from_string(body).with_header(
                    Header::from_bytes("Content-Type", "application/json").expect("header"),
                );
                let _ = req.respond(resp);
            }
        });

        Self {
            base_url,
            metadata_hits,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn archive_org_wasm_searches_and_resolves_vbr_mp3() {
    let srv = MockServer::start();
    let mut vars = HashMap::new();
    vars.insert("apiBase".to_owned(), srv.base_url.clone());

    let plugin = WasmPlugin::load(ARCHIVE_ORG_WASM, vars, None).expect("load archive-org wasm");
    let meta = plugin.meta();
    assert_eq!(meta.platform, "Archive.org");
    assert!(meta.supported_methods.contains(&"search".to_owned()));
    assert_eq!(meta.supported_qualities, vec!["128k", "320k", "flac"]);
    assert!(plugin.granted_hosts().contains(&"127.0.0.1".to_owned()));

    let search = plugin.search("symphony", 1, "music").expect("search");
    assert!(search.is_end);
    assert_eq!(search.data.len(), 2);
    assert_eq!(search.data[0]["platform"], "Archive.org");
    assert_eq!(search.data[0]["id"], "symphony-no-5");
    assert_eq!(search.data[0]["title"], "Symphony No. 5");
    assert_eq!(search.data[0]["artist"], "Beethoven");
    assert_eq!(
        search.data[0]["artwork"],
        format!("{}/services/img/symphony-no-5", srv.base_url)
    );
    assert_eq!(search.data[1]["artist"], "Alice, Bob");

    // Requesting "high" tries "flac" first, caches metadata in KV, and downgrades to "320k"
    let media = plugin
        .get_media_source(&search.data[0], "high")
        .expect("get_media_source")
        .expect("some media");
    assert_eq!(
        media.url,
        format!("{}/download/symphony-no-5/track%2001.mp3", srv.base_url)
    );
    assert_eq!(media.quality.as_deref(), Some("320k"));
    assert_eq!(srv.metadata_hits.load(Ordering::Relaxed), 1);

    let lyric = plugin.get_lyric(&search.data[0]).expect("get_lyric");
    assert!(lyric.is_none());
}

#[test]
fn allowed_hosts_denies_unpermitted_host() {
    let srv = MockServer::start();
    let mut vars = HashMap::new();
    vars.insert("apiBase".to_owned(), srv.base_url.clone());

    let plugin = WasmPlugin::load(ARCHIVE_ORG_WASM, vars, Some(vec!["archive.org".to_owned()]))
        .expect("load restricted archive-org wasm");

    let err = plugin
        .search("symphony", 1, "music")
        .expect_err("expected disallowed host error");
    assert!(err.contains("not allowed"), "unexpected error: {err}");
}

#[test]
fn set_user_variables_refreshes_allowed_hosts() {
    let srv = MockServer::start();
    let plugin = WasmPlugin::load(ARCHIVE_ORG_WASM, HashMap::new(), None)
        .expect("load archive-org wasm with default vars");
    assert!(!plugin.granted_hosts().iter().any(|h| h == "127.0.0.1"));

    plugin
        .set_user_variables(HashMap::from([(
            "apiBase".to_owned(),
            srv.base_url.clone(),
        )]))
        .expect("update user variables");
    assert!(plugin.granted_hosts().contains(&"127.0.0.1".to_owned()));

    let res = plugin.search("symphony", 1, "music").expect("search");
    assert_eq!(res.data.len(), 2);
}

#[test]
fn concurrent_calls_execute_in_parallel_on_pool() {
    let srv = MockServer::start();
    let vars = HashMap::from([("apiBase".to_owned(), srv.base_url.clone())]);
    let plugin = Arc::new(WasmPlugin::load(ARCHIVE_ORG_WASM, vars, None).expect("load"));

    let track = serde_json::json!({ "id": "symphony-no-5" });
    let handles: Vec<_> = (0..4)
        .map(|idx| {
            let p = Arc::clone(&plugin);
            let t = track.clone();
            std::thread::spawn(move || {
                if idx % 2 == 0 {
                    let s = p.search("symphony", 1, "music").expect("concurrent search");
                    assert_eq!(s.data.len(), 2);
                } else {
                    let m = p
                        .get_media_source(&t, "320k")
                        .expect("concurrent media")
                        .expect("some media");
                    assert_eq!(m.quality.as_deref(), Some("320k"));
                }
            })
        })
        .collect();

    for handle in handles {
        handle.join().expect("worker join");
    }
}
