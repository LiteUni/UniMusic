use std::ffi::{CStr, CString, c_char};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use tiny_http::{Header, Response, Server};
use unimusic_core::{
    PostFn, uc_http_fetch_bounded, uc_http_free_bytes, uc_http_free_cstr, uc_http_preflight_media,
    uc_init, uc_plugin_install, uc_plugin_remove, uc_plugin_set_variables, uc_plugins_list,
    uc_search,
};

static EVENTS: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());
static SIGNAL: Condvar = Condvar::new();

unsafe extern "C" fn capture_post(handler: u64, payload: *const c_char) {
    let text = if payload.is_null() {
        String::new()
    } else {
        // SAFETY: unimusic-core always passes a valid NUL-terminated JSON CString to the registered PostFn callback
        unsafe { CStr::from_ptr(payload) }
            .to_string_lossy()
            .into_owned()
    };
    EVENTS.lock().expect("events lock").push((handler, text));
    SIGNAL.notify_all();
}

fn wait_for_handler(handler: u64) -> serde_json::Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut guard = EVENTS.lock().expect("events lock");
    loop {
        if let Some(pos) = guard.iter().position(|(h, _)| *h == handler) {
            let (_, json) = guard.remove(pos);
            return serde_json::from_str(&json).expect("valid JSON reply");
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for handler {handler}"
        );
        let (next, _) = SIGNAL.wait_timeout(guard, remaining).expect("condvar wait");
        guard = next;
    }
}

struct MockServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn start_mock_server() -> MockServer {
    let server = Server::http("127.0.0.1:0").expect("bind tiny_http");
    let addr = server.server_addr().to_ip().expect("ip addr");
    let base_url = format!("http://{addr}");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);

    let handle = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            let Ok(Some(req)) = server.recv_timeout(Duration::from_millis(50)) else {
                continue;
            };
            let body = r#"{"html":"<div class='song-title'>FFI Song</div>"}"#;
            let resp = Response::from_string(body).with_header(
                Header::from_bytes("Content-Type", "application/json").expect("header"),
            );
            let _ = req.respond(resp);
        }
    });

    MockServer {
        base_url,
        stop,
        handle: Some(handle),
    }
}

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ffi_full_plugin_lifecycle_works() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let data_dir =
        TempDir(std::env::temp_dir().join(format!("unimusic-ffi-{}-{nonce}", std::process::id())));
    std::fs::create_dir_all(&data_dir.0).expect("create temp dir");

    let c_dir = CString::new(data_dir.0.to_str().expect("utf8 path")).expect("cstr");
    let post_fn: PostFn = capture_post;
    // SAFETY: `c_dir` is a valid CString and `capture_post` matches the `PostFn` signature
    unsafe { uc_init(c_dir.as_ptr(), post_fn) };

    let mock_js = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../plugin-js/tests/fixtures/mock-source.js"
    );
    let c_path = CString::new(mock_js).expect("cstr");
    // SAFETY: `c_path` is a valid NUL-terminated CString pointing to the fixture path
    unsafe { uc_plugin_install(1, c_path.as_ptr()) };
    let installed = wait_for_handler(1);
    assert_eq!(installed["ok"][0]["platform"], "MockSource");

    uc_plugins_list(2);
    let listed = wait_for_handler(2);
    assert_eq!(listed["ok"].as_array().expect("list array").len(), 1);

    let srv = start_mock_server();
    let vars_json = serde_json::json!({
        "apiBase": srv.base_url,
        "token": "secret-42",
    })
    .to_string();
    let c_platform = CString::new("MockSource").expect("cstr");
    let c_vars = CString::new(vars_json).expect("cstr");
    // SAFETY: `c_platform` and `c_vars` are valid NUL-terminated CStrings
    unsafe { uc_plugin_set_variables(3, c_platform.as_ptr(), c_vars.as_ptr()) };
    let updated = wait_for_handler(3);
    assert_eq!(updated["ok"][0]["variables"]["token"], "secret-42");

    let c_query = CString::new("hello").expect("cstr");
    let c_type = CString::new("music").expect("cstr");
    // SAFETY: `c_platform`, `c_query`, and `c_type` are valid NUL-terminated CStrings
    unsafe { uc_search(4, c_platform.as_ptr(), c_query.as_ptr(), 1, c_type.as_ptr()) };
    let search_res = wait_for_handler(4);
    assert_eq!(search_res["ok"]["platform"], "MockSource");
    let track = &search_res["ok"]["data"][0];
    assert_eq!(track["title"], "FFI Song");
    assert_eq!(track["artist"], "Tester");
    assert!(track["raw"].as_str().is_some());

    // SAFETY: `c_platform` is a valid NUL-terminated CString
    unsafe { uc_plugin_remove(5, c_platform.as_ptr()) };
    let after_remove = wait_for_handler(5);
    assert_eq!(after_remove["ok"].as_array().expect("list array").len(), 0);

    let invalid_utf8: [u8; 3] = [0xff, 0xfe, 0x00];
    // SAFETY: `invalid_utf8` is NUL-terminated; core must reject invalid UTF-8 cleanly without UB or panic
    unsafe {
        uc_search(
            6,
            invalid_utf8.as_ptr().cast(),
            c_query.as_ptr(),
            1,
            c_type.as_ptr(),
        );
    }
    let bad_utf8_res = wait_for_handler(6);
    assert!(
        bad_utf8_res["err"]
            .as_str()
            .is_some_and(|e| e.contains("invalid UTF-8"))
    );

    // SAFETY: null pointers are explicitly permitted by FFI safety docs and must not panic
    unsafe { uc_search(7, std::ptr::null(), std::ptr::null(), 1, std::ptr::null()) };
    let null_res = wait_for_handler(7);
    assert!(null_res["err"].as_str().is_some());
}

struct HttpTestServers {
    front_addr: std::net::SocketAddr,
    target_addr: std::net::SocketAddr,
    saw_auth_on_cross_origin: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    front_handle: Option<std::thread::JoinHandle<()>>,
    target_handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for HttpTestServers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.front_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.target_handle.take() {
            let _ = h.join();
        }
    }
}

fn spawn_target_server(
    stop: &Arc<AtomicBool>,
    saw_auth: &Arc<AtomicBool>,
) -> (std::net::SocketAddr, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind target");
    let addr = listener.local_addr().expect("target addr");
    let stop_t = Arc::clone(stop);
    let saw_auth_srv = Arc::clone(saw_auth);
    let _ = listener.set_nonblocking(true);

    let handle = std::thread::spawn(move || {
        while !stop_t.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut buf = [0_u8; 2048];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let lower = req.to_ascii_lowercase();
                    if lower.contains("authorization:")
                        || lower.contains("proxy-authorization:")
                        || lower.contains("cookie:")
                    {
                        saw_auth_srv.store(true, Ordering::SeqCst);
                    }
                    let resp: &[u8] = if req.contains("GET /cross-final ") {
                        if lower.contains("range: bytes=0-0") {
                            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/10\r\nContent-Length: 1\r\nConnection: close\r\n\r\na"
                        } else {
                            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        }
                    } else {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"
                    };
                    let _ = stream.write_all(resp);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    (addr, handle)
}

fn spawn_front_server(
    stop: &Arc<AtomicBool>,
    target_addr: std::net::SocketAddr,
) -> (std::net::SocketAddr, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind front");
    let addr = listener.local_addr().expect("front addr");
    let stop_f = Arc::clone(stop);
    let _ = listener.set_nonblocking(true);

    let handle = std::thread::spawn(move || {
        while !stop_f.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut buf = [0_u8; 2048];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.contains("GET /ok ") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                        );
                    } else if req.contains("GET /empty ") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else if req.contains("GET /too-big ") {
                        let body = "X".repeat(256);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else if req.contains("GET /not-found ") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else if req.contains("GET /status-405 ") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else if req.contains("GET /redir-cross ") {
                        let resp = format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/cross-final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else if req.contains("GET /redir-ssrf ") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/meta\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    (addr, handle)
}

fn spawn_http_test_servers() -> HttpTestServers {
    let stop = Arc::new(AtomicBool::new(false));
    let saw_auth_on_cross_origin = Arc::new(AtomicBool::new(false));
    let (target_addr, target_handle) = spawn_target_server(&stop, &saw_auth_on_cross_origin);
    let (front_addr, front_handle) = spawn_front_server(&stop, target_addr);
    HttpTestServers {
        front_addr,
        target_addr,
        saw_auth_on_cross_origin,
        stop,
        front_handle: Some(front_handle),
        target_handle: Some(target_handle),
    }
}

#[test]
fn uc_http_fetch_bounded_enforces_bounds_empty_and_ssrf() {
    let srv = spawn_http_test_servers();
    let front_addr = srv.front_addr;

    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len: usize = 0;
    let ok_url = CString::new(format!("http://{front_addr}/ok")).expect("cstr");
    // SAFETY: `ok_url` is a valid CString and `ptr`/`len` are valid stack pointers
    assert!(unsafe { uc_http_fetch_bounded(ok_url.as_ptr(), 64, &raw mut ptr, &raw mut len) });
    assert!(!ptr.is_null());
    assert_eq!(len, 5);
    // SAFETY: `ptr` and `len` were returned by `uc_http_fetch_bounded`
    let fetched = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
    assert_eq!(fetched, b"hello");
    // SAFETY: `ptr` and `len` were returned by `uc_http_fetch_bounded` and are freed once
    unsafe { uc_http_free_bytes(ptr, len) };

    let empty_url = CString::new(format!("http://{front_addr}/empty")).expect("cstr");
    ptr = std::ptr::dangling_mut();
    len = 99;
    // SAFETY: valid CString and writable output pointers
    assert!(unsafe { uc_http_fetch_bounded(empty_url.as_ptr(), 64, &raw mut ptr, &raw mut len) });
    assert!(ptr.is_null());
    assert_eq!(len, 0);
    // SAFETY: `(null, 0)` is explicitly allowed by `uc_http_free_bytes`
    unsafe { uc_http_free_bytes(ptr, len) };

    for bad_path in ["/too-big", "/not-found", "/redir-ssrf"] {
        let bad_url = CString::new(format!("http://{front_addr}{bad_path}")).expect("cstr");
        // SAFETY: valid CString and writable output pointers
        assert!(!unsafe {
            uc_http_fetch_bounded(bad_url.as_ptr(), 32, &raw mut ptr, &raw mut len)
        });
        assert!(ptr.is_null());
        assert_eq!(len, 0);
    }
    let ssrf_url = CString::new("http://10.0.0.1/secret").expect("cstr");
    // SAFETY: valid CString and writable output pointers
    assert!(!unsafe { uc_http_fetch_bounded(ssrf_url.as_ptr(), 32, &raw mut ptr, &raw mut len) });
}

#[test]
fn uc_http_preflight_media_strips_cross_origin_auth_and_enforces_status_and_ssrf() {
    let srv = spawn_http_test_servers();
    let front_addr = srv.front_addr;
    let target_addr = srv.target_addr;

    let cross_url = CString::new(format!("http://{front_addr}/redir-cross")).expect("cstr");
    let hdrs_json = CString::new(
        r#"{"Authorization":"Bearer secret","Proxy-Authorization":"Basic x","Cookie":"sid=1","Referer":"https://ex.com"}"#,
    )
    .expect("cstr");
    let ua = CString::new("UniTest/1.0").expect("cstr");
    // SAFETY: valid CStrings passed to `uc_http_preflight_media`
    let raw_reply =
        unsafe { uc_http_preflight_media(cross_url.as_ptr(), hdrs_json.as_ptr(), ua.as_ptr()) };
    assert!(!raw_reply.is_null());
    // SAFETY: `raw_reply` is a valid NUL-terminated CString returned by `uc_http_preflight_media`
    let reply_str = unsafe { CStr::from_ptr(raw_reply) }
        .to_str()
        .expect("utf8")
        .to_owned();
    // SAFETY: `raw_reply` is freed exactly once
    unsafe { uc_http_free_cstr(raw_reply) };
    let reply_json: serde_json::Value = serde_json::from_str(&reply_str).expect("json");
    assert_eq!(reply_json["ok"], true);
    assert_eq!(
        reply_json["url"],
        format!("http://{target_addr}/cross-final")
    );
    assert_eq!(reply_json["headers"]["Referer"], "https://ex.com");
    assert_eq!(reply_json["headers"]["User-Agent"], "UniTest/1.0");
    assert!(reply_json["headers"].get("Authorization").is_none());
    assert!(reply_json["headers"].get("Proxy-Authorization").is_none());
    assert!(reply_json["headers"].get("Cookie").is_none());
    assert!(reply_json["headers"].get("Range").is_none());
    assert!(!srv.saw_auth_on_cross_origin.load(Ordering::SeqCst));

    let url_405 = CString::new(format!("http://{front_addr}/status-405")).expect("cstr");
    // SAFETY: valid CString and nulls for optional arguments
    let rep_405 =
        unsafe { uc_http_preflight_media(url_405.as_ptr(), std::ptr::null(), std::ptr::null()) };
    // SAFETY: `rep_405` is a valid CString returned by `uc_http_preflight_media`
    let json_405: serde_json::Value =
        serde_json::from_str(unsafe { CStr::from_ptr(rep_405) }.to_str().expect("utf8"))
            .expect("json");
    // SAFETY: freed once
    unsafe { uc_http_free_cstr(rep_405) };
    assert_eq!(json_405["ok"], true);

    for fail_target in [
        format!("http://{front_addr}/not-found"),
        format!("http://{front_addr}/redir-ssrf"),
        "http://169.254.169.254/latest".to_owned(),
    ] {
        let c_target = CString::new(fail_target).expect("cstr");
        // SAFETY: valid CString and nulls
        let rep = unsafe {
            uc_http_preflight_media(c_target.as_ptr(), std::ptr::null(), std::ptr::null())
        };
        // SAFETY: valid returned CString
        let parsed: serde_json::Value =
            serde_json::from_str(unsafe { CStr::from_ptr(rep) }.to_str().expect("utf8"))
                .expect("json");
        // SAFETY: freed once
        unsafe { uc_http_free_cstr(rep) };
        assert_eq!(parsed["ok"], false);
    }
    // SAFETY: null pointer is safe for `uc_http_free_cstr`
    unsafe { uc_http_free_cstr(std::ptr::null_mut()) };
}
