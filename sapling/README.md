# Sapling

A reactive native macOS UI toolkit for [Narra](https://github.com/lxsmnsyc/narra), built on AppKit and Liquid Glass.

Requires macOS 26.0 or later on Apple Silicon and Xcode.

## Usage

Add `sapling` to a workspace member's `narra.toml`:

```toml
[dependencies]
sapling = { workspace = true }
```

From the repository root inside `devenv shell`, compile with the [`scripts/cc`](../scripts/cc) Objective-C wrapper to run the minimal [counter demo](examples/demo/src/main.nra), the full [component gallery](examples/gallery/src/main.nra), or the test suite:

```sh
devenv shell
dev demo
dev gallery
CC="$PWD/scripts/cc" narrac run sapling/examples/demo
CC="$PWD/scripts/cc" narrac run sapling/examples/gallery
CC="$PWD/scripts/cc" narrac test sapling
```

Sapling exports its primary types and modifier constants at the root (`sapling`) alongside scoped fine-grained reactivity (`sapling/ui`), hot-reload state preservation (`sapling/hot`), app lifecycle, timers, and global hotkeys (`sapling/app`), keyed list reconciliation and viewport virtualization (`sapling/flow`), AppKit and Liquid Glass views (`sapling/views` and `sapling/views/*`), windows, floating panels, and tabbed settings windows (`sapling/windows`), menu-bar status items (`sapling/menus`), and native dialogs (`sapling/dialogs`). Native Objective-C extensions can register `NSView` handles and post events back to Narra through [`sapling_bridge.h`](include/sapling_bridge.h).

## Credits

- Powered by [Narra](https://github.com/lxsmnsyc/narra).

## License

[MIT](../LICENSE)
