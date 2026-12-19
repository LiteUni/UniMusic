use std::ffi::{CStr, CString, c_char};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tiny_http::{Header, Response, Server};
use unimusic_core::{
    PostFn, uc_init, uc_plugin_install, uc_plugin_remove, uc_plugin_set_variables, uc_plugins_list,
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
