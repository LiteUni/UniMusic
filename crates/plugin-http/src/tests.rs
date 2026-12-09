use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine as _;
use plugin_types::HttpBatchRequest;
use tiny_http::{Header, Response, Server, StatusCode};

use crate::{FetchPool, check_url_allowed, execute_batch_request};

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

fn start_test_server() -> MockServer {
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
            let url = req.url().to_owned();
            if url == "/redir-local" {
                let resp = Response::from_string("moved")
                    .with_status_code(StatusCode(302))
                    .with_header(Header::from_bytes("Location", "/final?ok=1").expect("hdr"))
                    .with_header(Header::from_bytes("Set-Cookie", "a=1; Path=/").expect("hdr"))
                    .with_header(Header::from_bytes("Set-Cookie", "b=2; Path=/").expect("hdr"));
                let _ = req.respond(resp);
            } else if url == "/redir-evil" {
                let resp = Response::from_string("evil")
                    .with_status_code(StatusCode(302))
                    .with_header(
                        Header::from_bytes("Location", "http://evil.example.com/pwn").expect("hdr"),
                    );
                let _ = req.respond(resp);
            } else if let Some(tag) = url.strip_prefix("/echo/") {
                std::thread::sleep(Duration::from_millis(40));
                let _ = req.respond(Response::from_string(tag));
            } else {
                let _ = req.respond(Response::from_string("ok"));
            }
        }
    });

    MockServer {
        base_url,
        stop,
        handle: Some(handle),
    }
}

#[test]
fn check_url_allowed_matches_exact_and_wildcards() {
    let hosts = vec![
        "archive.org".to_owned(),
        "*.archive.org".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    assert!(check_url_allowed("https://archive.org/metadata/x", &hosts).is_ok());
    assert!(check_url_allowed("https://ia8001.archive.org/file.mp3", &hosts).is_ok());
    assert!(check_url_allowed("http://127.0.0.1:8080/api", &hosts).is_ok());
    assert!(check_url_allowed("http://[::1]:8080/api", &hosts).is_ok());

    let err = check_url_allowed("https://evil.com/steal", &hosts).expect_err("reject evil host");
    assert!(err.contains("not allowed"));
    assert!(check_url_allowed("file:///etc/passwd", &hosts).is_err());
}

#[test]
fn manual_redirects_preserve_headers_and_block_disallowed_targets() {
    let srv = start_test_server();
    let allowed = vec!["127.0.0.1".to_owned()];

    let no_redir = execute_batch_request(
        HttpBatchRequest {
            method: "GET".to_owned(),
            url: format!("{}/redir-local", srv.base_url),
            headers: HashMap::new(),
            body: None,
            body_base64: None,
            timeout_ms: None,
            follow_redirects: false,
        },
        Some(&allowed),
    );
    assert_eq!(no_redir.status, 302);
    assert_eq!(
        no_redir.headers.get("location").map(String::as_str),
        Some("/final?ok=1")
    );
    let cookies: Vec<&str> = no_redir
        .raw_headers
        .iter()
        .filter(|(k, _)| k == "set-cookie")
        .map(|(_, v)| v.as_str())
        .collect();
    assert_eq!(cookies, vec!["a=1; Path=/", "b=2; Path=/"]);

    let blocked_redir = execute_batch_request(
        HttpBatchRequest {
            method: "GET".to_owned(),
            url: format!("{}/redir-evil", srv.base_url),
            headers: HashMap::new(),
            body: None,
            body_base64: None,
            timeout_ms: None,
            follow_redirects: true,
        },
        Some(&allowed),
    );
    assert_eq!(blocked_redir.code.as_deref(), Some("ERR_HOST_NOT_ALLOWED"));
    assert!(
        blocked_redir
            .error
            .as_deref()
            .is_some_and(|e| e.contains("not allowed"))
    );
}

#[test]
fn execute_batch_runs_in_parallel_and_preserves_order() {
    let srv = start_test_server();
    let pool = FetchPool::new(4);
    let reqs = ["one", "two", "three", "four"]
        .into_iter()
        .map(|tag| HttpBatchRequest {
            method: "GET".to_owned(),
            url: format!("{}/echo/{tag}", srv.base_url),
            headers: HashMap::new(),
            body: None,
            body_base64: None,
            timeout_ms: None,
            follow_redirects: true,
        })
        .collect();
    let resps = pool.execute_batch(reqs, Some(vec!["127.0.0.1".to_owned()]));
    let decoded: Vec<String> = resps
        .into_iter()
        .map(|r| {
            assert_eq!(r.status, 200);
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&r.body_base64)
                .expect("b64");
            String::from_utf8(bytes).expect("utf8")
        })
        .collect();
    assert_eq!(decoded, vec!["one", "two", "three", "four"]);
}
