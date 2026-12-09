use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

pub(crate) struct MockSubServer {
    pub(crate) base_url: String,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) phase: Arc<AtomicUsize>,
    pub(crate) audio_hits: Arc<AtomicUsize>,
    pub(crate) handle: Option<std::thread::JoinHandle<()>>,
}

impl MockSubServer {
    pub(crate) fn start() -> Self {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind tiny_http");
        let addr = server.server_addr().to_ip().expect("ip addr");
        let base_url = format!("http://{addr}");
        let stop = Arc::new(AtomicBool::new(false));
        let phase = Arc::new(AtomicUsize::new(1));
        let audio_hits = Arc::new(AtomicUsize::new(0));
        let stop_flag = Arc::clone(&stop);
        let phase_ref = Arc::clone(&phase);
        let audio_hits_ref = Arc::clone(&audio_hits);
        let base_clone = base_url.clone();

        let handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                let Ok(Some(req)) = server.recv_timeout(Duration::from_millis(50)) else {
                    continue;
                };
                let url = req.url().to_owned();
                let cur = phase_ref.load(Ordering::SeqCst);
                let (ctype, body) = if url.starts_with("/mf.json") {
                    let json = if cur == 1 {
                        serde_json::json!({
                            "plugins": [
                                { "name": "PluginA", "url": format!("{base_clone}/a.js?rev=1"), "version": "1.0.0" },
                                { "name": "PluginB", "url": format!("{base_clone}/b.js"), "version": "1.0.0" },
                            ]
                        })
                    } else {
                        serde_json::json!({
                            "plugins": [
                                { "name": "PluginA", "url": format!("{base_clone}/a.js?rev=2"), "version": "2.0.0" },
                                { "name": "PluginB", "url": format!("{base_clone}/b.js"), "version": "2.0.0" },
                                { "name": "PluginC", "url": format!("{base_clone}/c.js"), "version": "1.0.0" },
                            ]
                        })
                    };
                    ("application/json", json.to_string())
                } else if url.starts_with("/a.js") {
                    let ver = if url.contains("rev=2") || cur >= 2 {
                        "2.0.0"
                    } else {
                        "1.0.0"
                    };
                    let js = format!(
                        "module.exports = {{ platform: 'PluginA', version: '{ver}', supportedQualities: ['128k', '320k', 'master'], userVariables: [{{ key: 'key', name: 'Key' }}], async search(q) {{ return {{ isEnd: true, data: [{{ id: '1', title: q + '-' + (env.userVariables.key || '') + '-{ver}', artist: 'A' }}] }}; }} }};"
                    );
                    ("application/javascript", js)
                } else if url.starts_with("/b.js") {
                    let ver = if cur >= 2 { "2.0.0" } else { "1.0.0" };
                    (
                        "application/javascript",
                        format!(
                            "module.exports = {{ platform: 'PluginB', version: '{ver}', srcUrl: '{base_clone}/b.js' }};"
                        ),
                    )
                } else if url.starts_with("/c.js") {
                    (
                        "application/javascript",
                        "module.exports = { platform: 'PluginC', version: '1.0.0' };".to_owned(),
                    )
                } else if url.starts_with("/audio/1") {
                    audio_hits_ref.fetch_add(1, Ordering::SeqCst);
                    ("audio/flac", "FAKE_FLAC_BYTES".to_owned())
                } else if url.starts_with("/audio/a") {
                    audio_hits_ref.fetch_add(1, Ordering::SeqCst);
                    ("audio/mpeg", "A".repeat(64))
                } else if url.starts_with("/audio/b") {
                    audio_hits_ref.fetch_add(1, Ordering::SeqCst);
                    ("audio/mpeg", "B".repeat(64))
                } else if url.starts_with("/audio/c") {
                    audio_hits_ref.fetch_add(1, Ordering::SeqCst);
                    ("audio/mpeg", "C".repeat(64))
                } else if url.starts_with("/audio/html") {
                    audio_hits_ref.fetch_add(1, Ordering::SeqCst);
                    ("text/html", "<html>not audio</html>".to_owned())
                } else if url.starts_with("/html") {
                    (
                        "text/html",
                        "<!DOCTYPE html><html><body>not a plugin</body></html>".to_owned(),
                    )
                } else if url.starts_with("/bad.json") {
                    ("application/json", r#"{"unexpected":true}"#.to_owned())
                } else {
                    ("text/plain", String::new())
                };
                let resp = tiny_http::Response::from_string(body).with_header(
                    tiny_http::Header::from_bytes("Content-Type", ctype).expect("header"),
                );
                let _ = req.respond(resp);
            }
        });

        Self {
            base_url,
            stop,
            phase,
            audio_hits,
            handle: Some(handle),
        }
    }
}

impl Drop for MockSubServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
