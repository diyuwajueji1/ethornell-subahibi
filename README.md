# ethornell-subahibi

A macOS (Apple Silicon / Metal) fork of [`xmoezzz/ethornell-rs`](https://github.com/xmoezzz/ethornell-rs) focused on running *Subarashiki Hibi* / *Wonderful Everyday* natively on macOS.

> **License & Upstream**: Preserves upstream Git history and is distributed under the **Mozilla Public License Version 2.0 (MPL-2.0)** ([`LICENSE`](./LICENSE)).
>
> **Engine Only**: This repository contains only engine code and generic tools. No copyrighted game data, `.arc` archives, artwork, fonts, audio, videos, or translations are included.

## What This Fork Changes

- **Native Metal 2D backend** (`objc2-metal`) on macOS instead of `wgpu`, with GPU screen filters and single-copy archive texture uploads.
- **Direct archive movie playback (default)** with opt-in AVFoundation hardware overrides (`[video] hardware_override = true` in `config.toml`).
- **Automatic script encoding detection** across Shift-JIS (CP932), UTF-8 (with or without BOM, including mixed UTF-8 BOM + CP932 patches), Windows-1252, GBK, and Big5, with manual override support.
- **Language-aware CoreText font fallback** across Japanese, Simplified/Traditional Chinese, Latin, Korean, Cyrillic, and symbols, plus automatic filtering of Shift-JIS codepoint-remapped patch fonts (e.g. `SubahibiFont` / `素晴字体`).
- **Optional non-destructive bilingual + furigana overlay (`Cmd+L`)** driven by an external TSV dictionary, leaving original `.arc` archives and saves untouched.
- **Built-in *Subahibi* defaults & structured `config.toml`**: Auto-detects `Subarashikihibi*` installs and applies config-menu, volume-curve, dialogue-scale, Retina speaker-box, and Space-hold behavior without requiring environment variables in `Info.plist`.

For implementation details (Metal staging blits, `CVMetalTextureCache`, `Graph92:9C` speaker routing, CoreText language hints, encoding heuristics, and save formats), see [`docs/architecture.md`](./docs/architecture.md).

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
./target/release/ethornell "/path/to/your/Subahibi"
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

### 6. Optional: Packaging as a macOS `.app`

When wrapping into `/Applications/Subahibi.app`:
1. Place `ethornell` at `Contents/MacOS/ethornell-macos` and a native Mach-O launcher at `Contents/MacOS/Subahibi` that `execv`s `ethornell-macos "$GAME_DIR"`.
2. Keep `Contents/Info.plist` minimal (`CFBundleIdentifier`, `CFBundleExecutable`, `NSHighResolutionCapable=true`); put preferences in `<GAME_DIR>/config.toml` rather than `LSEnvironment`.
3. Ad-hoc sign inside-out without `--deep` on the outer bundle:

```sh
codesign --force --sign - --identifier local.subahibi.ethornell "/Applications/Subahibi.app/Contents/MacOS/ethornell-macos"
codesign --force --sign - --identifier local.subahibi.ethornell "/Applications/Subahibi.app/Contents/MacOS/Subahibi"
codesign --force --sign - "/Applications/Subahibi.app"
codesign --verify --deep --strict "/Applications/Subahibi.app"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "/Applications/Subahibi.app"
```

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
portable = true             # store UserData & BGI.gdb in game directory

[video]
hardware_override = false   # default false (decode original .arc MPEG-1 directly); set true to prefer <game_dir>/movies/<stem>.mp4 via AVFoundation

[bilingual]
# dict = "subahibi_bilingual.tsv"
mode = "bilingual"          # "bilingual" | "jp" | "original"
ruby_color = "auto"         # "auto" (#1E4D7B on light / #9CD2FF on dark) or "#RRGGBB"
```

**Shortcuts**:
- `Cmd+L`: Cycle overlay mode live (`Bilingual + Furigana` → `JP + Furigana` → `Original`).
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
