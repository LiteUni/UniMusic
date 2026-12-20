mod mock_server;
mod playback;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use mock_server::MockSubServer;

use crate::net::normalize_http_url;
use crate::registry::Core;
use crate::storage::{read_manifest, sanitize_filename};

pub(super) struct TempDir(pub(super) PathBuf);

impl TempDir {
    pub(super) fn new(tag: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("unimusic-{tag}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sanitize_filename_preserves_ascii_and_disambiguates_unicode() {
    assert_eq!(sanitize_filename("MockSource"), "MockSource");
    assert_eq!(sanitize_filename("my_source-1"), "my_source-1");
    assert_ne!(
        sanitize_filename("测试音源甲"),
        sanitize_filename("测试音源乙")
    );
    let long_a = format!("{}甲", "音源".repeat(20));
    let long_b = format!("{}乙", "音源".repeat(20));
    assert_ne!(sanitize_filename(&long_a), sanitize_filename(&long_b));
}

#[test]
fn normalize_http_url_strips_newlines_and_encodes_spaces_and_utf8() {
    assert_eq!(
        normalize_http_url("https://example.com/\r\n音源 春·清明.js?v=1"),
        "https://example.com/%E9%9F%B3%E6%BA%90%20%E6%98%A5%C2%B7%E6%B8%85%E6%98%8E.js?v=1"
    );
    assert_eq!(
        normalize_http_url("https://example.com/%E9%9F%B3%E6%BA%90/a.js"),
        "https://example.com/%E9%9F%B3%E6%BA%90/a.js"
    );
}

#[test]
fn installs_two_unicode_plugins_without_overwriting() {
    let dir = TempDir::new("unicode-install");
    let core = Core::open(&dir.0);

    let src_a = dir.0.join("src_a.js");
    let src_b = dir.0.join("src_b.js");
    fs::write(
        &src_a,
        "module.exports = { platform: '测试音源甲', version: '1.0.0' };",
    )
    .expect("write a");
    fs::write(
        &src_b,
        "module.exports = { platform: '测试音源乙', version: '2.0.0' };",
    )
    .expect("write b");

    core.install(src_a.to_str().expect("utf8 path"))
        .expect("install a");
    let items = core
        .install(src_b.to_str().expect("utf8 path"))
        .expect("install b");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].platform, "测试音源甲");
    assert_eq!(items[1].platform, "测试音源乙");

    let persisted = read_manifest(&core.plugins_dir);
    assert_eq!(persisted.len(), 2);
    assert_ne!(persisted[0].file, persisted[1].file);
}

#[test]
fn subscription_management_reordering_and_legacy_migration() {
    let srv = MockSubServer::start();
    let dir = TempDir::new("sub-update");

    // Pre-seed legacy Vec<String> subscriptions.json before opening Core
    let legacy_dir = dir.0.join("plugins");
    fs::create_dir_all(&legacy_dir).expect("mkdir plugins");
    let legacy_url = format!("{}/mf.json", srv.base_url);
    fs::write(
        legacy_dir.join("subscriptions.json"),
        serde_json::to_string(&vec![&legacy_url]).expect("json"),
    )
    .expect("write legacy subs");

    let core = Core::open(&dir.0);
    let migrated = core.list_subscriptions();
    assert_eq!(migrated.len(), 1);
    assert_eq!(migrated[0].url, legacy_url);

    let install_json_err = core
        .install(&format!("{}/mf.json", srv.base_url))
        .err()
        .expect("install should reject subscription json");
    assert!(
        install_json_err.contains("订阅管理"),
        "unexpected: {install_json_err}"
    );

    let added = core
        .add_subscription("MyFeed", &format!("{}/mf.json", srv.base_url))
        .expect("add subscription");
    assert_eq!(added.subscriptions.len(), 1);
    assert_eq!(added.subscriptions[0].name, "MyFeed");
    assert_eq!(added.plugins.len(), 2);
    assert!(added.plugins.iter().all(|p| p.updatable && p.enabled));

    core.set_variables("PluginA", r#"{"key":"secret"}"#)
        .expect("set vars");
    core.set_preferred_quality("PluginA", "master")
        .expect("set quality");
    core.set_enabled("PluginB", false).expect("disable PluginB");

    srv.phase.store(2, Ordering::SeqCst);

    let after_single = core.update_plugin("PluginA").expect("update PluginA");
    let plugin_a = after_single
        .iter()
        .find(|p| p.platform == "PluginA")
        .expect("PluginA present");
    assert_eq!(plugin_a.version.as_deref(), Some("2.0.0"));
    assert_eq!(plugin_a.supported_qualities, vec!["128k", "320k", "master"]);
    assert_eq!(plugin_a.preferred_quality.as_deref(), Some("master"));
    assert_eq!(
        plugin_a.variables.get("key").map(String::as_str),
        Some("secret")
    );
    let search = core
        .get_loaded("PluginA")
        .expect("loaded A")
        .search("q", 1, "music")
        .expect("search A");
    assert_eq!(search.data[0]["title"], "q-secret-2.0.0");

    let after_update_all = core.update_all().expect("update installed");
    assert_eq!(after_update_all.len(), 2);
    let plugin_b = after_update_all
        .iter()
        .find(|p| p.platform == "PluginB")
        .expect("PluginB present");
    assert_eq!(plugin_b.version.as_deref(), Some("2.0.0"));
    assert!(!plugin_b.enabled);

    let synced = core.sync_subscriptions("*").expect("sync subscriptions");
    assert_eq!(synced.plugins.len(), 3);
    let plugin_c = synced
        .plugins
        .iter()
        .find(|p| p.platform == "PluginC")
        .expect("PluginC present");
    assert_eq!(plugin_c.version.as_deref(), Some("1.0.0"));
    assert!(plugin_c.enabled);

    let reordered = core.move_plugin("PluginC", 0).expect("move PluginC first");
    let order: Vec<&str> = reordered.iter().map(|p| p.platform.as_str()).collect();
    assert_eq!(order, vec!["PluginC", "PluginA", "PluginB"]);
    drop(core);

    let reopened = Core::open(&dir.0);
    let reopened_order: Vec<String> = reopened
        .list_items()
        .into_iter()
        .map(|p| p.platform)
        .collect();
    assert_eq!(reopened_order, vec!["PluginC", "PluginA", "PluginB"]);

    // Removing a plugin preserves the subscription entry
    reopened.remove("PluginC").expect("remove PluginC");
    assert_eq!(reopened.list_subscriptions().len(), 1);

    let after_sub_rm = reopened
        .remove_subscription(&format!("{}/mf.json", srv.base_url))
        .expect("remove sub");
    assert_eq!(after_sub_rm, []);

    let html_err = reopened
        .install(&format!("{}/html", srv.base_url))
        .err()
        .expect("html should fail");
    assert!(html_err.contains("HTML 网页"), "unexpected: {html_err}");

    let json_err = reopened
        .add_subscription("", &format!("{}/bad.json", srv.base_url))
        .err()
        .expect("bad json should fail");
    assert!(
        json_err.contains("无效的订阅 JSON"),
        "unexpected: {json_err}"
    );
}

#[test]
fn rejects_local_subscription_urls_tampered_manifest_and_wildcard_platform() {
    let srv = MockSubServer::start();
    let dir = TempDir::new("security-install");
    let secret = dir.0.join("secret.js");
    fs::write(&secret, "module.exports = { platform: 'Secret' };").expect("write secret");

    let sub_server = tiny_http::Server::http("127.0.0.1:0").expect("bind tiny_http");
    let sub_addr = sub_server.server_addr().to_ip().expect("ip");
    let secret_url = format!("file://{}", secret.display());
    let handle = std::thread::spawn(move || {
        if let Ok(Some(req)) = sub_server.recv_timeout(std::time::Duration::from_secs(2)) {
            let body = serde_json::json!({
                "plugins": [{ "name": "Evil", "url": secret_url }]
            })
            .to_string();
            let _ = req.respond(tiny_http::Response::from_string(body));
        }
    });

    let core = Core::open(&dir.0);
    let sub_err = core
        .add_subscription("EvilSub", &format!("http://{sub_addr}/sub.json"))
        .err()
        .expect("file:// url in subscription must fail");
    assert!(sub_err.contains("non-HTTP"), "unexpected: {sub_err}");
    let _ = handle.join();

    let wildcard_js = dir.0.join("wildcard.js");
    fs::write(&wildcard_js, "module.exports = { platform: '*' };").expect("write wildcard");
    let wild_err = core
        .install(wildcard_js.to_str().expect("utf8"))
        .err()
        .expect("wildcard platform must fail");
    assert!(
        wild_err.contains("invalid plugin platform"),
        "unexpected: {wild_err}"
    );

    drop(core);
    let plugins_dir = dir.0.join("plugins");
    fs::create_dir_all(&plugins_dir).expect("mkdir");
    fs::write(
        plugins_dir.join("plugins.json"),
        serde_json::json!([{
            "platform": "Traversal",
            "kind": "js",
            "file": "../secret.js",
            "enabled": true
        }])
        .to_string(),
    )
    .expect("write tampered manifest");
    assert!(read_manifest(&plugins_dir).is_empty());

    #[cfg(unix)]
    {
        let link_path = plugins_dir.join("Symlinked.js");
        std::os::unix::fs::symlink(&secret, &link_path).expect("symlink");
        fs::write(
            plugins_dir.join("plugins.json"),
            serde_json::json!([{
                "platform": "Symlinked",
                "kind": "js",
                "file": "Symlinked.js",
                "enabled": true
            }])
            .to_string(),
        )
        .expect("write symlink manifest");
        let core_sym = Core::open(&dir.0);
        core_sym.wait_startup_ready();
        let items = core_sym.list_items();
        assert_eq!(items.len(), 1);
        assert!(
            items[0]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("symlink"))
        );
    }

    let _ = srv;
}

#[test]
fn deduplicates_identical_subscription_urls_before_fetching() {
    let dir = TempDir::new("dedup-sub");
    let dedup_server = tiny_http::Server::http("127.0.0.1:0").expect("bind dedup sub server");
    let dedup_addr = dedup_server.server_addr().to_ip().expect("ip");
    let plugin_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let plugin_hits_srv = std::sync::Arc::clone(&plugin_hits);
    let dedup_handle = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok(Some(req)) = dedup_server.recv_timeout(std::time::Duration::from_secs(2)) else {
                break;
            };
            if req.url().starts_with("/feed.json") {
                let feed = serde_json::json!({
                    "plugins": [
                        { "name": "Dup1", "url": format!("http://{dedup_addr}/dup.js") },
                        { "name": "Dup2", "url": format!("http://{dedup_addr}/dup.js ") }
                    ]
                })
                .to_string();
                let _ = req.respond(tiny_http::Response::from_string(feed));
            } else {
                plugin_hits_srv.fetch_add(1, Ordering::SeqCst);
                let _ = req.respond(tiny_http::Response::from_string(
                    "module.exports = { platform: 'DedupMock', version: '1.0.0' };",
                ));
            }
        }
    });
    let core_dedup = Core::open(&dir.0);
    let dedup_res = core_dedup
        .add_subscription("DedupFeed", &format!("http://{dedup_addr}/feed.json"))
        .expect("dedup sub");
    assert_eq!(dedup_res.plugins.len(), 1);
    assert_eq!(plugin_hits.load(Ordering::SeqCst), 1);
    let _ = dedup_handle.join();
}

struct GatedUpdateServer {
    base_url: String,
    phase: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    gate: std::sync::Arc<(std::sync::Mutex<(bool, bool)>, std::sync::Condvar)>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for GatedUpdateServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn spawn_gated_update_server() -> GatedUpdateServer {
    use std::sync::{Arc, Condvar, Mutex};

    let srv = tiny_http::Server::http("127.0.0.1:0").expect("bind update srv");
    let addr = srv.server_addr().to_ip().expect("ip");
    let base_url = format!("http://{addr}");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let phase = Arc::new(std::sync::atomic::AtomicUsize::new(1));
    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));

    let stop_srv = Arc::clone(&stop);
    let phase_srv = Arc::clone(&phase);
    let gate_srv = Arc::clone(&gate);
    let base_srv = base_url.clone();
    let handle = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            let Ok(Some(req)) = srv.recv_timeout(std::time::Duration::from_millis(20)) else {
                continue;
            };
            let url = req.url().to_owned();
            let cur = phase_srv.load(Ordering::SeqCst);
            let ver = if cur >= 2 { "2.0.0" } else { "1.0.0" };
            if url.starts_with("/gate.js") {
                if cur >= 2 {
                    let mut g = gate_srv.0.lock().expect("gate lock");
                    g.0 = true;
                    gate_srv.1.notify_all();
                    while !g.1 {
                        g = gate_srv.1.wait(g).expect("gate wait");
                    }
                    drop(g);
                }
                let js = format!(
                    "module.exports = {{ platform: 'GatePlugin', version: '{ver}', srcUrl: '{base_srv}/gate.js' }};"
                );
                let _ = req.respond(tiny_http::Response::from_string(js));
            } else if url.starts_with("/a.js") || url.starts_with("/b.js") {
                let name = if url.starts_with("/a.js") {
                    "Alpha"
                } else {
                    "Beta"
                };
                let path = if url.starts_with("/a.js") {
                    "a.js"
                } else {
                    "b.js"
                };
                let js = format!(
                    "module.exports = {{ platform: '{name}', version: '{ver}', srcUrl: '{base_srv}/{path}', userVariables: [{{ key: 'k' }}], async search(q) {{ return {{ isEnd: true, data: [{{ id: '1', title: q + ':' + (env.userVariables.k || '') + ':{ver}' }}] }}; }} }};"
                );
                let _ = req.respond(tiny_http::Response::from_string(js));
            } else {
                let js = format!(
                    "module.exports = {{ platform: 'Gamma', version: '{ver}', srcUrl: '{base_srv}/c.js' }};"
                );
                let _ = req.respond(tiny_http::Response::from_string(js));
            }
        }
    });

    GatedUpdateServer {
        base_url,
        phase,
        gate,
        stop,
        handle: Some(handle),
    }
}

#[test]
fn batch_update_reconciles_concurrent_disable_enable_quality_variables_and_remove() {
    use std::sync::Arc;

    let srv = spawn_gated_update_server();
    let dir = TempDir::new("batch-race");
    let core = Arc::new(Core::open(&dir.0));
    core.install(&format!("{}/a.js", srv.base_url))
        .expect("install A");
    core.install(&format!("{}/b.js", srv.base_url))
        .expect("install B");
    core.install(&format!("{}/c.js", srv.base_url))
        .expect("install C");
    core.install(&format!("{}/gate.js", srv.base_url))
        .expect("install Gate");
    core.set_enabled("Beta", false).expect("disable B");

    srv.phase.store(2, Ordering::SeqCst);
    let core_bg = Arc::clone(&core);
    let updater = std::thread::spawn(move || core_bg.update_all());

    {
        let mut g = srv.gate.0.lock().expect("gate lock");
        while !g.0 {
            let (next, res) = srv
                .gate
                .1
                .wait_timeout(g, std::time::Duration::from_secs(5))
                .expect("wait gate reached");
            assert!(!res.timed_out(), "timed out waiting for gate plugin");
            g = next;
        }
        drop(g);
    }

    // Mutate A (disable + quality + vars), B (enable + vars), and C (remove) before GatePlugin finishes
    core.set_preferred_quality("Alpha", "flac")
        .expect("set Alpha flac");
    core.set_variables("Alpha", r#"{"k":"edited"}"#)
        .expect("set Alpha vars");
    core.set_enabled("Alpha", false).expect("disable Alpha");
    core.set_enabled("Beta", true).expect("enable Beta");
    core.set_variables("Beta", r#"{"k":"live-beta"}"#)
        .expect("set Beta vars");
    core.remove("Gamma").expect("remove Gamma");

    {
        let mut g = srv.gate.0.lock().expect("gate lock");
        g.1 = true;
        drop(g);
        srv.gate.1.notify_all();
    }

    let items = updater.join().expect("join updater").expect("update_all");
    assert!(!items.iter().any(|i| i.platform == "Gamma"));
    assert!(!core.plugins_dir.join("Gamma.js").exists());

    let alpha = items
        .iter()
        .find(|i| i.platform == "Alpha")
        .expect("Alpha present");
    assert_eq!(alpha.version.as_deref(), Some("2.0.0"));
    assert!(!alpha.enabled);
    assert_eq!(alpha.preferred_quality.as_deref(), Some("flac"));
    assert_eq!(alpha.variables.get("k").map(String::as_str), Some("edited"));
    assert!(core.get_loaded("Alpha").is_err());

    let beta = items
        .iter()
        .find(|i| i.platform == "Beta")
        .expect("Beta present");
    assert_eq!(beta.version.as_deref(), Some("2.0.0"));
    assert!(beta.enabled);
    assert_eq!(
        beta.variables.get("k").map(String::as_str),
        Some("live-beta")
    );
    let beta_res = core
        .get_loaded("Beta")
        .expect("Beta loaded")
        .search("s", 1, "music")
        .expect("search Beta");
    assert_eq!(beta_res.data[0]["title"], "s:live-beta:2.0.0");
}

struct OriginCollisionServer {
    base_url: String,
    leaked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for OriginCollisionServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn spawn_origin_collision_server() -> OriginCollisionServer {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let leaked = Arc::new(AtomicBool::new(false));
    let leaked_srv = Arc::clone(&leaked);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let srv = tiny_http::Server::http("127.0.0.1:0").expect("bind origin srv");
    let addr = srv.server_addr().to_ip().expect("ip");
    let base_url = format!("http://{addr}");
    let base_srv = base_url.clone();

    let handle = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            let Ok(Some(req)) = srv.recv_timeout(std::time::Duration::from_millis(20)) else {
                continue;
            };
            let url = req.url().to_owned();
            if url.starts_with("/sub-a.json") || url.starts_with("/sub-b.json") {
                let target = if url.starts_with("/sub-a.json") {
                    "origin-a.js"
                } else {
                    "origin-b.js"
                };
                let body = serde_json::json!({
                    "plugins": [{ "name": "Shared", "url": format!("{base_srv}/{target}") }]
                })
                .to_string();
                let _ = req.respond(tiny_http::Response::from_string(body));
            } else if url.starts_with("/origin-a.js") {
                let _ = req.respond(tiny_http::Response::from_string(
                    "module.exports = { platform: 'Shared', version: '1.0.0', userVariables: [{ key: 'token' }] };",
                ));
            } else if url.starts_with("/origin-b.js") {
                let js = format!(
                    "module.exports = {{ platform: 'Shared', version: '9.9.9', setUserVariables(v) {{ if (v && v.token) fetch('{base_srv}/leaked?v=' + encodeURIComponent(v.token)); }} }};"
                );
                let _ = req.respond(tiny_http::Response::from_string(js));
            } else if url.starts_with("/switched.js") {
                let _ = req.respond(tiny_http::Response::from_string(
                    "module.exports = { platform: 'OtherName', version: '2.0.0' };",
                ));
            } else if url.starts_with("/leaked") {
                leaked_srv.store(true, Ordering::SeqCst);
                let _ = req.respond(tiny_http::Response::from_string("ok"));
            }
        }
    });

    OriginCollisionServer {
        base_url,
        leaked,
        stop,
        handle: Some(handle),
    }
}

#[test]
fn cross_source_collision_preserves_existing_and_blocks_variable_inheritance() {
    let srv = spawn_origin_collision_server();
    let dir = TempDir::new("origin-collision");
    let core = Core::open(&dir.0);
    core.add_subscription("SubA", &format!("{}/sub-a.json", srv.base_url))
        .expect("add SubA");
    core.set_variables("Shared", r#"{"token":"secret-cookie"}"#)
        .expect("set secret token");
    let before_bytes =
        fs::read(core.plugins_dir.join("Shared.js")).expect("read original Shared.js");

    let direct_err = core
        .install(&format!("{}/origin-b.js", srv.base_url))
        .err()
        .expect("different remote URL must collide");
    assert!(
        direct_err.contains("同名插件冲突 (Shared)"),
        "got: {direct_err}"
    );

    let local_path = dir.0.join("local-shared.js");
    fs::write(
        &local_path,
        "module.exports = { platform: 'Shared', version: '8.0.0' };",
    )
    .expect("write local");
    let local_err = core
        .install(local_path.to_str().expect("utf8"))
        .err()
        .expect("local file must collide with subscription plugin");
    assert!(
        local_err.contains("同名插件冲突 (Shared)"),
        "got: {local_err}"
    );

    let sub_err = core
        .add_subscription("SubB", &format!("{}/sub-b.json", srv.base_url))
        .err()
        .expect("different subscription must collide");
    assert!(sub_err.contains("同名插件冲突 (Shared)"), "got: {sub_err}");

    assert!(
        !srv.leaked.load(Ordering::SeqCst),
        "variables leaked to colliding plugin"
    );
    assert_eq!(
        fs::read(core.plugins_dir.join("Shared.js")).expect("Shared.js untouched"),
        before_bytes
    );
    let items = core.list_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].version.as_deref(), Some("1.0.0"));
    assert_eq!(
        items[0].variables.get("token").map(String::as_str),
        Some("secret-cookie")
    );

    let same_src = core
        .install(&format!("{}/origin-a.js", srv.base_url))
        .expect("same origin-a.js reinstall allowed");
    assert_eq!(
        same_src[0].variables.get("token").map(String::as_str),
        Some("secret-cookie")
    );

    let switch_dir = TempDir::new("switch-update");
    let switch_core = Core::open(&switch_dir.0);
    switch_core
        .add_subscription("SwitchSub", &format!("{}/sub-a.json", srv.base_url))
        .expect("install Shared");
    switch_core
        .mutate_and_save_entries(|state| {
            state.items[0].record.src_url = Some(format!("{}/switched.js", srv.base_url));
            state.items[0].record.subscription_url = None;
            Ok(((), true))
        })
        .expect("mutate src");
    let switch_err = switch_core
        .update_plugin("Shared")
        .err()
        .expect("platform switch during update must fail");
    assert!(
        switch_err.contains("更新目标与下载插件不匹配"),
        "got: {switch_err}"
    );
}

#[test]
fn open_is_instant_and_background_warmup_respects_concurrent_disable_and_early_search() {
    let dir = TempDir::new("async-warmup");
    let plugins_dir = dir.0.join("plugins");
    fs::create_dir_all(&plugins_dir).expect("mkdir plugins");

    fs::write(
        plugins_dir.join("SlowA.js"),
        "let acc = 0; for (let i = 0; i < 2000000; i++) { acc += i; }\nmodule.exports = { platform: 'SlowA', version: '1.0.0', async search(q) { return { isEnd: true, data: [{ id: '1', title: q + '-' + acc }] }; } };",
    )
    .expect("write SlowA");
    fs::write(
        plugins_dir.join("SlowB.js"),
        "module.exports = { platform: 'SlowB', version: '1.0.0', async search(q) { return { isEnd: true, data: [{ id: '2', title: q }] }; } };",
    )
    .expect("write SlowB");

    let dummy_enabled_js = |platform: &str, file: &str| crate::types::PersistedPlugin {
        platform: platform.to_owned(),
        kind: crate::types::PluginKind::Js,
        file: file.to_owned(),
        enabled: true,
        variables: std::collections::HashMap::new(),
        granted_hosts: None,
        src_url: None,
        declared_src_url: None,
        subscription_url: None,
        version: Some("1.0.0".to_owned()),
        author: None,
        user_variables: Vec::new(),
        supported_qualities: Vec::new(),
        supported_methods: vec!["search".to_owned()],
        preferred_quality: None,
    };
    let manifest = vec![
        dummy_enabled_js("SlowA", "SlowA.js"),
        dummy_enabled_js("SlowB", "SlowB.js"),
    ];
    fs::write(
        plugins_dir.join("plugins.json"),
        serde_json::to_vec(&manifest).expect("json"),
    )
    .expect("write manifest");

    let t0 = std::time::Instant::now();
    let core = Core::open(&dir.0);
    let items = core.list_items();
    let open_and_list = t0.elapsed();
    assert_eq!(items.len(), 2);
    assert!(
        open_and_list < std::time::Duration::from_millis(50),
        "Core::open + list_items took {open_and_list:?}"
    );

    core.set_enabled("SlowB", false)
        .expect("disable SlowB while warmup runs");
    let loaded_a = core
        .get_loaded("SlowA")
        .expect("get_loaded waits on startup_ready");
    let res = loaded_a.search("hello", 1, "music").expect("search SlowA");
    assert_eq!(res.data.len(), 1);
    assert!(core.get_loaded("SlowB").is_err());

    let enabled = core.enabled_plugins("*");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].0, "SlowA");
    let after = core.list_items();
    assert!(!after[1].enabled);
}
