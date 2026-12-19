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
