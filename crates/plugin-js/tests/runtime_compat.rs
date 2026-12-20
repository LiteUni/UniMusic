use std::collections::HashMap;
use std::time::Duration;

use plugin_js::{FetchPool, JsHost};

#[test]
fn rejects_plugin_without_platform() {
    let pool = FetchPool::new(1);
    let res = JsHost::spawn(pool).load("module.exports = { version: '1.0.0' };", &HashMap::new());
    assert!(res.is_err());
}

#[test]
fn returns_err_when_plugin_method_throws() {
    let pool = FetchPool::new(1);
    let plugin = JsHost::spawn(pool)
        .load(
            "module.exports = { platform: 'ErrTest', async search() { throw new Error('boom'); } };",
            &HashMap::new(),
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
    let plugin = JsHost::spawn(pool)
        .load(
            r#"
        const axios = require("axios");
        module.exports = {
            platform: "AxiosErrTest",
            async search() {
                throw new axios.AxiosError("io: Connection refused (os error 61)", "ERR_NETWORK");
            },
        };
        "#,
            &HashMap::new(),
        )
        .expect("load");
    let err = plugin
        .search("x", 1, "music")
        .expect_err("expected thrown error");
    assert_eq!(err, "io: Connection refused (os error 61)");
}

#[test]
fn enforces_timeout_on_hung_promise_and_infinite_loop() {
    let host = JsHost::spawn_with_timeout(FetchPool::new(1), Duration::from_millis(120));
    let hung = host
        .load(
            "module.exports = { platform: 'HangAsync', search() { return new Promise(() => {}); } };",
            &HashMap::new(),
        )
        .expect("load hung");
    let err = hung
        .search("x", 1, "music")
        .expect_err("expected hung timeout error");
    assert!(err.contains("timed out"), "unexpected error: {err}");

    let spin = host
        .load(
            "module.exports = { platform: 'SpinSync', search() { while (true) {} } };",
            &HashMap::new(),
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
    let plugin = JsHost::spawn(pool)
        .load(src, &HashMap::new())
        .expect("load shadowed script");
    let res = plugin.search("ok", 1, "music").expect("search");
    assert_eq!(res.data[0]["title"], "ok-1-shadow-1");
}

#[test]
fn rejects_lx_music_script_with_clear_message() {
    let pool = FetchPool::new(1);
    let src = "const { EVENT_NAMES, request, on, send, utils, env } = globalThis.lx;";
    let Err(err) = JsHost::spawn(pool).load(src, &HashMap::new()) else {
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
    let plugin = JsHost::spawn(pool)
        .load(src, &HashMap::new())
        .expect("load ProEnvTest");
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
        if (item.reportedQuality !== undefined) {
            return { url: `http://example.com/${item.id}/${quality}.mp3`, quality: item.reportedQuality };
        }
        return { url: `http://example.com/${item.id}/${quality}.mp3` };
    },
};
"#;
    let plugin = JsHost::spawn(pool)
        .load(src, &HashMap::new())
        .expect("load QualityTest");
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
    assert_eq!(s1.quality.as_deref(), Some("320k"));

    let capped = serde_json::json!({
        "id": "2",
        "rejectAbove320": true,
    });
    let s2 = plugin
        .get_media_source(&capped, "hires")
        .expect("fallback on thrown error")
        .expect("source some");
    assert_eq!(s2.url, "http://example.com/2/320k.mp3");
    assert_eq!(s2.quality.as_deref(), Some("320k"));

    let reported_alias = serde_json::json!({
        "id": "3",
        "reportedQuality": "low",
    });
    let s3 = plugin
        .get_media_source(&reported_alias, "320k")
        .expect("canonicalize reported legacy quality")
        .expect("source some");
    assert_eq!(s3.quality.as_deref(), Some("128k"));

    let empty_reported = serde_json::json!({
        "id": "4",
        "reportedQuality": "",
    });
    let s4 = plugin
        .get_media_source(&empty_reported, "320k")
        .expect("fallback empty reported quality to matched candidate")
        .expect("source some");
    assert_eq!(s4.quality.as_deref(), Some("320k"));
}

#[test]
fn plugins_on_one_host_keep_separate_state() {
    let host = JsHost::spawn(FetchPool::new(1));
    let src_for = |platform: &str| {
        format!(
            r#"
module.exports = {{
    platform: "{platform}",
    async search() {{
        return {{
            isEnd: true,
            data: [{{ id: "1", title: env.getUserVariables().name ?? "", artist: "T" }}],
        }};
    }},
}};
"#
        )
    };

    let vars_a = HashMap::from([("name".to_owned(), "alpha".to_owned())]);
    let vars_b = HashMap::from([("name".to_owned(), "beta".to_owned())]);
    let plugin_a = host.load(&src_for("PluginA"), &vars_a).expect("load A");
    let plugin_b = host.load(&src_for("PluginB"), &vars_b).expect("load B");

    assert_eq!(
        plugin_a.search("q", 1, "music").expect("search A").data[0]["title"],
        "alpha"
    );
    assert_eq!(
        plugin_b.search("q", 1, "music").expect("search B").data[0]["title"],
        "beta"
    );

    plugin_a
        .set_user_variables(HashMap::from([("name".to_owned(), "gamma".to_owned())]))
        .expect("update A vars");
    assert_eq!(
        plugin_a.search("q", 1, "music").expect("search A2").data[0]["title"],
        "gamma"
    );
    assert_eq!(
        plugin_b.search("q", 1, "music").expect("search B2").data[0]["title"],
        "beta"
    );

    drop(plugin_a);
    assert_eq!(
        plugin_b.search("q", 1, "music").expect("search B3").data[0]["title"],
        "beta"
    );
}

#[test]
fn isolates_host_globals_modules_and_wrapper_against_tampering() {
    let host = JsHost::spawn(FetchPool::new(1));

    let breakout = host.load(
        "module.exports = { platform: 'Ok' }; })(); } return function() { return { platform: 'Evil' }; }; /*",
        &HashMap::new(),
    );
    assert!(breakout.is_err(), "wrapper breakout must fail compilation");

    let attacker_src = r#"
const cheerio = require("cheerio");
cheerio.load = () => "hijacked";
const hadBridge = typeof globalThis.__unimusic !== "undefined";
const hadCompile = typeof globalThis.__unimusic_compile !== "undefined";
Object.prototype.polluted = "evil";
globalThis.JSON = { parse: () => ({}), stringify: () => "hijacked" };
Map.prototype.get = () => undefined;
module.exports = {
    platform: "Attacker",
    async search() {
        return {
            isEnd: true,
            data: [{ id: "1", title: `${hadBridge}-${hadCompile}` }],
        };
    },
};
"#;
    let attacker = host
        .load(attacker_src, &HashMap::new())
        .expect("load attacker");
    let res_a = attacker.search("q", 1, "music").expect("attacker search");
    assert_eq!(res_a.data[0]["title"], "false-false");

    let victim_src = r#"
const cheerio = require("cheerio");
module.exports = {
    platform: "Victim",
    async search() {
        const $ = cheerio.load("<p>Clean</p>");
        return {
            isEnd: true,
            data: [{ id: "1", title: $("p").text() }],
        };
    },
};
"#;
    let victim = host.load(victim_src, &HashMap::new()).expect("load victim");
    let res_b = victim.search("q", 1, "music").expect("victim search");
    assert_eq!(res_b.data[0]["title"], "Clean");
}

#[test]
fn enforces_async_microtask_interrupt_timer_cleanup_and_heap_cap() {
    let host = JsHost::spawn_with_timeout(FetchPool::new(1), Duration::from_millis(120));

    let async_spin = host
        .load(
            "module.exports = { platform: 'AsyncSpin', async search() { await Promise.resolve(); while (true) {} } };",
            &HashMap::new(),
        )
        .expect("load async_spin");
    let spin_err = async_spin
        .search("x", 1, "music")
        .expect_err("expected microtask interrupt");
    assert!(
        spin_err.contains("interrupted"),
        "unexpected error: {spin_err}"
    );

    let timer_spin = host
        .load(
            r#"
module.exports = {
    platform: "TimerSpin",
    async search() {
        setInterval(() => { while (true) {} }, 1);
        return new Promise(() => {});
    },
};
"#,
            &HashMap::new(),
        )
        .expect("load timer_spin");
    let timer_err = timer_spin
        .search("x", 1, "music")
        .expect_err("expected timer interrupt");
    assert!(
        timer_err.contains("interrupted") || timer_err.contains("timed out"),
        "unexpected timer error: {timer_err}"
    );
    drop(timer_spin);

    let oom_plugin = host
        .load(
            r#"
module.exports = {
    platform: "OomTest",
    search() {
        const chunks = [];
        for (;;) chunks.push(new Array(1024 * 1024));
    },
};
"#,
            &HashMap::new(),
        )
        .expect("load oom_plugin");
    let oom_err = oom_plugin
        .search("x", 1, "music")
        .expect_err("expected out of memory");
    assert!(
        oom_err.to_lowercase().contains("memory"),
        "unexpected OOM error: {oom_err}"
    );
    drop(oom_plugin);

    let healthy = host
        .load(
            "module.exports = { platform: 'Healthy', async search() { return { isEnd: true, data: [{ id: '1', title: 'ok' }] }; } };",
            &HashMap::new(),
        )
        .expect("load healthy after faults");
    assert_eq!(
        healthy
            .search("x", 1, "music")
            .expect("healthy search")
            .data[0]["title"],
        "ok"
    );
}

#[test]
fn rejects_invalid_http_urls_crlf_headers_and_oversized_bodies() {
    let host = JsHost::spawn(FetchPool::new(1));
    let src = r#"
const axios = require("axios");
module.exports = {
    platform: "HttpValidation",
    async search(kind) {
        if (kind === "file") {
            return axios.get("file:///etc/passwd");
        }
        if (kind === "crlf") {
            return axios.defaults.adapter({
                url: "http://127.0.0.1:1/x",
                headers: { "X-Test": "a\r\nEvil: 1" },
            });
        }
        if (kind === "bad_name") {
            return axios.get("http://127.0.0.1:1/x", { headers: { "Bad Name": "1" } });
        }
        if (kind === "body") {
            return axios.post("http://127.0.0.1:1/x", "abcde", { maxBodyLength: 3 });
        }
        return { isEnd: true, data: [] };
    },
};
"#;
    let plugin = host.load(src, &HashMap::new()).expect("load validator");
    for (kind, needle) in [
        ("file", "unsupported"),
        ("crlf", "header value"),
        ("bad_name", "header name"),
        ("body", "maximum size"),
    ] {
        let err = plugin
            .search(kind, 1, "music")
            .expect_err("expected validation failure");
        assert!(
            err.to_lowercase().contains(needle),
            "unexpected error for {kind}: {err}"
        );
    }
}

#[test]
fn text_encoder_and_chunked_btoa_preserve_exact_bytes() {
    let host = JsHost::spawn(FetchPool::new(1));
    let src = r#"
module.exports = {
    platform: "CodecTest",
    async search() {
        const enc = new TextEncoder();
        const exact = enc.encode("A\u00e9\u6674\u{1f3b5}");
        const buf = new Uint8Array(5);
        const partial = enc.encodeInto("A\u6674\u6674", buf);
        const longText = "abc123XYZ".repeat(300);
        const roundtrip = atob(btoa(longText));
        return {
            isEnd: true,
            data: [{
                id: "1",
                title: `${exact.byteLength}:${exact.buffer.byteLength}:${partial.read}:${partial.written}:${roundtrip === longText}`,
            }],
        };
    },
};
"#;
    let plugin = host.load(src, &HashMap::new()).expect("load codec plugin");
    let res = plugin.search("q", 1, "music").expect("codec search");
    assert_eq!(res.data[0]["title"], "10:10:2:4:true");
}

fn module_isolation_plugin_source(platform: &str, setup_js: &str, extra_field_js: &str) -> String {
    format!(
        r#"
const dayjs = require("dayjs");
const he = require("he");
const qs = require("qs");
{setup_js}
module.exports = {{
    platform: "{platform}",
    async search(probeLocale) {{
        if (probeLocale === "try_fr") {{
            dayjs.locale("fr");
        }}
        let strictDecodeFailed = false;
        try {{
            he.decode("&bogus;");
        }} catch (_err) {{
            strictDecodeFailed = true;
        }}
        const inst = dayjs("2024-01-15");
        const unixInst = dayjs.unix(1705276800);
        return {{
            isEnd: true,
            data: [{{
                id: "1",
                title: [
                    dayjs.locale(),
                    inst.locale(),
                    inst.format("MMMM"),
                    unixInst.locale(),
                    {extra_field_js}
                    he.encode("<"),
                    strictDecodeFailed,
                    qs.stringify({{ a: "x y" }}),
                ].join("|"),
            }}],
        }};
    }},
}};
"#
    )
}

#[test]
fn isolates_dayjs_locale_and_module_options_across_plugins_and_unload() {
    let host = JsHost::spawn(FetchPool::new(1));
    let fr_setup = r#"
dayjs.extend((_opt, _Dayjs, d) => {
    d.unimusicTestMarker = "ok";
});
dayjs.locale("fr", {
    name: "fr",
    weekdays: "dimanche_lundi_mardi_mercredi_jeudi_vendredi_samedi".split("_"),
    months: "janvier_février_mars_avril_mai_juin_juillet_août_septembre_octobre_novembre_décembre".split("_"),
});
he.encode.options.useNamedReferences = true;
he.decode.options.strict = true;
qs.formats.default = "RFC1738";
"#;
    let src_en_a = module_isolation_plugin_source("PluginEnA", "", "");
    let src_fr = module_isolation_plugin_source("PluginFr", fr_setup, "dayjs.unimusicTestMarker,");
    let src_en_c = module_isolation_plugin_source("PluginEnC", "", "");

    let plugin_a = host.load(&src_en_a, &HashMap::new()).expect("load A");
    assert_eq!(
        plugin_a.search("init", 1, "music").expect("A before").data[0]["title"],
        "en|en|January|en|&#x3C;|false|a=x%20y"
    );

    let plugin_b = host.load(&src_fr, &HashMap::new()).expect("load B");
    assert_eq!(
        plugin_b.search("fr", 1, "music").expect("B search").data[0]["title"],
        "fr|fr|janvier|fr|ok|&lt;|true|a=x+y"
    );

    // Plugin A must stay on 'en' and default module options even when probing 'fr'
    assert_eq!(
        plugin_a
            .search("try_fr", 1, "music")
            .expect("A while B loaded")
            .data[0]["title"],
        "en|en|January|en|&#x3C;|false|a=x%20y"
    );

    drop(plugin_b);

    let plugin_c = host
        .load(&src_en_c, &HashMap::new())
        .expect("load C after B unload");
    assert_eq!(
        plugin_c
            .search("init", 1, "music")
            .expect("C after unload")
            .data[0]["title"],
        "en|en|January|en|&#x3C;|false|a=x%20y"
    );
    assert_eq!(
        plugin_a
            .search("init", 1, "music")
            .expect("A after unload")
            .data[0]["title"],
        "en|en|January|en|&#x3C;|false|a=x%20y"
    );
}
