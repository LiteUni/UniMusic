use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use plugin_js::{FetchPool, JsHost};
use tiny_http::{Header, Response, Server};

const MOCK_SOURCE: &str = include_str!("fixtures/mock-source.js");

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
            let url = req.url().to_owned();
            let token_hdr = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("x-token"))
                .map_or_default(|h| h.value.as_str().to_owned());

            let body = if url.starts_with("/search?") {
                assert_eq!(token_hdr, "secret-42");
                assert!(url.contains("q=hello") || url.contains("q=list"));
                r#"{"html":"<div class='song-title'>Rock &amp; Roll</div>"}"#.to_owned()
            } else if url.starts_with("/chain?") {
                let chain_step = url
                    .split("step=")
                    .nth(1)
                    .and_then(|s| s.split('&').next())
                    .unwrap_or("unknown");
                serde_json::json!({ "step": chain_step }).to_string()
            } else if url.starts_with("/source?") {
                serde_json::json!({
                    "url": format!("http://{addr}/audio/42.mp3"),
                })
                .to_string()
            } else if url == "/lyric/42" {
                r#"{"lrc":"[00:01.00]Line One","trans":"[00:01.00]第一行"}"#.to_owned()
            } else {
                r#"{"error":"not found"}"#.to_owned()
            };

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

#[test]
fn mock_source_runs_full_musicfree_contract() {
    let srv = start_mock_server();
    let pool = FetchPool::new(4);
    let mut vars = HashMap::new();
    vars.insert("apiBase".to_owned(), srv.base_url.clone());
    vars.insert("token".to_owned(), "secret-42".to_owned());

    let plugin = JsHost::spawn(pool)
        .load(MOCK_SOURCE, &vars)
        .expect("load mock-source");
    let meta = plugin.meta();
    assert_eq!(meta.platform, "MockSource");
    assert_eq!(meta.version.as_deref(), Some("1.2.3"));
    assert!(meta.supported_methods.contains(&"search".to_owned()));
    assert!(
        meta.supported_methods
            .contains(&"getPlaylistInfo".to_owned())
    );

    let search = plugin.search("hello", 1, "music").expect("search");
    assert!(search.is_end);
    assert_eq!(search.data.len(), 1);
    let item = &search.data[0];
    assert_eq!(item["platform"], "MockSource");
    assert_eq!(item["id"], "42");
    assert_eq!(item["title"], "Rock & Roll");
    assert_eq!(item["album"], "2026/06/04");
    assert_eq!(item["bigId"], "9007199254740994");
    assert_eq!(item["sig"], "5d673053def9e26b8ab04ed35314fc1a");

    let source = plugin
        .get_media_source(item, "high")
        .expect("get_media_source")
        .expect("source some");
    assert_eq!(source.url, format!("{}/audio/42.mp3", srv.base_url));
    assert_eq!(source.quality.as_deref(), Some("flac"));
    assert_eq!(
        source.headers.get("Referer").map(String::as_str),
        Some(srv.base_url.as_str())
    );

    let lyric = plugin
        .get_lyric(item)
        .expect("get_lyric")
        .expect("lyric some");
    assert_eq!(lyric.raw_lrc.as_deref(), Some("[00:01.00]Line One"));
    assert_eq!(lyric.translation.as_deref(), Some("[00:01.00]第一行"));

    let sheet_search = plugin.search("list", 1, "playlist").expect("sheet search");
    assert_eq!(sheet_search.data[0]["receivedType"], "sheet");

    let playlist_info = plugin
        .call_raw("getPlaylistInfo", serde_json::json!([{ "id": "p1" }, 2]))
        .expect("getPlaylistInfo fallback");
    assert_eq!(playlist_info["playlistItem"]["platform"], "MockSource");
    assert_eq!(playlist_info["musicList"][0]["id"], "99");
    assert_eq!(playlist_info["musicList"][0]["title"], "Sheet Track 2");
}

#[test]
fn supports_chained_and_parallel_axios_requests() {
    let srv = start_mock_server();
    let base_url = &srv.base_url;
    let pool = FetchPool::new(4);
    let src = format!(
        r#"
const axios = require("axios");
module.exports = {{
    platform: "ChainTest",
    async search(query) {{
        const first = await axios.get("{base_url}/chain?step=first&q=" + encodeURIComponent(query));
        const pair = await Promise.all([
            axios.get("{base_url}/chain?step=p1").then(async (r) => {{
                const nested = await axios.get("{base_url}/chain?step=nested");
                return r.data.step + ":" + nested.data.step;
            }}),
            axios.get("{base_url}/chain?step=p2").then((r) => r.data.step),
        ]);
        const last = await axios.get("{base_url}/chain?step=last");
        return {{
            isEnd: true,
            data: [{{
                id: "1",
                title: `${{first.data.step}}|${{pair.join(",")}}|${{last.data.step}}`,
                artist: "Tester",
            }}],
        }};
    }},
}};
"#
    );

    let plugin = JsHost::spawn(pool)
        .load(&src, &HashMap::new())
        .expect("load ChainTest");
    let res = plugin.search("test", 1, "music").expect("chained search");
    assert_eq!(res.data.len(), 1);
    assert_eq!(res.data[0]["title"], "first|p1:nested,p2|last");
}

#[test]
fn supports_esm_default_wrappers_and_nested_axios_create() {
    let srv = start_mock_server();
    let base_url = &srv.base_url;
    let pool = FetchPool::new(2);
    let src = format!(
        r#"
const axios = require("axios");
const he = require("he");
const cheerio = require("cheerio");
const pako = require("pako");
const buf = require("buffer");
module.exports = {{
    platform: "CompatTest",
    async search(query) {{
        const nestedClient = axios.create({{ baseURL: "{base_url}" }}).create({{ headers: {{ "x-token": "secret-42" }} }});
        const resp = await nestedClient.get("/search", {{ params: {{ q: query }} }});
        const $ = cheerio.default.load(resp.data.html);
        const decoded = he.default.decode($(".song-title").text().trim());
        const compressed = pako.default.deflate(buf.default.Buffer.from(decoded, "utf8"));
        const restored = buf.default.Buffer.from(pako.inflate(compressed)).toString("utf8");
        return {{
            isEnd: true,
            data: [{{ id: "1", title: restored, artist: "Tester" }}],
        }};
    }},
}};
"#
    );

    let plugin = JsHost::spawn(pool)
        .load(&src, &HashMap::new())
        .expect("load CompatTest");
    let res = plugin.search("hello", 1, "music").expect("compat search");
    assert_eq!(res.data.len(), 1);
    assert_eq!(res.data[0]["title"], "Rock & Roll");
}
