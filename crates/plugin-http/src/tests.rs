use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine as _;
use plugin_types::HttpBatchRequest;
use tiny_http::{Header, Response, Server, StatusCode};

use crate::client::execute_batch_request_with_policy;
use crate::policy::validate_http_url_with_hosts;
use crate::{
    BatchBudget, FetchPool, FetchReply, FetchRequest, RequestCancelHandle, check_url_allowed,
    execute_batch_request, open_safe_get_cancellable, preflight_safe_get, validate_http_url,
};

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

#[test]
fn ssrf_blocks_private_metadata_obfuscated_and_strict_loopback_targets() {
    let blocked_always = [
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.1/",
        "http://172.16.0.1/",
        "http://192.168.1.1/",
        "http://100.64.0.1/",
        "http://0.0.0.0/",
        "http://127.0.0.2/",
        "http://[::ffff:127.0.0.1]/",
        "http://[::ffff:169.254.169.254]/",
        "http://[fe80::1]/",
        "http://[fc00::1]/",
        "http://[::]/",
        "http://localhost/",
        "http://localhost./",
        "http://printer.local/",
        "http://metadata.google.internal/",
        "ftp://example.com/file",
        "file:///etc/passwd",
        "https://archive.org@10.0.0.1/",
    ];
    for url in blocked_always {
        assert!(
            validate_http_url(url, true).is_err(),
            "expected SSRF target to be blocked: {url}"
        );
        assert!(
            validate_http_url_with_hosts(url, None, true).is_err(),
            "expected SSRF target to be blocked: {url}"
        );
        assert!(
            check_url_allowed(url, &["*".to_owned()]).is_err(),
            "expected wildcard allowlist not to bypass SSRF: {url}"
        );
    }

    assert!(validate_http_url("http://127.0.0.1:8080/ok", false).is_err());
    assert!(validate_http_url("http://[::1]:8080/ok", false).is_err());
    assert!(validate_http_url("http://127.0.0.1:8080/ok", true).is_ok());
    assert!(validate_http_url("https://93.184.216.34/ok", false).is_ok());
}

#[test]
fn rejects_oversized_content_length_and_enforces_timeout_on_stalled_server() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let addr = listener.local_addr().expect("local addr");
    let handle = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0_u8; 1024];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            if req.contains("GET /huge ") {
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\nConnection: close\r\n\r\n",
                );
            } else {
                std::thread::sleep(Duration::from_millis(400));
            }
        }
    });

    let huge_resp = execute_batch_request_with_policy(
        HttpBatchRequest {
            method: "GET".to_owned(),
            url: format!("http://{addr}/huge"),
            headers: HashMap::new(),
            body: None,
            body_base64: None,
            timeout_ms: Some(1_000),
            follow_redirects: false,
        },
        None,
        true,
    );
    assert_eq!(huge_resp.code.as_deref(), Some("ERR_BAD_RESPONSE"));

    let timeout_resp = execute_batch_request_with_policy(
        HttpBatchRequest {
            method: "GET".to_owned(),
            url: format!("http://{addr}/stall"),
            headers: HashMap::new(),
            body: None,
            body_base64: None,
            timeout_ms: Some(150),
            follow_redirects: false,
        },
        None,
        true,
    );
    assert_eq!(timeout_resp.code.as_deref(), Some("ECONNABORTED"));
    let _ = handle.join();
}

#[test]
fn rejects_multiple_location_headers_and_private_redirects() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let addr = listener.local_addr().expect("local addr");
    let handle = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0_u8; 1024];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            if req.contains("GET /multi-loc ") {
                let _ = stream.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: /a\r\nLocation: /b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            } else {
                let _ = stream.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        }
    });

    let multi = execute_batch_request_with_policy(
        HttpBatchRequest {
            method: "GET".to_owned(),
            url: format!("http://{addr}/multi-loc"),
            headers: HashMap::new(),
            body: None,
            body_base64: None,
            timeout_ms: Some(1_000),
            follow_redirects: true,
        },
        None,
        true,
    );
    assert_eq!(multi.code.as_deref(), Some("ERR_BAD_RESPONSE"));

    let redir_ssrf = execute_batch_request_with_policy(
        HttpBatchRequest {
            method: "GET".to_owned(),
            url: format!("http://{addr}/ssrf-redir"),
            headers: HashMap::new(),
            body: None,
            body_base64: None,
            timeout_ms: Some(1_000),
            follow_redirects: true,
        },
        None,
        true,
    );
    assert_eq!(redir_ssrf.code.as_deref(), Some("ERR_HOST_NOT_ALLOWED"));
    let _ = handle.join();
}

#[test]
fn cancel_handle_aborts_stalled_stream_and_fetch_encodes_chunked_base64() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let addr = listener.local_addr().expect("local addr");
    let srv_handle = std::thread::spawn(move || {
        if let Ok((mut s1, _)) = listener.accept() {
            let mut buf = [0_u8; 512];
            let _ = s1.read(&mut buf);
            let _ = s1.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\npart",
            );
            std::thread::sleep(Duration::from_millis(700));
        }
        if let Ok((mut s2, _)) = listener.accept() {
            let mut buf = [0_u8; 512];
            let _ = s2.read(&mut buf);
            let _ = s2.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            );
            let _ = s2.write_all(b"6\r\nhello \r\n5\r\nworld\r\n0\r\n\r\n");
        }
    });

    let cancel = Arc::new(RequestCancelHandle::new());
    let cancel_trigger = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        cancel_trigger.cancel();
    });

    let started = std::time::Instant::now();
    let (mut resp, _) = open_safe_get_cancellable(
        &format!("http://{addr}/stalled"),
        &[],
        Duration::from_secs(5),
        true,
        &cancel,
    )
    .expect("headers received before body stall");
    let mut body = Vec::new();
    let read_res = resp.body_mut().as_reader().read_to_end(&mut body);
    assert!(read_res.is_err());
    assert!(started.elapsed() < Duration::from_millis(500));

    let pool = FetchPool::new(1);
    let (tx, rx) = std::sync::mpsc::channel();
    pool.submit(
        42,
        FetchRequest {
            method: "GET".to_owned(),
            url: format!("http://{addr}/chunked"),
            headers: HashMap::new(),
            body: None,
            timeout_ms: Some(1_000),
        },
        move |reply| {
            let _ = tx.send(reply);
        },
    )
    .expect("submit fetch");
    let FetchReply::Done { req_id, response } = rx.recv().expect("fetch reply");
    assert_eq!(req_id, 42);
    assert_eq!(response.error, None);
    assert_eq!(response.body_base64, "aGVsbG8gd29ybGQ=");
    let _ = srv_handle.join();
}

fn batch_get(url: String, timeout_ms: Option<u64>) -> HttpBatchRequest {
    HttpBatchRequest {
        method: "GET".to_owned(),
        url,
        headers: HashMap::new(),
        body: None,
        body_base64: None,
        timeout_ms,
        follow_redirects: true,
    }
}

#[test]
fn batch_budget_enforces_shared_deadline_without_padding() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let addr = listener.local_addr().expect("local addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let handled = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handled_srv = Arc::clone(&handled);
    let _ = listener.set_nonblocking(true);

    let srv_handle = std::thread::spawn(move || {
        let mut children = Vec::new();
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let count = Arc::clone(&handled_srv);
                    children.push(std::thread::spawn(move || {
                        let mut buf = [0_u8; 512];
                        let _ = stream.read(&mut buf);
                        count.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(160));
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        );
                    }));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        for child in children {
            let _ = child.join();
        }
    });

    let pool = FetchPool::new(4);
    let reqs: Vec<HttpBatchRequest> = (0..12)
        .map(|i| batch_get(format!("http://{addr}/slow/{i}"), None))
        .collect();
    let started = std::time::Instant::now();
    let resps = pool
        .execute_batch_with_budget(
            reqs,
            Some(vec!["127.0.0.1".to_owned()]),
            BatchBudget {
                deadline: Some(started + Duration::from_millis(250)),
                max_output_bytes: None,
            },
        )
        .expect("deadline does not fail batch");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(380),
        "expected batch deadline near 250ms, took {elapsed:?}"
    );
    assert_eq!(resps.len(), 12);
    assert!(
        resps
            .iter()
            .filter(|r| r.code.as_deref() == Some("ECONNABORTED"))
            .count()
            >= 4
    );

    let sub100_start = std::time::Instant::now();
    let sub100 = pool
        .execute_batch_with_budget(
            vec![batch_get(format!("http://{addr}/sub100"), Some(30))],
            Some(vec!["127.0.0.1".to_owned()]),
            BatchBudget {
                deadline: Some(sub100_start + Duration::from_millis(30)),
                max_output_bytes: None,
            },
        )
        .expect("sub-100ms timeout returns error response");
    assert!(
        sub100_start.elapsed() < Duration::from_millis(90),
        "expected sub-100ms timeout without 100ms padding"
    );
    assert_eq!(sub100[0].code.as_deref(), Some("ECONNABORTED"));

    stop.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
}

#[test]
fn batch_budget_enforces_deadline_across_body_chunks_and_output_limit() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let addr = listener.local_addr().expect("local addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let _ = listener.set_nonblocking(true);

    let srv_handle = std::thread::spawn(move || {
        let mut children = Vec::new();
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    children.push(std::thread::spawn(move || {
                        let mut buf = [0_u8; 512];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        if req.contains("GET /dribble ") {
                            let _ = stream.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\nConnection: close\r\n\r\n",
                            );
                            for _ in 0..10 {
                                if stream.write_all(b"12345").is_err() {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(25));
                            }
                        } else {
                            let body = vec![b'A'; 32 * 1024];
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(&body);
                        }
                    }));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        for child in children {
            let _ = child.join();
        }
    });

    let pool = FetchPool::new(2);
    let started = std::time::Instant::now();
    let dribble = pool
        .execute_batch_with_budget(
            vec![batch_get(format!("http://{addr}/dribble"), None)],
            Some(vec!["127.0.0.1".to_owned()]),
            BatchBudget {
                deadline: Some(started + Duration::from_millis(80)),
                max_output_bytes: None,
            },
        )
        .expect("dribble timeout returns response");
    assert_eq!(dribble[0].code.as_deref(), Some("ECONNABORTED"));
    assert!(started.elapsed() < Duration::from_millis(200));

    let big_reqs = vec![
        batch_get(format!("http://{addr}/big/1"), None),
        batch_get(format!("http://{addr}/big/2"), None),
    ];
    let err = pool
        .execute_batch_with_budget(
            big_reqs,
            Some(vec!["127.0.0.1".to_owned()]),
            BatchBudget {
                deadline: None,
                max_output_bytes: Some(24 * 1024),
            },
        )
        .expect_err("cumulative output exceeding max_output_bytes must fail early");
    assert!(err.contains("exceeds maximum size"));

    stop.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
}

#[test]
fn preflight_safe_get_validates_status_range_redirects_and_closes_body() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let addr = listener.local_addr().expect("local addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let _ = listener.set_nonblocking(true);

    let srv_handle = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut buf = [0_u8; 1024];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let has_range = req
                        .lines()
                        .any(|l| l.eq_ignore_ascii_case("range: bytes=0-0"));
                    if req.contains("GET /redir-ok ") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 302 Found\r\nLocation: /audio.mp3\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else if req.contains("GET /redir-ssrf ") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else if req.contains("GET /status-416 ") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else if req.contains("GET /status-404 ") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else if has_range {
                        let _ = stream.write_all(
                            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/100\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx",
                        );
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let res = preflight_safe_get(
        &format!("http://{addr}/redir-ok"),
        &[("Authorization", "Bearer tok"), ("Referer", "https://ex")],
        Duration::from_secs(2),
        true,
    )
    .expect("same-origin redirect to 206 must succeed");
    assert_eq!(res.url, format!("http://{addr}/audio.mp3"));
    assert_eq!(
        res.headers.get("Authorization").map(String::as_str),
        Some("Bearer tok")
    );
    assert_eq!(
        res.headers.get("Referer").map(String::as_str),
        Some("https://ex")
    );

    assert!(
        preflight_safe_get(
            &format!("http://{addr}/status-416"),
            &[],
            Duration::from_secs(2),
            true,
        )
        .is_ok()
    );
    assert!(
        preflight_safe_get(
            &format!("http://{addr}/status-404"),
            &[],
            Duration::from_secs(2),
            true,
        )
        .is_err()
    );
    assert!(
        preflight_safe_get(
            &format!("http://{addr}/redir-ssrf"),
            &[],
            Duration::from_secs(2),
            true,
        )
        .is_err()
    );

    stop.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
}
