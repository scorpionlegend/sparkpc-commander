<p align="center">
  <img src="assets/icon.png" width="96" alt="SparkPC - Commander icon">
</p>

<h1 align="center">SparkPC - Commander</h1>

<p align="center">
  <b>Your files, at browser speed.</b><br>
  A fast, keyboard-friendly Windows file explorer with browser-style tabs,
  archive browsing, and a real embedded terminal.
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2021-orange?logo=rust">
  <img alt="egui" src="https://img.shields.io/badge/UI-egui%2Feframe%200.38-blueviolet">
  <img alt="Platform" src="https://img.shields.io/badge/platform-Windows-0078D4">
  <img alt="License" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-green">
</p>

---

## Why Commander?

Windows Explorer is fine until you need two panes, an archive, and a shell at
the same time. SparkPC - Commander is one window that handles all of it:

- **Tabs in the title bar** like a browser. Every tab remembers its folder,
  history, search, selection, and view.
- **Nine ways to look at a folder**: Small/Medium/Large/Extra-large icons,
  List, Details, Tiles, Content, and Miller columns.
- **Browse archives like folders**: zip, 7z, tar, gz, bz2, xz, zst and ISO -
  then extract a file, a selection, or everything with a progress bar and a
  Cancel button.
- **A real terminal**, not a fake one: PowerShell (or any shell you configure)
  running in an embedded PTY with vt100 rendering - `cd here`, restart, or pop
  it out into its own window.
- **Search that goes deep**: matching entries from subfolders appear with
  their relative paths.
- **Windows-native looks**: real shell icons everywhere, Segoe Fluent glyphs,
  and a Home page styled after Windows 11's Quick access.
- **Chromium-style settings**: searchable, sectioned, and everything saves
  itself to a TOML config.

## Keyboard-first

| Shortcut | Action |
| --- | --- |
| `Ctrl+T` / `Ctrl+W` | New tab / close tab |
| `Ctrl+,` | Settings |
| `` Ctrl+` `` | Terminal |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / cut / paste |
| `Del` / `F2` | Delete to Recycle Bin / rename |
| `F5` / `F1` | Reload / help |
| `Alt+←` / `Alt+→` | Back / forward |
| `Esc` | Leave settings/terminal/help |

**Vim keys** (optional, Settings → Behaviour): `j`/`k` move, `h`/`l` up/open,
`g`/`G` first/last, `/` search.

Magic words in the address bar: type `terminal`, `settings`, `help`, `home`,
`documents`, `downloads`, `pictures`, `music`, `videos` or `desktop`.

## Download

Grab a package from the [Releases page](../../releases):

| Platform | Package |
| --- | --- |
| Windows | `sparkpc-commander-windows.zip` (portable exe) |
| macOS | `sparkpc-commander-macos.dmg` |
| Linux | `.deb`, `.rpm`, AppImage, or Flatpak |

Everything is built from source by the
[release workflow](.github/workflows/release.yml) on every tagged version.

> **macOS note:** the app is not Apple-notarized. If macOS says it is
> "damaged" or can't be opened, remove the download quarantine and try again:
>
> ```sh
> xattr -dr com.apple.quarantine "/Applications/SparkPC Commander.app"
> ```

## Build from source

```sh
cargo build --release
# target/release/file-explorer
```

Requires Rust with a platform toolchain: MSVC on Windows, Xcode command line
tools on macOS, and on Linux the usual egui deps
(`libgtk-3-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev`).

### Packaging

- **Windows**: the exe is self-contained; the icon is embedded via `winres`
  in `build.rs`
- **macOS**: `cargo install cargo-bundle && cargo bundle --release`, ad-hoc
  sign the bundle (`codesign --force --deep --sign - "target/release/bundle/osx/SparkPC Commander.app"`),
  then `hdiutil create ... -srcfolder "target/release/bundle/osx/SparkPC Commander.app"` for the dmg
- **Linux .deb**: `cargo install cargo-deb && cargo deb`
- **Linux .rpm**: `cargo install cargo-generate-rpm && cargo generate-rpm`
- **Flatpak**: generate `flatpak/cargo-sources.json` with
  [flatpak-cargo-generator](https://github.com/flatpak/flatpak-builder-tools)
  from `Cargo.lock`, then build `flatpak/com.sparkpc.Commander.yml` with
  `flatpak-builder`

## Under the hood

- **Rust** + **egui/eframe 0.38** (glow renderer)
- Pure-Rust archive decoders (zip, tar, flate2, bzip2, lzma-rust2, ruzstd,
  sevenz-rust2, libmkiso)
- `portable-pty` + `vt100` for the terminal
- `file_icon_provider` for native shell icons

## License

MIT OR Apache-2.0 - pick either one.
