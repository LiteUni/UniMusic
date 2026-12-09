use std::collections::HashMap;
use std::time::Duration;

use plugin_js::{FetchPool, JsPlugin};

#[test]
fn rejects_plugin_without_platform() {
    let pool = FetchPool::new(1);
    let res = JsPlugin::load(
        "module.exports = { version: '1.0.0' };",
        HashMap::new(),
        pool,
    );
    assert!(res.is_err());
}

#[test]
fn returns_err_when_plugin_method_throws() {
    let pool = FetchPool::new(1);
    let plugin = JsPlugin::load(
        "module.exports = { platform: 'ErrTest', async search() { throw new Error('boom'); } };",
        HashMap::new(),
        pool,
    )
    .expect("load");
    let err = plugin
        .search("x", 1, "music")
        .expect_err("expected thrown error");
    assert!(err.contains("boom"), "unexpected error: {err}");
    assert!(!err.contains("<input>:"), "stack trace leaked: {err}");
}

#[test]
fn omits_stack_trace_from_rejected_axios_errors() {
    let pool = FetchPool::new(1);
    let plugin = JsPlugin::load(
        r#"
        const axios = require("axios");
        module.exports = {
            platform: "AxiosErrTest",
            async search() {
                throw new axios.AxiosError("io: Connection refused (os error 61)", "ERR_NETWORK");
            },
        };
        "#,
        HashMap::new(),
        pool,
    )
    .expect("load");
    let err = plugin
        .search("x", 1, "music")
        .expect_err("expected thrown error");
    assert_eq!(err, "io: Connection refused (os error 61)");
}

#[test]
fn enforces_timeout_on_hung_promise_and_infinite_loop() {
    let pool = FetchPool::new(1);
    let hung = JsPlugin::load_with_timeout(
        "module.exports = { platform: 'HangAsync', search() { return new Promise(() => {}); } };",
        HashMap::new(),
        pool.clone(),
        Duration::from_millis(120),
    )
    .expect("load hung");
    let err = hung
        .search("x", 1, "music")
        .expect_err("expected hung timeout error");
    assert!(err.contains("timed out"), "unexpected error: {err}");

    let spin = JsPlugin::load_with_timeout(
        "module.exports = { platform: 'SpinSync', search() { while (true) {} } };",
        HashMap::new(),
        pool,
        Duration::from_millis(120),
    )
    .expect("load spin");
    let err = spin
        .search("x", 1, "music")
        .expect_err("expected spin interrupt error");
    assert!(err.contains("interrupted"), "unexpected error: {err}");
}

#[test]
fn allows_top_level_const_shadowing_wrapper_params() {
    let pool = FetchPool::new(1);
    let src = r#"
const env = { custom: 1 };
const console = { log() {} };
const URL = "shadow";
undeclaredSloppy = 1;
module.exports = {
    platform: "ShadowTest",
    async search(query) {
        return {
            isEnd: true,
            data: [{ id: "1", title: `${query}-${env.custom}-${URL}-${undeclaredSloppy}`, artist: "A" }],
        };
    },
};
"#;
    let plugin = JsPlugin::load(src, HashMap::new(), pool).expect("load shadowed script");
    let res = plugin.search("ok", 1, "music").expect("search");
    assert_eq!(res.data[0]["title"], "ok-1-shadow-1");
}

#[test]
fn rejects_lx_music_script_with_clear_message() {
    let pool = FetchPool::new(1);
    let src = "const { EVENT_NAMES, request, on, send, utils, env } = globalThis.lx;";
    let Err(err) = JsPlugin::load(src, HashMap::new(), pool) else {
        panic!("expected LX script to be rejected");
    };
    assert!(
        err.contains("洛雪音乐（LX Music）"),
        "unexpected error: {err}"
    );
    assert!(err.contains("MusicFree"), "unexpected error: {err}");
}

#[test]
fn supports_buffer_pako_and_gb18030_text_decoder() {
    let pool = FetchPool::new(1);
    let src = r#"
const { Buffer: Buf } = require("buffer");
const pako = require("pako");
module.exports = {
    platform: "ProEnvTest",
    async getLyric() {
        const gbBytes = new Uint8Array([0xc7, 0xe7, 0xcc, 0xec]);
        const decodedGb = new TextDecoder("gb18030").decode(gbBytes);
        const deflated = pako.deflate(Buf.from("pako-ok", "utf8"));
        const inflated = Buf.from(pako.inflate(deflated)).toString("utf8");
        const u16 = Buffer.from([0x6d, 0x67]).toString("hex");
        const concat = Buffer.concat([Buffer.from("A"), Buffer.from("B")]).toString("utf8");
        return {
            rawLrc: `${decodedGb}|${inflated}|${u16}|${concat}`,
        };
    },
};
"#;
    let plugin = JsPlugin::load(src, HashMap::new(), pool).expect("load ProEnvTest");
    let lyric = plugin
        .get_lyric(&serde_json::json!({ "id": "1" }))
        .expect("get_lyric")
        .expect("lyric some");
    assert_eq!(lyric.raw_lrc.as_deref(), Some("晴天|pako-ok|6d67|AB"));
}

#[test]
fn supported_qualities_extracts_pro_ladder_and_falls_back_gracefully() {
    let pool = FetchPool::new(1);
    let src = r#"
module.exports = {
    platform: "QualityTest",
    supportedQualities: ["master", "128k", "flac", "320k"],
    async getMediaSource(item, quality) {
        if (item.rejectAbove320 && quality !== "320k" && quality !== "128k") {
            throw new Error(`quality unsupported: ${quality}`);
        }
        return { url: `http://example.com/${item.id}/${quality}.mp3`, quality };
    },
};
"#;
    let plugin = JsPlugin::load(src, HashMap::new(), pool).expect("load QualityTest");
    assert_eq!(
        plugin.meta().supported_qualities,
        vec!["128k", "320k", "flac", "master"]
    );

    let restricted = serde_json::json!({
        "id": "1",
        "qualities": { "128k": {}, "320k": {} },
    });
    let s1 = plugin
        .get_media_source(&restricted, "master")
        .expect("fallback via track qualities")
        .expect("source some");
    assert_eq!(s1.url, "http://example.com/1/320k.mp3");

    let capped = serde_json::json!({
        "id": "2",
        "rejectAbove320": true,
    });
    let s2 = plugin
        .get_media_source(&capped, "hires")
        .expect("fallback on thrown error")
        .expect("source some");
    assert_eq!(s2.url, "http://example.com/2/320k.mp3");
}
