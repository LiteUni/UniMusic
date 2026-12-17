# UniMusic

A macOS menu-bar music player with status-bar lyrics, a Spotlight-style floating panel, and MusicFree / BakaMusic `.js` and Extism `.wasm` audio plugins.

Requires macOS 26.0 or later on Apple Silicon.

## Usage

Download the `.dmg` from [GitHub Releases](https://github.com/LiteUni/UniMusic/releases) and drag `UniMusic.app` to `/Applications`. Run `xattr -cr /Applications/UniMusic.app` if macOS blocks the ad-hoc-signed app.

To build from source (requires Xcode and [devenv](https://devenv.sh)):

```sh
devenv shell
build-plugins
build-app
open build/UniMusic.app
```

Other `devenv shell` commands: `dev` (hot reload), `build-dmg`, `test-all`, `lint-all`.

Press `⌥Space` to toggle the floating panel, and open Settings (`⌘,`) to add local folders, subscriptions, or `.js` / `.wasm` plugins (such as [`plugins/archive-org`](plugins/archive-org/Cargo.toml)).

## Credits

- Inspired by MacMusicPlayer, bakaMusic, and MusicFree.
- Built with [Sapling](sapling/README.md), [Narra](https://github.com/lxsmnsyc/narra), [quickjs-oxide](https://github.com/quickjs-oxide/quickjs-oxide), and [Extism](https://extism.org).

## License

[MIT](LICENSE)
