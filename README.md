# ethornell-subahibi (macOS Native Metal Fork)

> **Upstream & License**: This repository is a Subahibi-focused macOS fork of [`xmoezzz/ethornell-rs`](https://github.com/xmoezzz/ethornell-rs), preserving the complete upstream Git history and distributed under the original **Mozilla Public License Version 2.0 (MPL-2.0)** (see [`LICENSE`](./LICENSE)).
>
> **Engine Only**: This repository contains **only** the open-source engine and generic helper tools. It does **not** include any copyrighted game data, `.arc` archives, scripts, artwork, fonts, audio, videos, or translations. You must supply your own legally obtained copy of *Subarashiki Hibi* (*素晴らしき日々 ～不連続存在～*).

A dedicated macOS (Apple Silicon / Metal) build of **ethornell-rs** tuned specifically for *Subarashiki Hibi* (*Wonderful Everyday*):

- **Independent Native Apple Metal 2D Renderer**: Direct `objc2-metal` backend without `wgpu`, with completion-tracked staging blits, GPU screen filters, and single-copy archive image uploads (releases immutable CPU texture copies after GPU upload to keep memory low).
- **Native AVFoundation Hardware Movie Playback**: Drops bundled software MPEG/Flash/video decoders on macOS and decodes hardware-accelerated HEVC/H.264 `.mp4` files from `<game_dir>/movies/` via Apple VideoToolbox / AVFoundation.
- **Mixed UTF-8 BOM + CP932 Script Support**: Seamlessly decodes Traditional/Simplified Chinese patches that mix UTF-8 BOM strings with legacy CP932 system files.
- **JP-Primary Bilingual + Full-Kanji Furigana Overlay (`Cmd+L`)**: Optional non-destructive runtime overlay (zero modification to `.arc` files, 100% save compatibility) supporting:
  - Live `Cmd+L` cycling: **Bilingual (JP + Full Furigana + CN Subtitle)** → **Japanese + Full Furigana** → **Original Script**.
  - Contrast-adaptive furigana palette (Deep Sky Cerulean `#1E4D7B` + white halo on light ADV dialogue boxes; Soft Sky Ice `#9CD2FF` + dark halo on dark NVL narration / choice banners; overrideable via `ETHORNELL_RUBY_COLOR`).
  - Automatic furigana de-overlapping and steady CN subtitle placement during typewriter reveal.
  - Optional furigana + translation overlays for untranslated choice banner images.
- **Retina Speaker Name Box**: Routes `Graph92:9C` → `Graph92:89` speaker name text through the same 2x Retina GPU text pipeline, dialogue scale (`ETHORNELL_DIALOGUE_SCALE`), glow, and speaker furigana as the dialogue body.
- **Zero-Config Subahibi Game Profile + Structured `config.toml`**:
  - Engine auto-detects `Subarashikihibi*` from `system.arc:ipl._bp` and enables Subahibi-specific fixes (config screen fix, calibrated volume curve, `0.85x` dialogue scale, Space-hold no-skip, portable saves) and macOS defaults (Retina speaker box, edge-to-edge presentation, auto-discovery of `subahibi_bilingual.tsv`) **automatically with zero environment variables required**.
  - Optional user preferences live cleanly in `<game_dir>/config.toml` (`[display]`, `[input]`, `[storage]`, `[bilingual]`) — no editing `Info.plist` or re-signing the `.app` just to tweak font scale or furigana color.
- **Subahibi Gameplay & macOS Polish**:
  - Holding Space behaves identically to a single press instead of triggering fast-forward (`Ctrl` still fast-forwards); configurable via `[input] no_space_skip` in `config.toml`.
  - Keyboard choice navigation fix when initial focus group is `-1`.
  - Subahibi config menu fix, perceptual volume curve calibration, and edge-to-edge macOS presentation built into the game profile.

---

## Supported Game Editions

| Edition | Status | Notes |
| --- | --- | --- |
| **素晴らしき日々 15th Anniversary Edition** (JP & UTF-8 BOM TC Patch) | Verified | Full ADV/NVL, Metal filters, AVFoundation movies (`op`, `carsed`, `fsmile`, `hill`, `ed_air`), bilingual furigana overlay, saves |
| **素晴らしき日々 Full Voice HD (2018)** | Verified | Title, CONFIG (`ETHORNELL_SUBAHIBI_CONFIG_FIX=1`), LOAD, ADV/NVL, Retina speaker box, and identical 5 `.mpg` movies verified. Note: legacy Win32 hook-based CN patches (e.g. `BGI_patch.exe` + `fcxzzd.arc`) are Windows-only DLL/EXE hooks and are ignored; the engine runs the underlying Japanese `data01*.arc` cleanly (and supports `--jp-only` full-kanji furigana generation). |

> **Save Compatibility Note (HD → 15th)**:
> Global progress (`BGI.gdb`, `BURIKO GDB 3.00` — unlocked CG/BGM/EXTRA gallery, `Knockin' on heaven's door`, and seen-text flags) shares the same format between Full Voice HD and 15th Anniversary and can be merged safely. Individual mid-scene `.sud` save slots are **not** cross-compatible between Full Voice HD (BGI 1.6x `scrmain._bp`) and 15th Anniversary (BGI 2.x compact `scrmain._bp`), especially if saved under Windows font-remapped hook patches.

---

## Quick Deploy with an LLM Coding Agent

If you use an AI coding agent (Claude Code, Codex, Antigravity, Cursor, etc.), copy and paste the prompt below and replace `<GAME_DIR>` (and optionally `<JP_BACKUP_DIR>` if you want the JP-primary bilingual + furigana overlay):

```text
Please deploy the Subahibi-optimized macOS Metal Ethornell engine from this repository (https://github.com/diyuwajueji1/ethornell-subahibi) for my local copy of Subahibi at:
  GAME_DIR="<REPLACE_WITH_YOUR_GAME_DIR>"
(Optional, only if I also have an unpatched Japanese copy for JP-primary bilingual + furigana mode:)
  JP_BACKUP_DIR="<OPTIONAL_JP_GAME_DIR_OR_LEAVE_EMPTY>"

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
4. Font check:
   Ensure a CJK font covering both Japanese and the patch's Chinese characters (e.g., Traditional Chinese + Japanese) is available and configured via `ETHORNELL_FONT`.
5. Optional Bilingual JP+Furigana Dictionary:
   If JP_BACKUP_DIR is provided, run `tools/build_bilingual_dict.py` with `uv run --with fugashi --with unidic-lite --with pykakasi` to generate `subahibi_bilingual.tsv` and place it inside the app bundle's `Contents/Resources/`.
6. Build `/Applications/Subahibi.app`:
   - Place the compiled binary at `Contents/MacOS/ethornell-macos` and a tiny Mach-O launcher executable at `Contents/MacOS/Subahibi` that execs `ethornell-macos --text-encoding cp932 "$GAME_DIR"` (if a custom font is needed, set `ETHORNELL_FONT` or place the `.ttf` directly in `$GAME_DIR`).
   - Place `subahibi_bilingual.tsv` (if generated) in `Contents/Resources/subahibi_bilingual.tsv` (or `$GAME_DIR/subahibi_bilingual.tsv`) — the engine auto-discovers it with zero env vars.
   - Keep `Contents/Info.plist` minimal (`CFBundleIdentifier`, `CFBundleExecutable`, `NSHighResolutionCapable=true`) — do NOT pile `ETHORNELL_*` env vars into `LSEnvironment`; Subahibi defaults are built into the engine profile and user overrides belong in `$GAME_DIR/config.toml`.
   - Ad-hoc codesign INSIDE-OUT (do NOT pass `--deep` on the outer `.app`, so macOS LaunchServices and audio tools like SoundSource identify the app properly):
       codesign --force --sign - --identifier local.subahibi.ethornell "/Applications/Subahibi.app/Contents/MacOS/ethornell-macos"
       codesign --force --sign - --identifier local.subahibi.ethornell "/Applications/Subahibi.app/Contents/MacOS/Subahibi"
       codesign --force --sign - "/Applications/Subahibi.app"
       codesign --verify --deep --strict "/Applications/Subahibi.app"
       /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "/Applications/Subahibi.app"
7. Run a quick headless smoke test against an isolated temporary shadow directory (hardlinking .arc files, never writing to GAME_DIR's UserData) to confirm the title screen and text rendering work, then clean up all temporary files.
```

---

## Manual Installation Guide (macOS)

### 1. Prerequisites

- macOS on Apple Silicon (Metal GPU + VideoToolbox)
- Xcode Command Line Tools (`xcode-select --install`)
- Rust toolchain (`rustup` / `cargo`)
- `ffmpeg` (for video transcoding): `brew install ffmpeg`
- Optional for bilingual furigana dictionary generation: `uv` (`brew install uv`)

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

### 4. Font & Text Encoding

- Point `ETHORNELL_FONT` to a `.ttf`/`.otf` font that covers both Japanese kanji/kana and your patch's Chinese character set (e.g., if your patch uses Traditional Chinese, make sure the font includes Traditional Chinese glyphs so no characters render blank).
- Pass `--text-encoding cp932` when launching. Strings starting with a UTF-8 BOM (`\xEF\xBB\xBF`, used by modern Chinese patches) are automatically decoded as UTF-8 alongside CP932 system files.

### 5. Optional: Generate Bilingual JP-Primary + Full-Kanji Furigana Dictionary

If you own both the original Japanese version and a Chinese-patched version, you can generate a runtime lookup TSV without modifying any `.arc` files:

```sh
uv run --with fugashi --with unidic-lite --with pykakasi \
  python3 tools/build_bilingual_dict.py \
    --jp-game "/path/to/Subahibi_JP_Original" \
    --cn-game "/path/to/Subahibi_CN_Patched" \
    --ethornell ./target/release/ethornell \
    --out ./subahibi_bilingual.tsv
```

Then place `subahibi_bilingual.tsv` directly in your game folder (or inside `Subahibi.app/Contents/Resources/`) — the engine auto-discovers it automatically with no extra configuration.

If you are playing an **unpatched Japanese edition** (such as Japanese Full Voice HD or Japanese 15th Anniversary) and want full-kanji furigana without a Chinese subtitle, pass `--jp-only`:

```sh
uv run --with fugashi --with unidic-lite --with pykakasi \
  python3 tools/build_bilingual_dict.py \
    --jp-game "/path/to/Subahibi_JP" \
    --jp-only \
    --ethornell ./target/release/ethornell \
    --out "$GAME_DIR/subahibi_bilingual.tsv"
```

And set `mode = "jp"` under `[bilingual]` in `$GAME_DIR/config.toml` (or press `Cmd+L` in-game).

You can also pass `--glossary custom_names.json` for character-specific readings and `--choices-tsv choices.tsv` for untranslated choice banner overlays (see header docstring in [`tools/build_bilingual_dict.py`](./tools/build_bilingual_dict.py)).

### 6. Run from Terminal or Package as a macOS `.app`

**Quick CLI launch** (zero env vars required when font & `subahibi_bilingual.tsv` sit in `$GAME_DIR`):

```sh
./target/release/ethornell --text-encoding cp932 "/path/to/your/Subahibi"
```

**macOS `.app` Bundle & Ad-Hoc Codesigning (SoundSource / LaunchServices Friendly)**:

When packaging as `/Applications/Subahibi.app`:
1. Put `ethornell` at `Contents/MacOS/ethornell-macos` and a small compiled C launcher at `Contents/MacOS/Subahibi` that `execv`s `ethornell-macos` with `--text-encoding cp932` and your game directory (using a native Mach-O launcher rather than a shell script ensures macOS privacy/audio routing tools like SoundSource identify the bundle correctly).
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
nls = "cp932"               # legacy BCS encoding (UTF-8 BOM strings auto-detected)

[display]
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
