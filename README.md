# ethornell-subahibi (macOS Native Metal Fork)

> **Upstream & License**: This repository is a *Subarashiki Hibi* / *Wonderful Everyday* macOS fork of [`xmoezzz/ethornell-rs`](https://github.com/xmoezzz/ethornell-rs), preserving the complete upstream Git history and distributed under the original **Mozilla Public License Version 2.0 (MPL-2.0)** (see [`LICENSE`](./LICENSE)).
>
> **Engine Only**: This repository contains **only** the open-source engine and generic helper tools. It does **not** include any copyrighted game data, `.arc` archives, scripts, artwork, fonts, audio, videos, or translations. You must supply your own legally obtained copy of *Subarashiki Hibi* / *Wonderful Everyday ~Diskontinuierliches Dasein~*.

A dedicated macOS (Apple Silicon / Metal) build of **ethornell-rs** tuned for *Subarashiki Hibi* / *Wonderful Everyday* across Japanese, English, and CJK / localized editions:

- **Independent Native Apple Metal 2D Renderer**: Direct `objc2-metal` backend without `wgpu`, with completion-tracked staging blits, GPU screen filters, and single-copy archive image uploads (releases immutable CPU texture copies after GPU upload to keep memory low).
- **Native AVFoundation Hardware Movie Playback**: Drops bundled software MPEG/Flash/video decoders on macOS and decodes hardware-accelerated HEVC/H.264 `.mp4` files from `<game_dir>/movies/` via Apple VideoToolbox / AVFoundation.
- **Zero-Conversion Automatic Script Encoding Detection**: Automatically detects per-script encodings across **Shift-JIS (CP932)**, **UTF-8 (with or without BOM — including mixed UTF-8 BOM + CP932 Chinese patches)**, **GBK/GB18030 (CP936)**, **Big5 (CP950)**, and **Windows-1252 (CP1252)** — including half-translated mixed-encoding archives — without requiring manual script conversion or `--text-encoding` flags.
- **Universal Multi-Script System Font Fallback**: Works out of the box on macOS with zero custom fonts required. Built-in Apple CoreText fallback (`CTFontCreateForString`) seamlessly resolves missing glyphs across English/Latin, Japanese, Simplified & Traditional Chinese, Korean, Cyrillic, Greek, and symbols on both Metal GPU and CPU pipelines. Automatically detects and skips legacy Shift-JIS codepoint-hijacked patch fonts (e.g. `SubahibiFont` / `素晴字体`), and optionally lets you pick any custom system font or `.ttf`/`.otf` via `[display] font` in `config.toml`.
- **Multilingual JP-Primary Bilingual + Full-Kanji Furigana Overlay (`Cmd+L`)**: Optional non-destructive runtime overlay (zero modification to `.arc` files, 100% save compatibility) supporting any secondary subtitle language (English, Chinese, etc.):
  - Live `Cmd+L` cycling: **Bilingual (JP + Full Furigana + Secondary Subtitle)** → **Japanese + Full Furigana** → **Original Script**.
  - Synchronized typewriter reveal animation for both progressive compound-kanji furigana and secondary subtitles.
  - Proportional glyph measurement with clean word-boundary wrapping for English/Latin subtitles, kinsoku rules for CJK, and adaptive font-size scaling for longer multi-line translations in ADV and NVL scenes.
  - Contrast-adaptive furigana palette (Deep Sky Cerulean `#1E4D7B` + white halo on light ADV dialogue boxes; Soft Sky Ice `#9CD2FF` + dark halo on dark NVL narration / choice banners; configurable via `[bilingual] ruby_color`).
  - Bidirectional universal dictionary TSV format: one generated `subahibi_bilingual.tsv` works on both translated-archive builds and untouched Japanese `.arc` installs.
- **Retina Speaker Name Box**: Routes `Graph92:9C` → `Graph92:89` speaker name text through the same 2x Retina GPU text pipeline, dialogue scale, glow, and speaker furigana as the dialogue body.
- **Zero-Config Subahibi Game Profile + Structured `config.toml`**:
  - Engine auto-detects `Subarashikihibi*` from `system.arc:ipl._bp` and enables Subahibi-specific fixes (config screen fix, calibrated volume curve, `0.85x` dialogue scale, Space-hold no-skip, portable saves) and macOS defaults (Retina speaker box, edge-to-edge presentation, auto-discovery of `subahibi_bilingual.tsv`) **automatically with zero environment variables required**.
  - Optional user preferences live cleanly in `<game_dir>/config.toml` (`[game]`, `[display]`, `[input]`, `[storage]`, `[bilingual]`) — no editing `Info.plist` or re-signing the `.app`.
- **Subahibi Gameplay & macOS Polish**:
  - Holding Space behaves identically to a single press instead of triggering fast-forward (`Ctrl` still fast-forwards); configurable via `[input] no_space_skip` in `config.toml`.
  - Keyboard choice navigation fix when initial focus group is `-1`.

---

## Supported Game Editions

| Edition | Status | Notes |
| --- | --- | --- |
| **Subarashiki Hibi 15th Anniversary Edition** (JP & UTF-8 BOM TC Patch) | Verified | Full ADV/NVL, Metal filters, AVFoundation movies (`op`, `carsed`, `fsmile`, `hill`, `ed_air`), mixed UTF-8 BOM + CP932 decoding, bilingual furigana overlay, saves |
| **Subarashiki Hibi Full Voice HD (2018)** | Verified | Title, CONFIG, LOAD, ADV/NVL, Retina speaker box, and all 5 `.mpg` movies verified |
| **Wonderful Everyday (English Steam / JAST USA)** & GBK / Big5 / UTF-8 localized `.arc` editions | Supported | Per-script automatic encoding detection (UTF-8 / Windows-1252 / CP932 / GBK / Big5), proportional English word-wrapped subtitles + CJK kinsoku wrapping, and multi-script CoreText font fallback |

> **Legacy Windows `.exe`/DLL Hook Patches (e.g., HD Chinese Repacks)**: External Windows-only hook wrappers (such as `BGI-CHS.exe` / `BGI_patch.exe` loading external hook archives like `fcxzzd.arc` or codepoint-remapped `font.ttf` files) cannot be executed natively on macOS; the engine ignores the `.exe` wrapper and reads the underlying standard BGI `.arc` archives directly (and automatically skips codepoint-hijacked fonts like `SubahibiFont` / `素晴字体`). Because `subahibi_bilingual.tsv` is bidirectional, dropping a generated dictionary into an untouched Japanese `.arc` install still gives you full-kanji furigana plus Chinese or English bilingual subtitles non-destructively.
>
> **Save Compatibility Note (Full Voice HD → 15th Anniversary)**: Global progress (`BGI.gdb`, `BURIKO GDB 3.00` — unlocked CG/BGM/EXTRA gallery, *Knockin' on heaven's door*, and seen-text flags) shares the same format and can be merged safely. Individual mid-scene `.sud` save slots are **not** cross-compatible between Full Voice HD (BGI 1.6x `scrmain._bp`) and 15th Anniversary (BGI 2.x compact `scrmain._bp`).

---

## Quick Deploy with an LLM Coding Agent

If you use an AI coding agent (Claude Code, Codex, Antigravity, Cursor, etc.), paste the prompt below and fill in `<GAME_DIR>` (and optionally `<JP_GAME_DIR>` / `<TL_GAME_DIR>` if you want the JP-primary bilingual + furigana overlay):

```text
Please deploy the Subahibi-optimized macOS Metal Ethornell engine from https://github.com/diyuwajueji1/ethornell-subahibi for my local copy of Subarashiki Hibi / Wonderful Everyday at:
  GAME_DIR="<REPLACE_WITH_YOUR_GAME_DIR>"
(Optional, only if you want JP-primary bilingual + full-kanji furigana mode and have both a Japanese copy and a localized copy, or just a Japanese copy for --jp-only furigana:)
  JP_GAME_DIR="<OPTIONAL_JP_GAME_DIR_OR_LEAVE_EMPTY>"
  TL_GAME_DIR="<OPTIONAL_LOCALIZED_GAME_DIR_OR_LEAVE_EMPTY>"

Follow these exact requirements without modifying any original .arc files or existing saves in GAME_DIR:
1. Verify prerequisites on macOS (Apple Silicon): Xcode Command Line Tools, Rust toolchain (cargo), and ffmpeg (install via Homebrew if missing).
2. Clone this repo and build the release binary:
     cargo build --release -p ethornell-cli
3. CRITICAL — Video Transcoding for Apple AVFoundation:
   This macOS build uses native AVFoundation hardware movie decoding and does NOT include software MPEG-1/DirectShow decoders.
   - Discover all .mpg movie entries inside GAME_DIR using:
       ./target/release/ethornell resource-list --game "$GAME_DIR" | grep -i '\.mpg'
     (Typically: op.mpg, carsed.mpg, fsmile.mpg, hill.mpg, ed_air.mpg.)
   - Extract each .mpg to a temporary directory via `./target/release/ethornell resource-read --game "$GAME_DIR" --name "<name>" --out "/tmp/<name>"`.
   - Transcode each extracted movie into "$GAME_DIR/movies/<lowercase_stem>.mp4" with hardware-compatible HEVC (`-c:v hevc_videotoolbox -tag:v hvc1 -pix_fmt yuv420p -q:v 65`) or H.264 (`-c:v h264_videotoolbox -pix_fmt yuv420p -b:v 8M`), AAC-LC audio (`-c:a aac -ar 48000 -ac 2 -b:a 192k`), and `-movflags +faststart`. Verify every output MP4 with `ffprobe` and clean up temporary .mpg files.
4. Fonts & Script Encoding:
   No script conversion and no custom font files are required — the engine auto-detects script encodings (Shift-JIS, UTF-8, Windows-1252, GBK, Big5) and uses macOS CoreText multi-script system font fallback out of the box. (Only configure `[display] font = "..."` in `$GAME_DIR/config.toml` if I ask for a specific aesthetic font.)
5. Optional Bilingual / Furigana Dictionary:
   - If both JP_GAME_DIR and TL_GAME_DIR are provided, generate a universal bidirectional `subahibi_bilingual.tsv` using `uv run --with fugashi --with unidic-lite --with pykakasi python3 tools/build_bilingual_dict.py --jp-game "$JP_GAME_DIR" --tl-game "$TL_GAME_DIR" --ethornell ./target/release/ethornell --out "$APP_RES/subahibi_bilingual.tsv"`.
   - If only JP_GAME_DIR is provided and I want furigana, run the same script with `--jp-only`.
6. Build `/Applications/Subahibi.app`:
   - Place the compiled binary at `Contents/MacOS/ethornell-macos` and a tiny Mach-O launcher executable at `Contents/MacOS/Subahibi` that execs `ethornell-macos "$GAME_DIR"`.
   - Place `subahibi_bilingual.tsv` (if generated) in `Contents/Resources/subahibi_bilingual.tsv` (or `$GAME_DIR/subahibi_bilingual.tsv`) — the engine auto-discovers it with zero env vars.
   - Keep `Contents/Info.plist` minimal (`CFBundleIdentifier`, `CFBundleExecutable`, `NSHighResolutionCapable=true`) — do NOT pile `ETHORNELL_*` env vars into `LSEnvironment`; Subahibi defaults are built into the engine profile and user overrides belong in `$GAME_DIR/config.toml`.
   - Ad-hoc codesign INSIDE-OUT (do NOT pass `--deep` on the outer `.app`, so macOS LaunchServices and audio tools like SoundSource identify the app properly):
       codesign --force --sign - --identifier local.subahibi.ethornell "/Applications/Subahibi.app/Contents/MacOS/ethornell-macos"
       codesign --force --sign - --identifier local.subahibi.ethornell "/Applications/Subahibi.app/Contents/MacOS/Subahibi"
       codesign --force --sign - "/Applications/Subahibi.app"
       codesign --verify --deep --strict "/Applications/Subahibi.app"
       /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "/Applications/Subahibi.app"
7. Run a quick headless smoke test against an isolated temporary shadow directory (hardlinking .arc files and BGI.exe, never writing to GAME_DIR's UserData) to confirm the title screen and text rendering work, then clean up all temporary files.
```

---

## Manual Installation Guide (macOS)

### 1. Prerequisites

- macOS on Apple Silicon (Metal GPU + VideoToolbox)
- Xcode Command Line Tools (`xcode-select --install`)
- Rust toolchain (`rustup` / `cargo`)
- `ffmpeg` (for video transcoding): `brew install ffmpeg`
- Optional for bilingual / furigana dictionary generation: `uv` (`brew install uv`)

### 2. Build the Engine

```sh
git clone https://github.com/diyuwajueji1/ethornell-subahibi.git
cd ethornell-subahibi
cargo build --release -p ethornell-cli
```

The compiled binary is at `./target/release/ethornell`.

### 3. Transcode In-Game Movies (Important — Do Not Skip!)

This macOS build intentionally strips bundled software MPEG-1 / WMV / DirectShow decoders in favor of native Apple **AVFoundation** hardware decoding (`crates/ethornell-app/src/mac_av_movie.rs`). Without transcoded `.mp4` files in `<GAME_DIR>/movies/`, opening/ending movies will be skipped or fail to play.

1. List all `.mpg` movie resources packed in your game archives:

```sh
GAME_DIR="/path/to/your/Subahibi"
./target/release/ethornell resource-list --game "$GAME_DIR" | grep -i '\.mpg'
```

In *Subahibi*, there are typically 5 movies: `op.mpg`, `carsed.mpg`, `fsmile.mpg`, `hill.mpg`, and `ed_air.mpg`.

2. Extract and transcode each movie into `<GAME_DIR>/movies/<stem>.mp4`:

```sh
mkdir -p "$GAME_DIR/movies" /tmp/subahibi-mpg

for name in op.mpg carsed.mpg fsmile.mpg hill.mpg ed_air.mpg; do
  stem="${name%.*}"
  ./target/release/ethornell resource-read \
    --game "$GAME_DIR" --name "$name" --out "/tmp/subahibi-mpg/$name"

  # Option A: HEVC via Apple VideoToolbox (smaller files, sharp, native Apple Silicon HW decode)
  # IMPORTANT: `-tag:v hvc1` and `-pix_fmt yuv420p` are REQUIRED for AVFoundation compatibility!
  ffmpeg -y -i "/tmp/subahibi-mpg/$name" \
    -c:v hevc_videotoolbox -tag:v hvc1 -pix_fmt yuv420p -q:v 65 \
    -c:a aac -ar 48000 -ac 2 -b:a 192k \
    -movflags +faststart \
    "$GAME_DIR/movies/${stem}.mp4"
done

rm -rf /tmp/subahibi-mpg
```

> **Encoding pitfalls to avoid**:
> - **Always include `-pix_fmt yuv420p`**: 10-bit or 4:2:2 pixel formats can fail or fall back awkwardly in AVFoundation pixel buffers.
> - **For HEVC, always include `-tag:v hvc1`**: Apple AVFoundation rejects `hev1`-tagged MP4 streams. If you prefer H.264 instead, use `-c:v h264_videotoolbox -pix_fmt yuv420p -b:v 8M`.
> - **Always re-encode audio to AAC-LC (`-c:a aac -ar 48000 -ac 2`)**: Original MPEG-1 Layer II (`mp2`) audio tracks in `.mpg` streams will not play reliably in MP4 under AVFoundation.
> - **Always include `-movflags +faststart`**: Avoids startup stalls when AVFoundation opens the movie.
> - **Filename rule**: The engine resolves `<resource>.mpg` to `<GAME_DIR>/movies/<lowercase_stem>.mp4` (or `.mov`).

### 4. Fonts & Text Encoding (Zero Setup Required)

- **Automatic Encoding Detection**: By default, each scenario script is automatically detected across Shift-JIS (CP932), UTF-8 (with or without BOM), Windows-1252, GBK/GB18030, and Big5. You do **not** need to convert game scripts or pass `--text-encoding` (though you can still force an explicit encoding in `config.toml` or CLI if desired).
- **Automatic Multi-Script Fonts**: Out of the box, the engine uses macOS system fonts with CoreText fallback across English/Latin, Japanese, Simplified/Traditional Chinese, Korean, and symbols — no custom or merged `.ttf` required. If you want a custom look, drop any `.ttf`/`.otf` in `$GAME_DIR` or set `[display] font = "Hiragino Mincho ProN"` (family name, PostScript name, or file path) in `$GAME_DIR/config.toml`; CoreText automatically fills any glyphs not present in your chosen font.

### 5. Optional: Generate Bilingual + Full-Kanji Furigana Dictionary

If you own both a Japanese copy and a localized copy (English, Simplified/Traditional Chinese, etc.), generate a universal bidirectional lookup TSV without modifying any `.arc` files:

```sh
uv run --with fugashi --with unidic-lite --with pykakasi \
  python3 tools/build_bilingual_dict.py \
    --jp-game "/path/to/Subahibi_JP_Original" \
    --tl-game "/path/to/Wonderful_Everyday_EN_or_Localized" \
    --ethornell ./target/release/ethornell \
    --out ./subahibi_bilingual.tsv
```

Place `subahibi_bilingual.tsv` directly in your game folder (or inside `Subahibi.app/Contents/Resources/`) — the engine auto-discovers it with no extra configuration. Because the generated TSV is bidirectional, the exact same file works whether you launch the localized copy or the untouched Japanese copy.

If you only own a **Japanese edition** and want full-kanji furigana without a secondary subtitle, pass `--jp-only`:

```sh
uv run --with fugashi --with unidic-lite --with pykakasi \
  python3 tools/build_bilingual_dict.py \
    --jp-game "/path/to/Subahibi_JP" \
    --jp-only \
    --ethornell ./target/release/ethornell \
    --out "$GAME_DIR/subahibi_bilingual.tsv"
```

You can also pass `--glossary custom_names.json` for character-specific readings and `--choices-tsv choices.tsv` for untranslated choice banner overlays (see [`tools/build_bilingual_dict.py`](./tools/build_bilingual_dict.py)).

### 6. Run from Terminal or Package as a macOS `.app`

**Quick CLI launch** (zero flags or env vars required):

```sh
./target/release/ethornell "/path/to/your/Subahibi"
```

**macOS `.app` Bundle & Ad-Hoc Codesigning (SoundSource / LaunchServices Friendly)**:

When packaging as `/Applications/Subahibi.app`:
1. Put `ethornell` at `Contents/MacOS/ethornell-macos` and a small compiled C launcher at `Contents/MacOS/Subahibi` that `execv`s `ethornell-macos` with your game directory (using a native Mach-O launcher rather than a shell script ensures macOS privacy/audio routing tools like SoundSource identify the bundle correctly).
2. Put `subahibi_bilingual.tsv` (optional) in `Contents/Resources/subahibi_bilingual.tsv`. Keep `Contents/Info.plist` clean without `LSEnvironment` bloat — customize any preferences in `<GAME_DIR>/config.toml`.
3. Sign **inside-out** with a consistent `--identifier` and **do not** use `--deep` on the outer `.app`:

```sh
codesign --force --sign - --identifier local.subahibi.ethornell "/Applications/Subahibi.app/Contents/MacOS/ethornell-macos"
codesign --force --sign - --identifier local.subahibi.ethornell "/Applications/Subahibi.app/Contents/MacOS/Subahibi"
codesign --force --sign - "/Applications/Subahibi.app"
codesign --verify --deep --strict "/Applications/Subahibi.app"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "/Applications/Subahibi.app"
```

---

## Configuration (`config.toml`) & Shortcuts

All Subahibi defaults work out of the box without creating a `config.toml`. To customize any setting without touching `Info.plist` or re-signing the app, create `<GAME_DIR>/config.toml`:

```toml
[game]
nls = "auto"                # "auto" (default) | "sjis" | "utf8" | "cp1252" | "gbk" | "big5"

[display]
# font = "Hiragino Mincho ProN"  # optional system font name or path to .ttf/.otf/.ttc
dialogue_scale = 0.85       # 0.75..=1.0 (default 0.85 for Subahibi)
edge_to_edge = true         # borderless macOS presentation (default true on macOS)
retina_window_text = true   # 2x Retina GPU speaker name box (default true on macOS)

[input]
no_space_skip = true        # hold Space = single tap; Ctrl fast-forwards (default true for Subahibi)

[storage]
portable = true             # keep UserData & BGI.gdb in game dir (default true for Subahibi)

[bilingual]
# dict = "subahibi_bilingual.tsv"  # optional; auto-discovered from game dir or .app/Contents/Resources/
mode = "bilingual"          # "bilingual" | "jp" | "original"
ruby_color = "auto"         # "auto" (adaptive sky blue) or "#RRGGBB"
```

> CLI/testing note: `ETHORNELL_*` environment variables (`ETHORNELL_FONT`, `ETHORNELL_BILINGUAL_DICT`, `ETHORNELL_BILINGUAL_MODE`, `ETHORNELL_RUBY_COLOR`, `ETHORNELL_DIALOGUE_SCALE`, etc.) still work as one-off CLI overrides when scripting or debugging, but are never needed for normal deployment.

**macOS Shortcuts**:
- `Cmd+L`: Live-cycle bilingual mode on the current line (`Bilingual + Furigana` → `JP + Furigana` → `Original`).
- `Ctrl` (hold): Fast-forward text.
- `Space` / `Return` / Click: Advance text (with `no_space_skip = true`, holding Space acts like a single tap).

---

## Acknowledgments & License

- Upstream engine: [**xmoezzz/ethornell-rs**](https://github.com/xmoezzz/ethornell-rs) — all core BGI/Ethornell VM, archive, script, and cross-platform architecture credit belongs to the upstream authors and contributors.
- Licensed under the **Mozilla Public License Version 2.0 (MPL-2.0)** — see [`LICENSE`](./LICENSE).
