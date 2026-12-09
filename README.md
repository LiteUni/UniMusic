# UniMusic

A macOS menu-bar music player with status-bar lyrics, a Spotlight-style floating search bar, and dynamic audio source plugins.

Requires macOS 26.0 or later on Apple Silicon and Xcode.

## Usage

Enter the development shell and build the app and example WASM plugin:

```sh
devenv shell
build-plugins
build-app
open build/UniMusic.app
```

Run all checks and tests:

```sh
test-all
```

Press the global hotkey (`⌥Space` by default, changeable in Settings) or choose Browse in the menu bar (`⌘F`) to open the floating panel across Search, Charts, Library (local files, favorites, recent), and custom Playlists. Click to select a track for quick actions (favorite, play next, append to queue, add to playlist, or download), press `↵` or double-click to play immediately, and drag rows in the queue or playlists to reorder. Open Settings (`⌘S`) to manage subscriptions, local folders, download directory, or install MusicFree / BakaMusic-compatible `.js` scripts and `.wasm` plugins (such as `target/wasm32-unknown-unknown/release/archive_org.wasm` from [archive-org](plugins/archive-org/Cargo.toml)).

## Credits

- Inspired by MacMusicPlayer, bakaMusic, and MusicFree.
- Powered by [Narra](https://github.com/lxsmnsyc/narra), [quickjs-oxide](https://github.com/quickjs-oxide/quickjs-oxide), and [Extism](https://extism.org).

## License

[MIT](LICENSE)
