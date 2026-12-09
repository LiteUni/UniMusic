---
name: unimusic-wasm-plugin
description: Write, build, and test Extism WebAssembly music source plugins for UniMusic using plugin-wasm-pdk or the raw unimusic host ABI. Use when creating a new WASM plugin under plugins/, implementing the 14 plugin methods, negotiating audio qualities, handling lyrics or user variables, or calling host HTTP and KV services.
---

# Authoring UniMusic WASM Plugins

UniMusic runs WebAssembly plugins on Extism (`crates/plugin-wasm/src/runtime.rs`) using a precompiled `extism::Pool` of up to 4 concurrent instances and a shared JSON wire contract (`crates/plugin-types/src/lib.rs`). Refer to `plugins/archive-org/Cargo.toml` and `plugins/archive-org/src/lib.rs` as the canonical example.

## 1. Crate Setup

Workspace discovery in root `Cargo.toml` includes `"plugins/*"` automatically. Create a directory `plugins/<plugin-name>/` with a `cdylib` crate depending on `plugin-wasm-pdk`:

```toml
[package]
name = "<plugin-name>"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

[dependencies]
plugin-wasm-pdk = { path = "../../crates/plugin-wasm-pdk" }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
```

Keep `use plugin_wasm_pdk::*;` in your source module because `#[plugin_fn]` expands `extism_pdk::...` paths.

## 2. Metadata (`info`) and Allowed Hosts

Export an `info` function returning `Json<WasmPluginInfo>` (flattening `PluginMeta` and adding `allowed_hosts`). Host rules to follow:

- Keep `info()` strictly offline: the host rejects `unimusic::http_batch` calls made inside `info()`.
- Read user settings inside `info()` via `env::var` or `env::var_or` so `allowed_hosts` adapts dynamically when users customize `apiBase` or proxy settings. The host re-runs `info()` whenever `set_user_variables` saves new settings, updating `allowed_hosts` and `meta` while preserving `kv` state.
- Avoid relying on per-instance static globals for shared state across calls: requests execute across an `extism::Pool` of instances, so store shared tokens or metadata caches in `kv` instead.
- Check host rules for `supported_qualities`: list explicit tiers from `QUALITY_LADDER` in `crates/plugin-types/src/quality.rs`. Leave `supported_qualities` empty only if you implement legacy 4-tier keys (`low`, `standard`, `high`, `super`), in which case the host defaults advertised tiers to `DEFAULT_PRO_QUALITIES` when `getMediaSource` or `get_media_source` is exported.

```rust
use plugin_wasm_pdk::*;

#[plugin_fn]
pub fn info() -> FnResult<Json<WasmPluginInfo>> {
    let base = env::var_or("apiBase", "https://example.com")?;
    let mut allowed_hosts = vec!["example.com".to_owned(), "*.example.com".to_owned()];
    if let Some(host) = url::extract_host(&base)
        && !allowed_hosts.iter().any(|h| h == &host)
    {
        allowed_hosts.push(host);
    }
    Ok(Json(WasmPluginInfo {
        meta: PluginMeta {
            platform: "Example".to_owned(),
            version: Some("0.1.0".to_owned()),
            author: Some("UniMusic".to_owned()),
            supported_search_type: Some(vec!["music".to_owned()]),
            supported_qualities: vec!["128k".to_owned(), "320k".to_owned(), "flac".to_owned()],
            user_variables: vec![UserVariableDef {
                key: "apiBase".to_owned(),
                name: Some("API Base".to_owned()),
                hint: None,
            }],
            ..Default::default()
        },
        allowed_hosts,
    }))
}
```

## 3. Exported Methods

All 14 methods are declared in `METHOD_PAIRS` inside `crates/plugin-types/src/lib.rs`. A guest may export either the `camelCase` name or the `snake_case` name; unexported optional methods are skipped cleanly by the host. Host normalizers inject `platform`, coerce numeric `id` fields to strings, filter items without a non-empty `id`, and adapt `"playlist"` search type to `"sheet"`.

| Export (`camelCase` / `snake_case`) | Input DTO / Fields | Output Shape |
| --- | --- | --- |
| `search` / `search` | `SearchInput { query, page, type }` | `SearchResponse { isEnd (default true), data }` |
| `getMediaSource` / `get_media_source` | `MediaSourceInput { musicItem, quality }` | `Option<MediaSourceResponse { url, headers, userAgent, quality }>` |
| `getMusicInfo` / `get_music_info` | `MusicItemInput { musicItem }` | Track object or `null` |
| `getLyric` / `get_lyric` | `MusicItemInput { musicItem }` | `Option<LyricResponse { rawLrc, translation, romanization? }>` |
| `getAlbumInfo` / `get_album_info` | `PagedItemInput` (`albumItem`/`item`, `page`) | `{ isEnd?, albumItem?, musicList }` |
| `getArtistWorks` / `get_artist_works` | `ArtistWorksInput` (`artistItem`/`item`, `page`, `type`) | `{ isEnd?, data }` |
| `getPlaylistInfo` / `get_playlist_info` | `PagedItemInput` (`playlistItem`/`sheetItem`/`item`, `page`) | `PlaylistInfoOutput { isEnd, playlistItem?, musicList }` |
| `getTopLists` / `get_top_lists` | `{}` | `Vec<TopListGroup { title, data }>` |
| `getTopListDetail` / `get_top_list_detail` | `PagedItemInput` (`topListItem`/`item`, `page`) | `TopListDetailOutput { isEnd, topListItem?, musicList }` |
| `getRecommendPlaylistTags` / `get_recommend_playlist_tags` | `{}` | Tags JSON object |
| `getRecommendPlaylistsByTag` / `get_recommend_playlists_by_tag` | `RecommendByTagInput { tag, page }` | `{ isEnd?, data }` |
| `getMusicComments` / `get_music_comments` | `PagedItemInput` (`musicItem`/`item`, `page`) | Comments JSON |
| `importMusicItem` / `import_music_item` | `UrlLikeInput { urlLike }` | Track object or `null` |
| `importPlaylist` / `import_playlist` | `UrlLikeInput { urlLike }` | `Vec<Track>` or `{ musicList }` or `{ data }` |

Use `MusicTrack::new(id, title)` in `plugin-wasm-pdk` to construct track JSON objects with optional `.artist(...)`, `.album(...)`, `.artwork(...)`, `.duration(...)`, `.quality(tier, QualityMeta)`, `.extra(key, value)`, and `.into_value()`.

## 4. Quality Negotiation and Lyrics

`QUALITY_LADDER` in `crates/plugin-types/src/quality.rs` defines the ordered tiers: `"32k"`, `"64k"`, `"96k"`, `"128k"`, `"192k"`, `"256k"`, `"320k"`, `"flac"`, `"flac24bit"`, `"hires"`, `"vinyl"`, `"dolby"`, `"atmos"`, `"atmos_plus"`, `"master"`.

When resolving audio playback, `candidate_qualities` tries up to 3 descending tiers from `<= target` (or the lowest available tier `> target`), prioritizing keys advertised on `musicItem.qualities` (`QualityMeta { size?, bitrate?, ..extra }`). Return `Ok(Json(None))` when a requested quality is unavailable for that track so the host automatically falls through to the next candidate tier, and stamp the actual resolved tier into `MediaSourceResponse.quality`. Keep `MediaSourceResponse.headers` serialized as a JSON object (empty `{}` if unused) to satisfy the Narra FFI shape (`MediaSourceRaw` in `app/src/core/ffi.nra`).

For `getLyric` / `get_lyric`, return `LyricResponse { raw_lrc, translation, romanization }`. `raw_lrc` may contain standard LRC lines, `<mm:ss.xx>` karaoke timestamps, or QRC word-timing lines (`[start_ms,dur_ms]word(start_ms,dur_ms)`) parsed in `app/src/lyrics/parser.nra`.

## 5. PDK Services (`crates/plugin-wasm-pdk/src/lib.rs`)

- `env`: `var(key)`, `var_or(key, default)`, `app_version()`, `os()`, `lang()`.
- `http`: `Request`, `get(url)`, `post(url)`, `request(method, url)` with `.header()`, `.headers()`, `.text_body()`, `.json_body()`, `.binary_body()`, `.timeout_ms()`, `.follow_redirects()`, `.send()`, `http::send(req)`, and parallel `http::send_batch(reqs)`. Responses expose `HttpResp` (`status`, `status_text`, `is_success()`, `ensure_success()`, `bytes()`, `into_bytes()`, `text()`, `json()`, `header(name)`, `header_values(name)`, `error`). The host HTTP engine (`crates/plugin-http/src/client.rs` and `policy.rs`) checks `allowed_hosts` on the initial URL and every redirect hop (up to 10 hops) and strips `Authorization` / `Cookie` headers on cross-origin redirects.
- `kv`: `get`, `set`, `remove`, `get_str`, `set_str`, `get_json`, `set_json`. Values live in a host-managed 4 MiB store shared across pool instances and preserved across `set_user_variables`.
- `url`: `encode_component`, `encode_path`, `query_string`, `extract_host`.

## 6. Raw `"unimusic"` Host ABI (Non-Rust Guests)

Plugins compiled from non-Rust languages can target Extism directly and bind `"unimusic"` host imports (`crates/plugin-wasm/src/abi.rs` and `host_fns.rs`):

- `http_batch(reqs_offs: i64) -> i64`: reads JSON `Vec<HttpBatchRequest>` (`method`, `url`, `headers`, optional `body`, optional `bodyBase64`, optional `timeoutMs`, `followRedirects`) and returns JSON `Vec<HttpBatchResponse>` (`status`, `statusText`, `headers`, `rawHeaders`, `bodyBase64`, optional `error`, optional `code`).
- `kv_get(key_offs: i64) -> i64`: returns `[0]` when absent or `[1, ...bytes]` when present.
- `kv_set(key_offs: i64, payload_offs: i64) -> i64`: payload `[0]` deletes the key; `[1, ...bytes]` stores bytes within the 4 MiB quota and returns `b"1"`.
- Extism `config_get`: exposes all user variable keys plus `__unimusic_app_version`, `__unimusic_os`, and `__unimusic_lang`.

## 7. Building and Testing

Host installation in `crates/core/src/install.rs` (`install_bytes_with_sub`) recognizes `.wasm` binaries by `\0asm` magic bytes. Use the commands configured in `devenv.nix`:

- Build one plugin crate: `devenv shell -- cargo build --release -p <crate> --target wasm32-unknown-unknown`
- Build workspace plugins (`build-plugins`): `devenv shell -- build-plugins`
- Run WASM runtime integration tests (`crates/plugin-wasm/tests/plugin_wasm.rs`): `devenv shell -- cargo test -p plugin-wasm`
- Run full project test suite (`test-all`): `devenv shell -- test-all`
