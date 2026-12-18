# ethornell-subahibi

A macOS (Apple Silicon / Metal) fork of [`xmoezzz/ethornell-rs`](https://github.com/xmoezzz/ethornell-rs) focused on running *Subarashiki Hibi* / *Wonderful Everyday* natively on macOS.

> **License & Upstream**: Preserves upstream Git history and is distributed under the **Mozilla Public License Version 2.0 (MPL-2.0)** ([`LICENSE`](./LICENSE)).
>
> **Engine Only**: This repository contains only engine code and generic tools. No copyrighted game data, `.arc` archives, artwork, fonts, audio, videos, or translations are included.

## What This Fork Changes

- **Native Metal 2D backend** (`objc2-metal`) on macOS instead of `wgpu`, with GPU screen filters/crossfades, single-copy archive texture uploads, cached glyph bitmaps across typewriter prefixes, and automatic trimming of idle Metal buffers under macOS memory pressure.
- **Direct archive movie playback (default)** decoding original `.arc` MPEG-1 video + MP2 audio in-process without FFmpeg, with opt-in AVFoundation hardware `.mp4` overrides (`[video] hardware_override = true` in `config.toml`).
- **Standalone macOS `.app` bundle** (`tools/package_macos_app.sh`): `ethornell` runs directly as `CFBundleExecutable` (no hardcoded C launcher), with a native `NSOpenPanel` first-launch folder picker, per-bundle bookmark persistence, folder drag-and-drop onto the `.app`/Dock icon, and menu bar switching (**Change Game Folder…** or holding `Option (⌥)` at launch).
- **Game-local atomic saves & storage modes**: Stores saves (`UserData`, `BGI.gdb`, `*.sud`, `*.cad`) in the game folder by default (`[storage] portable = true`) using atomic close-time replacement (temp file + `sync_all` + `rename`), with optional isolated storage under `~/Library/Application Support/Ethornell/game-<id>` (`portable = false`) and active path inspection via `Cmd+,` (**Save Location…**).
- **Automatic script encoding detection** across Shift-JIS (CP932), UTF-8 (with or without BOM, including mixed UTF-8 BOM + CP932 patches), Windows-1252, GBK, and Big5, with a short-script game-level prior guard and manual `encoding_override` escape hatch.
- **Language-aware CoreText font fallback** (`CTFontCreateForStringWithLanguage` for Japanese, Simplified/Traditional Chinese, Latin, Korean, Cyrillic, and symbols) with cross-frame font/glyph caching and automatic filtering of Shift-JIS codepoint-remapped patch fonts (e.g. `SubahibiFont` / `素晴字体`).
- **Optional non-destructive bilingual + furigana overlay (`Cmd+L`)** driven by an external TSV dictionary, with synchronized typewriter reveal and 2x Retina GPU speaker name rendering (`Graph92:9C` / `Graph90:86`) that persists across config-screen backing rebinds while leaving `.arc` archives and saves untouched.
- **Built-in *Subahibi* defaults & structured `config.toml`**: Auto-detects `Subarashikihibi*` installs and applies config-menu, volume-curve, dialogue-scale, Retina speaker-box, and Space-hold behavior without requiring environment variables in `Info.plist`.
- **Pruned macOS-only codebase**: Removed `wgpu`, Ruffle Flash git dependencies, non-macOS software MP4/VP9/AV1/H.264/WMV decoders, SMB/NFS network stubs, and Android/iOS/Vita/Switch/WASM/Windows/Linux shells (`Cargo.lock` trimmed from 779 to 322 packages with zero external git dependencies).

For implementation details (Metal staging blits and memory-pressure trimming, archive MPEG-1 / `CVMetalTextureCache` playback, `Graph92:9C` speaker routing, CoreText language hints, encoding heuristics, atomic save streams, and `.app` bookmark resolution), see [`docs/architecture.md`](./docs/architecture.md).

---

## Supported Editions

| Edition | Status | Notes |
| --- | --- | --- |
| **Subarashiki Hibi 15th Anniversary Edition** (JP & UTF-8 BOM TC Patch) | Verified | ADV/NVL, Metal filters, direct archive playback (A/V sync checked on the opening), AVFoundation movies (`op`, `carsed`, `fsmile`, `hill`, `ed_air`), mixed UTF-8 BOM + CP932 decoding, bilingual/furigana overlay, saves |
| **Subarashiki Hibi Full Voice HD (2018)** (JP) | Verified | Title, CONFIG, LOAD, ADV/NVL, Retina speaker box, and all 5 AVFoundation movies verified |
| **Wonderful Everyday (English Steam / JAST USA)** | Experimental | Automatic UTF-8 / Windows-1252 detection and English word-wrapped subtitles are implemented, but not yet verified end-to-end on a full playthrough |
| **GBK / Big5 / UTF-8 localized `.arc` editions** | Experimental | Automatic encoding detection and CoreText CJK fallback are implemented, but not yet verified across all third-party patches |

---

## Building & Running (macOS Apple Silicon)

### 1. Prerequisites

- macOS on Apple Silicon
- Xcode Command Line Tools (`xcode-select --install`)
- Rust toolchain (`rustup` / `cargo`)
- Optional: `uv` (`brew install uv`) for generating the bilingual/furigana TSV dictionary

### 2. Build

```sh
git clone https://github.com/diyuwajueji1/ethornell-subahibi.git
cd ethornell-subahibi
cargo build --release -p ethornell-cli
```

Binary output: `./target/release/ethornell`.

### 3. Launch

```sh
# Pass a game folder directly:
./target/release/ethornell "/path/to/your/Subahibi"

# Or launch with no arguments to open a bookmarked folder / native macOS folder picker:
./target/release/ethornell
```

### 4. Optional: Opt-In AVFoundation Hardware Movie Overrides

By default, the engine plays the original MPEG-1 video and MP2 audio directly from the `.arc` archives via the built-in software decoder — no conversion, no FFmpeg installation, and no generational re-encoding loss.

External `.mp4`/`.mov` hardware decoding via Apple AVFoundation is **disabled by default** so existing files in `<GAME_DIR>/movies/` are never picked up unexpectedly. To opt in to hardware-decoded overrides:

1. Enable `[video] hardware_override = true` in `<GAME_DIR>/config.toml` (or pass `ETHORNELL_MAC_AV_MOVIE=1`).
2. Place compatible `.mp4` (or `.mov`) files in `<GAME_DIR>/movies/` using the lowercase base name of the original movie (e.g. `movies/op.mp4` for `op.mpg`).

When `hardware_override = true`, the engine tries `<GAME_DIR>/movies/<stem>.mp4` (then `<GAME_DIR>/<stem>.mp4`) via AVFoundation first, and automatically falls back to the original `.arc` MPEG-1 stream if an override file is missing or unplayable. When `hardware_override = false` (default), it always decodes the original archive stream directly.

<details>
<summary>Optional — create HEVC overrides with FFmpeg</summary>

If you don’t have FFmpeg installed, run `brew install ffmpeg` first.

```sh
GAME_DIR="/path/to/your/Subahibi"
mkdir -p "$GAME_DIR/movies"
tmp_dir=$(mktemp -d) || exit 1

for name in op.mpg carsed.mpg fsmile.mpg hill.mpg ed_air.mpg; do
  stem="${name%.*}"
  ./target/release/ethornell resource-read \
    --game "$GAME_DIR" --name "$name" --out "$tmp_dir/$name"

  ffmpeg -n -i "$tmp_dir/$name" \
    -c:v hevc_videotoolbox -tag:v hvc1 -pix_fmt yuv420p -q:v 65 \
    -c:a aac -ar 48000 -ac 2 -b:a 192k \
    -movflags +faststart \
    "$GAME_DIR/movies/${stem}.mp4"
done

rm -f "$tmp_dir"/*.mpg
rmdir "$tmp_dir"
```

Recommended settings for AVFoundation compatibility:

- `-pix_fmt yuv420p` (8-bit 4:2:0)
- `-tag:v hvc1` for HEVC (or use `-c:v h264_videotoolbox -pix_fmt yuv420p -b:v 8M` for H.264)
- `-c:a aac -ar 48000 -ac 2` (original MP2 audio does not play reliably in MP4 under AVFoundation)
- `-movflags +faststart`

</details>

### 5. Optional: Bilingual / Furigana Dictionary

If you own both a Japanese copy and a localized copy, generate a bidirectional `subahibi_bilingual.tsv` (works on either copy without modifying `.arc` files):

```sh
uv run --with fugashi --with unidic-lite --with pykakasi \
  python3 tools/build_bilingual_dict.py \
    --jp-game "/path/to/Subahibi_JP" \
    --tl-game "/path/to/Subahibi_Localized" \
    --ethornell ./target/release/ethornell \
    --out "$GAME_DIR/subahibi_bilingual.tsv"
```

For furigana only on a Japanese copy, pass `--jp-only` instead of `--tl-game`. Use `--glossary custom_names.json` to override character/term readings and `--choices-tsv choices.tsv` for choice banner overlays.

Place `subahibi_bilingual.tsv` in `<GAME_DIR>` (or `.app/Contents/Resources/`); the engine discovers it automatically.

### 6. Packaging as a Standalone macOS `.app`

Build once and reuse anywhere — `ethornell` acts directly as `CFBundleExecutable` with no hardcoded-path wrapper:

```sh
tools/package_macos_app.sh \
  --bin ./target/release/ethornell \
  --out "/Applications/Subahibi.app"
```

- **First launch**: Double-clicking `Subahibi.app` opens a native macOS folder picker (`NSOpenPanel`) to choose your game directory once and remembers it via a bookmark (`NSUserDefaults`, scoped to the app's bundle identifier).
- **Drag & drop**: Drop any game folder onto `Subahibi.app` (or its Dock icon) to open and remember it.
- **Switching folders later**: Choose **Change Game Folder…** from the menu bar, or hold `Option (⌥)` while launching the app.
- **Optional flags**: Pass `--icon AppIcon.icns`, `--bilingual-tsv subahibi_bilingual.tsv`, `--identifier ...`, or `--bind-game "/path/to/Subahibi"` to pre-bind a folder. All gameplay preferences still live in `<GAME_DIR>/config.toml` rather than `Info.plist`.

---

## Configuration (`config.toml`) & Shortcuts

Default settings work without a config file. To override defaults, create `<GAME_DIR>/config.toml`:

```toml
[game]
# Automatic per-script detection by default. Set an explicit codepage to bypass heuristics.
encoding_override = "auto"  # "auto" | "sjis" | "utf8" | "cp1252" | "gbk" | "big5" (alias: nls)

[display]
# font = "Hiragino Mincho ProN"  # optional system font name or .ttf/.otf/.ttc path
dialogue_scale = 0.85       # 0.75..=1.0 (default 0.85 for Subahibi)
edge_to_edge = true         # borderless presentation (default true on macOS)
retina_window_text = true   # 2x Retina GPU speaker name box (default true on macOS)

[input]
no_space_skip = true        # holding Space acts as a single press; Ctrl fast-forwards

[storage]
portable = true             # true (default): store UserData & BGI.gdb in <GAME_DIR>; false: isolate under ~/Library/Application Support/Ethornell/

[video]
hardware_override = false   # default false (decode original .arc MPEG-1 directly); set true to prefer <game_dir>/movies/<stem>.mp4 via AVFoundation

[bilingual]
# dict = "subahibi_bilingual.tsv"
mode = "bilingual"          # "bilingual" | "jp" | "original"
ruby_color = "auto"         # "auto" (#1E4D7B on light / #9CD2FF on dark) or "#RRGGBB"
```

**Shortcuts & Menu Bar**:
- `Cmd+L`: Cycle overlay mode live (`Bilingual + Furigana` → `JP + Furigana` → `Original`).
- `Cmd+,` (**Save Location…**): Show the active save mode and folder (`<GAME_DIR>` vs `~/Library/Application Support/Ethornell/game-<id>`) and open it in Finder.
- `Cmd+Option+I` (**Inspector**): Toggle the live runtime and physical memory footprint panel.
- **Change Game Folder…** (App menu) / hold `Option (⌥)` at `.app` launch: Choose a different game folder via `NSOpenPanel` and update the saved bookmark.
- `Ctrl` (hold): Fast-forward text.
- `Space` / `Return` / Click: Advance text.

---

## Non-Goals

- **No Windows `.exe` / DLL hook execution**: Windows-only patch wrappers (e.g. `BGI-CHS.exe` / `BGI_patch.exe` loading external hook archives or remapped `font.ttf` files) are not executed. The engine reads standard BGI `.arc` archives directly.
- **No general multi-game BGI frontend**: Improvements here are targeted at *Subarashiki Hibi* on macOS; other BGI titles should look to upstream `ethornell-rs`.
- **No Intel macOS / Linux / Windows renderer maintenance**: macOS Metal on Apple Silicon is the primary target of this fork.

## Known Limitations

- **Automatic furigana misreadings**: `tools/build_bilingual_dict.py` uses MeCab (`fugashi` + `unidic-lite`). Archaic/literary Japanese, ateji (当て字), poetic readings, and unusual character names can be misread unless explicitly overridden via `--glossary`.
- **Cross-edition `.sud` saves**: Mid-scene `.sud` save slots are not compatible between Full Voice HD (2018) and 15th Anniversary Edition (`BGI.gdb` gallery/read-flag progress can still be transferred).
- **Unverified editions**: English (Steam/JAST) and third-party GBK/Big5 builds are marked `Experimental` above and may require setting `[game] encoding_override` on edge-case scripts.

---

## License

Mozilla Public License Version 2.0 (MPL-2.0). See [`LICENSE`](./LICENSE). Core engine credit belongs to [`xmoezzz/ethornell-rs`](https://github.com/xmoezzz/ethornell-rs).
