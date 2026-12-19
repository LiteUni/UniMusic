use std::collections::HashMap;

use base64::Engine as _;

use crate::{HttpBatchResponse, MusicTrack, QualityMeta, http, url};

#[test]
fn url_helpers_encode_and_extract_hosts_cleanly() {
    assert_eq!(url::encode_component("track 01.mp3"), "track%2001.mp3");
    assert_eq!(url::encode_path("dir/my song.mp3"), "dir/my%20song.mp3");
    assert_eq!(
        url::query_string([("q", "hello world"), ("page", "1")]),
        "q=hello%20world&page=1"
    );
    assert_eq!(
        url::extract_host("https://user:pass@api.example.com:8443/v1?x=1").as_deref(),
        Some("api.example.com")
    );
    assert_eq!(
        url::extract_host("http://[::1]:8080/api").as_deref(),
        Some("::1")
    );
    assert_eq!(url::extract_host("javascript:alert(1)"), None);
    assert_eq!(url::extract_host("file:///etc/passwd"), None);
    assert_eq!(url::extract_host("http://[::1"), None);
    assert_eq!(url::extract_host("https://evil.com\\@archive.org/"), None);
    assert_eq!(url::extract_host(""), None);
}

#[test]
fn http_resp_decodes_base64_and_preserves_multi_headers() {
    let raw = HttpBatchResponse {
        status: 302,
        status_text: "Found".to_owned(),
        headers: HashMap::from([("location".to_owned(), "/next".to_owned())]),
        raw_headers: vec![
            ("set-cookie".to_owned(), "a=1".to_owned()),
            ("set-cookie".to_owned(), "b=2".to_owned()),
        ],
        body_base64: base64::engine::general_purpose::STANDARD.encode(b"hello"),
        error: None,
        code: None,
    };
    let resp = http::HttpResp::from_batch_response(raw).expect("decode resp");
    assert_eq!(resp.status(), 302);
    assert!(!resp.is_success());
    assert_eq!(resp.header("Location"), Some("/next"));
    assert_eq!(resp.header_values("Set-Cookie"), vec!["a=1", "b=2"]);
    assert_eq!(resp.text().expect("utf8"), "hello");
    assert_eq!(resp.into_text().expect("into_text"), "hello");
}

#[test]
fn music_track_serializes_expected_json_shape() {
    let val = MusicTrack::new("123", "Song")
        .artist("Singer")
        .quality(
            "flac",
            QualityMeta {
                bitrate: Some(1_411_000),
                ..Default::default()
            },
        )
        .extra("cid", serde_json::json!(456))
        .into_value();
    assert_eq!(val["id"], "123");
    assert_eq!(val["title"], "Song");
    assert_eq!(val["artist"], "Singer");
    assert_eq!(val["qualities"]["flac"]["bitrate"], 1_411_000);
    assert_eq!(val["cid"], 456);
}
