use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use plugin_wasm::{FetchPool, WasmPlugin};
use tiny_http::{Header, Response, Server, StatusCode};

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
                if url == "/redir-evil" {
                    let resp = Response::from_string("redirecting")
                        .with_status_code(StatusCode(302))
                        .with_header(
                            Header::from_bytes("Location", "http://evil.example.com/secret")
                                .expect("header"),
                        );
                    let _ = req.respond(resp);
                    continue;
                }
                let body = if url.starts_with("/advancedsearch.php?") {
                    assert!(url.contains("output=json"));
                    // Injected parentheses/OR must stay quoted inside title:(...)
                    assert!(!url.contains("OR%20(collection") && !url.contains("OR+(collection"));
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
                            { "name": "../../etc/passwd", "format": "VBR MP3" },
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

    // Requesting "high" tries "flac" first, caches compact qualities in KV, and downgrades to "320k"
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

    let low_media = plugin
        .get_media_source(&search.data[0], "128k")
        .expect("cached 128k lookup")
        .expect("low media");
    assert_eq!(
        low_media.url,
        format!("{}/download/symphony-no-5/low.mp3", srv.base_url)
    );
    assert_eq!(low_media.quality.as_deref(), Some("128k"));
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

#[test]
fn archive_org_sanitizes_lucene_queries_and_rejects_invalid_api_base() {
    let srv = MockServer::start();
    let vars = HashMap::from([("apiBase".to_owned(), srv.base_url.clone())]);
    let plugin = WasmPlugin::load(ARCHIVE_ORG_WASM, vars, None).expect("load");
    let res = plugin
        .search("symphony) OR (collection:*", 1, "music")
        .expect("safe lucene query");
    assert_eq!(res.data.len(), 2);

    let traversal = plugin
        .get_media_source(&serde_json::json!({ "id": "../secret" }), "320k")
        .expect("traversal id returns None");
    assert!(traversal.is_none());

    let bad_base = WasmPlugin::load(
        ARCHIVE_ORG_WASM,
        HashMap::from([("apiBase".to_owned(), "file:///etc/passwd".to_owned())]),
        None,
    );
    assert!(bad_base.is_err(), "file:// apiBase must be rejected");
}

fn wat_info_module(
    info_json: &str,
    extra_imports: &str,
    extra_data: &str,
    extra_funcs: &str,
) -> Vec<u8> {
    let info_escaped = info_json.replace('"', r#"\""#);
    let info_len = info_json.len();
    format!(
        r#"
(module
  (import "extism:host/env" "alloc" (func $alloc (param i64) (result i64)))
  (import "extism:host/env" "store_u8" (func $store_u8 (param i64 i32)))
  (import "extism:host/env" "output_set" (func $output_set (param i64 i64)))
  {extra_imports}
  (memory (export "memory") 1)
  (data (i32.const 0) "{info_escaped}")
  {extra_data}
  (func $write_extism (param $src i32) (param $len i32) (result i64)
    (local $dst i64)
    (local $i i32)
    (local.set $dst (call $alloc (i64.extend_i32_u (local.get $len))))
    (loop $copy
      (if (i32.lt_u (local.get $i) (local.get $len))
        (then
          (call $store_u8
            (i64.add (local.get $dst) (i64.extend_i32_u (local.get $i)))
            (i32.load8_u (i32.add (local.get $src) (local.get $i))))
          (local.set $i (i32.add (local.get $i) (i32.const 1)))
          (br $copy))))
    (local.get $dst))
  (func (export "info") (result i32)
    (call $output_set
      (call $write_extism (i32.const 0) (i32.const {info_len}))
      (i64.const {info_len}))
    (i32.const 0))
  {extra_funcs}
)
"#
    )
    .into_bytes()
}

#[test]
fn wasm_memory_cap_rejects_excessive_growth() {
    let wasm = wat_info_module(
        r#"{"platform":"MemCap"}"#,
        "",
        "",
        r#"
  (func (export "grow_oom") (result i32)
    (if (i32.eq (memory.grow (i32.const 4096)) (i32.const -1))
      (then (unreachable)))
    (i32.const 0))
"#,
    );
    let mem_plugin =
        WasmPlugin::load_with_timeout(&wasm, HashMap::new(), None, Duration::from_millis(500))
            .expect("load mem_plugin");
    let oom_err = mem_plugin
        .call_raw("grow_oom", serde_json::json!({}))
        .expect_err("memory.grow past max_pages must trap");
    assert_ne!(oom_err, "");
}

#[test]
fn wasm_timeout_interrupts_infinite_loop_and_recovers_pool() {
    let wasm = wat_info_module(
        r#"{"platform":"Loop"}"#,
        "",
        "",
        r#"
  (func (export "spin") (result i32)
    (loop $l (br $l))
    (i32.const 0))
  (func (export "ok") (result i32)
    (i32.const 0))
"#,
    );
    let loop_plugin =
        WasmPlugin::load_with_timeout(&wasm, HashMap::new(), None, Duration::from_millis(120))
            .expect("load loop_plugin");
    let timeout_err = loop_plugin
        .call_raw("spin", serde_json::json!({}))
        .expect_err("infinite loop must time out");
    assert!(
        timeout_err.contains("timeout") || timeout_err.contains("Interrupt"),
        "unexpected timeout error: {timeout_err}"
    );
    // Tainted timed-out instance is discarded so subsequent calls still succeed cleanly
    let ok = loop_plugin
        .call_raw("ok", serde_json::json!({}))
        .expect("pool recovers after tainted instance");
    assert!(ok.is_null());
}

#[test]
fn wasm_enforces_kv_key_validation_and_extism_http_redirect_policy() {
    let srv = MockServer::start();
    let req_json = format!(r#"{{"url":"{}/redir-evil"}}"#, srv.base_url);
    let req_escaped = req_json.replace('"', r#"\""#);
    let req_len = req_json.len();
    let wasm = wat_info_module(
        r#"{"platform":"PolicyTest","allowedHosts":["127.0.0.1"]}"#,
        r#"
  (import "extism:host/env" "http_request" (func $http_request (param i64 i64) (result i64)))
  (import "unimusic" "kv_get" (func $kv_get (param i64) (result i64)))
"#,
        &format!(
            r#"
  (data (i32.const 128) "../evil")
  (data (i32.const 160) "{req_escaped}")
"#
        ),
        &format!(
            r#"
  (func (export "bad_kv") (result i32)
    (drop (call $kv_get (call $write_extism (i32.const 128) (i32.const 7))))
    (i32.const 0))
  (func (export "extism_redir") (result i32)
    (drop (call $http_request (call $write_extism (i32.const 160) (i32.const {req_len})) (i64.const 0)))
    (i32.const 0))
"#
        ),
    );
    let policy_plugin = WasmPlugin::load(&wasm, HashMap::new(), None).expect("load policy_plugin");
    let kv_err = policy_plugin
        .call_raw("bad_kv", serde_json::json!({}))
        .expect_err("path traversal KV key must fail");
    assert!(
        kv_err.contains("invalid WASM KV key"),
        "unexpected kv error: {kv_err}"
    );
    let redir_err = policy_plugin
        .call_raw("extism_redir", serde_json::json!({}))
        .expect_err("extism http_request redirect to disallowed host must fail");
    assert!(
        redir_err.contains("not allowed"),
        "unexpected redirect error: {redir_err}"
    );
}

#[derive(Clone, Copy)]
enum BatchResponseMode {
    Delay(Duration),
    StreamBytes(usize),
}

struct ConcurrentBatchServer {
    base_url: String,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    accept_handle: Option<std::thread::JoinHandle<()>>,
}

fn handle_batch_connection(mut stream: TcpStream, mode: BatchResponseMode, stop: &AtomicBool) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let mut req_buf = [0_u8; 1024];
    let mut filled = 0_usize;
    while filled < req_buf.len() {
        match stream.read(&mut req_buf[filled..]) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                filled += n;
                if req_buf[..filled].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }

    match mode {
        BatchResponseMode::Delay(delay) => {
            std::thread::sleep(delay);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        }
        BatchResponseMode::StreamBytes(total_bytes) => {
            if stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                )
                .is_err()
            {
                return;
            }
            let chunk = [b'a'; 16 * 1024];
            let mut sent = 0_usize;
            while sent < total_bytes && !stop.load(Ordering::Relaxed) {
                let to_send = (total_bytes - sent).min(chunk.len());
                if stream.write_all(&chunk[..to_send]).is_err() {
                    break;
                }
                sent += to_send;
            }
        }
    }
}

impl ConcurrentBatchServer {
    fn start(mode: BatchResponseMode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind TcpListener");
        let addr = listener.local_addr().expect("local_addr");
        listener.set_nonblocking(true).expect("set_nonblocking");
        let base_url = format!("http://{addr}");
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let hits_ref = Arc::clone(&hits);
        let stop_ref = Arc::clone(&stop);

        let accept_handle = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop_ref.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        hits_ref.fetch_add(1, Ordering::Relaxed);
                        let worker_stop = Arc::clone(&stop_ref);
                        workers.push(std::thread::spawn(move || {
                            handle_batch_connection(stream, mode, &worker_stop);
                        }));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for worker in workers {
                let _ = worker.join();
            }
        });

        Self {
            base_url,
            hits,
            stop,
            accept_handle: Some(accept_handle),
        }
    }
}

impl Drop for ConcurrentBatchServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.accept_handle.take() {
            let _ = handle.join();
        }
    }
}

fn wat_http_batch_module(batch_json: &str) -> Vec<u8> {
    let batch_escaped = batch_json.replace('"', r#"\""#);
    let batch_len = batch_json.len();
    wat_info_module(
        r#"{"platform":"BatchTest","allowedHosts":["127.0.0.1"]}"#,
        r#"(import "unimusic" "http_batch" (func $http_batch (param i64) (result i64)))"#,
        &format!(r#"(data (i32.const 128) "{batch_escaped}")"#),
        &format!(
            r#"
  (func (export "batch") (result i32)
    (drop (call $http_batch (call $write_extism (i32.const 128) (i32.const {batch_len}))))
    (i32.const 0))
"#
        ),
    )
}

#[test]
fn wasm_http_batch_enforces_shared_deadline_without_queuing_past_timeout() {
    let srv = ConcurrentBatchServer::start(BatchResponseMode::Delay(Duration::from_millis(160)));
    let reqs: Vec<_> = (0..12)
        .map(|idx| serde_json::json!({ "url": format!("{}/slow-{idx}", srv.base_url) }))
        .collect();
    let wasm = wat_http_batch_module(&serde_json::to_string(&reqs).expect("serialize batch"));
    let plugin = WasmPlugin::load_with_pool(
        &wasm,
        HashMap::new(),
        None,
        FetchPool::new(4),
        Duration::from_millis(250),
    )
    .expect("load batch timeout plugin");

    let started = Instant::now();
    let err = plugin
        .call_raw("batch", serde_json::json!({}))
        .expect_err("12x160ms batch on 4-worker pool must abort at 250ms deadline");
    let elapsed = started.elapsed();

    assert!(
        err.contains("timeout") || err.contains("Interrupt"),
        "unexpected timeout error: {err}"
    );
    assert!(
        elapsed < Duration::from_millis(450),
        "batch queued past deadline: elapsed {elapsed:?}"
    );

    std::thread::sleep(Duration::from_millis(40));
    assert!(
        srv.hits.load(Ordering::Relaxed) < 12,
        "queued requests past deadline should not hit server (hits={})",
        srv.hits.load(Ordering::Relaxed)
    );
}

#[test]
fn wasm_http_batch_aborts_early_when_output_exceeds_budget() {
    // 18 MiB raw (< 32 MiB single response cap) encodes to ~24 MiB Base64, so 10 requests exceed 64 MiB
    let srv = ConcurrentBatchServer::start(BatchResponseMode::StreamBytes(18 * 1024 * 1024));
    let reqs: Vec<_> = (0..10)
        .map(|idx| serde_json::json!({ "url": format!("{}/big-{idx}", srv.base_url) }))
        .collect();
    let wasm = wat_http_batch_module(&serde_json::to_string(&reqs).expect("serialize batch"));
    let plugin = WasmPlugin::load_with_pool(
        &wasm,
        HashMap::new(),
        None,
        FetchPool::new(2),
        Duration::from_secs(10),
    )
    .expect("load batch budget plugin");

    let err = plugin
        .call_raw("batch", serde_json::json!({}))
        .expect_err("batch exceeding 64 MiB must abort early via BatchBudget");

    assert!(
        err.contains("http_batch response exceeds maximum size"),
        "unexpected output budget error: {err}"
    );
    std::thread::sleep(Duration::from_millis(40));
    assert!(
        srv.hits.load(Ordering::Relaxed) < 10,
        "BatchBudget should abort queued requests early (hits={})",
        srv.hits.load(Ordering::Relaxed)
    );
}
