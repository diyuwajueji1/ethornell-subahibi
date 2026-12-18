# Architecture Notes

This document summarizes the macOS- and *Subarashiki Hibi*-specific subsystems in `ethornell-subahibi` relative to upstream [`xmoezzz/ethornell-rs`](https://github.com/xmoezzz/ethornell-rs).

## 1. Native Metal 2D Renderer (`crates/ethornell-render/src/metal_renderer.rs`)

On macOS (`cfg(all(target_os = "macos", not(feature = "native-gpu")))`), `ethornell-render` compiles a direct `objc2-metal` backend instead of `wgpu`.

- **Command Encoding & Memory Hygiene**: Frame presentation (`render`), crossfade composition (`compose_crossfade`), staging texture blits (`update_rgba_with_opaque`), and YUV movie conversion (`upload_movie_yuv420`) each wrap Metal command buffer creation and Objective-C temporary objects inside `objc2::rc::autoreleasepool`.
- **In-Flight Tracking & Staging Pool**: `SubmissionTracker` attaches a Metal completion handler (`addCompletedHandler`) per committed command buffer and advances an atomic `completed_id`. `BufferPool` only recycles a staging/vertex slot once `slot.last_submission <= tracker.completed()`, eliminating CPU/GPU overwrite races.
- **Single-Copy Archive Image Uploads**: Both branches of `update_rgba_with_opaque` (idle `replaceRegion` and in-flight staging-buffer copy + blit) copy `&image.rgba` synchronously before returning. `frame_presenter.rs` can therefore release immutable CPU archive image buffers (`release_uploaded_archive_image`) immediately after upload with no synchronization race.
- **GPU Screen Filters & Crossfades**: BGI tint/fade/mosaic/mask-wipe filters and sprite crossfades run as fullscreen Metal fragment passes (`screen_filter_fs` in `metal_shaders.metal`) rather than CPU pixel loops.
- **Glyph Reuse & Memory-Pressure Trimming**: Rasterized glyph bitmaps are cached across incremental typewriter reveal prefixes, and a macOS dispatch memory-pressure listener trims idle Metal staging/vertex buffers when the system reports memory pressure.

## 2. Movie Playback

- All five *Subarashiki Hibi* movies (`op.mpg`, `carsed.mpg`, `fsmile.mpg`, `hill.mpg`, `ed_air.mpg`) in both Full Voice HD (2018) and 15th Anniversary are identical MPEG-1 (`1280×960`, `yuv420p`) + MP2 (`48 kHz`, stereo, `192 kbps`) streams.
- By default (`[video] hardware_override = false`), the engine plays the original `.arc` MPEG-1 + MP2 streams directly in bounded chunks: the first pass probes duration and gathers the compressed MP2 soundtrack for the streaming audio backend, while Rust decodes MPEG-1 video on demand and uploads its YUV420 planes to the Metal BT.601 shader (`movie_yuv_fs`).
- When `[video] hardware_override = true` is explicitly enabled (or `ETHORNELL_MAC_AV_MOVIE=1`), the engine first looks for a local `.mp4`/`.mov` override (`<game_dir>/movies/<stem>.mp4`, then `<game_dir>/<stem>.mp4`) and plays it with `AVPlayer` and `AVPlayerItemVideoOutput`, falling back to the original archive stream if the override is absent or unplayable.
- Decoded `CVPixelBufferRef` frames are wrapped in an RAII `CvPixelBuffer` handle and bound directly to Metal textures via `CVMetalTextureCacheCreateTextureFromImage` (`CvMetalTextureCache` / `CvMetalTexture` RAII wrappers in `metal_renderer.rs`), avoiding CPU readback.

## 3. CoreText Multi-Script Fallback (`crates/ethornell-render/src/apple_font.rs`, `font_fallback.rs`)

- **Language-Aware Cascade**: `ScriptLang::infer_from_text` classifies each rendered text run as `Japanese`, `SimplifiedChinese`, `TraditionalChinese`, or `Default` (preserving `Default` for kana-free Japanese names/titles). Both layout measurement (`measure_line`) and rasterization (`rasterize_text_with_cache`) use the same inferred language hint.
- **Han Unification Discipline**: `apple_font::fallback_face` queries `CTFontCreateForStringWithLanguage` with explicit BCP-47 tags (`"ja"`, `"zh-Hans"`, `"zh-Hant"`) and script-matched base faces (`HiraginoSans-W3`, `PingFangSC-Regular`, `PingFangTC-Regular`) so glyph variants and stroke weights stay consistent regardless of the host macOS UI locale.
- **Caching**: Base `CTFontRef` handles, BCP-47 `CFStringRef` tags, loaded TTF/TTC `FontArc` faces, and resolved `(ScriptLang, char)` entries are cached across frames so typewriter reveal and fast-forward do not repeat CoreText FFI or disk reads.
- **Legacy Patch Font Guard**: `FontProvider::is_hijacked_patch_font_bytes` detects and skips legacy Shift-JIS codepoint-remapped patch fonts (e.g. `SubahibiFont` / `素晴字体`).

## 4. Automatic BCS Script Encoding Detection (`crates/ethornell-script/src/encoding_detect.rs`)

- **Game-Level Prior**: On startup (when `[game] encoding_override` / `nls` is `"auto"` or omitted), `GameEncodings::resolve_auto` samples BCS scripts from `data01*.arc` to establish a game-level prior encoding (`SHIFT_JIS`, `UTF_8`, `GBK`, `BIG5`, or `WINDOWS_1252`).
- **Per-Script Detection with Short-Script Guard**: When the VM loads an individual `BurikoCompiledScriptVer1.00` buffer (`crates/ethornell-vm/src/scenario.rs`), it checks:
  1. Explicit UTF-8 BOM (`\xEF\xBB\xBF`) strings (always decoded as UTF-8, allowing mixed UTF-8 BOM + CP932 patches).
  2. Strict UTF-8 validation across non-BOM non-ASCII strings.
  3. A minimum non-ASCII sample threshold (`16` bytes) before legacy CJK statistical scoring (`CP932` / `GBK` / `Big5`) can override the game-level prior, preventing short 2–4 kanji system/menu scripts from flipping encodings. Explicit Shift-JIS kana or high-ASCII CP1252 Western prose bypasses the CJK guard cleanly.
- **Escape Hatch**: Setting `[game] encoding_override = "sjis" | "gbk" | "big5" | "cp1252" | "utf8"` (or legacy `nls`) disables heuristics completely and locks scenario decoding to the specified codepage.

## 5. Text Overlay Boundary & Retina Speaker Box (`crates/ethornell-app/src/bilingual.rs`)

- **Isolated State**: Optional bilingual subtitles and kanji furigana live inside `bilingual::TextOverlay`, stored as a single field on `RuntimeTraceApi`. When no dictionary is loaded or `mode` is `Original`, all overlay queries return `None` / no-ops and core BGI text rendering runs unmodified.
- **Retina Speaker Box (`Graph92:9C` → `Graph92:89`)**: In *Subahibi*, speaker names are drawn onto a scratch bitmap (`Graph92:9C`) and composited onto the dialogue window (`Graph92:89`). When `retina_window_text` is enabled (macOS default), the engine records the text overlay metadata and draws the speaker name (and optional speaker furigana) through the 2x Retina GPU `DrawText` path instead of blitting 1x CPU pixels, preserving the active speaker overlay across `Graph90:86` window-skin backing rebinds (such as returning from the CONFIG screen).
- **Progressive Typewriter Reveal**: Compound kanji furigana and secondary subtitles track `text_runtime.reveal_fraction()` so readings and translations appear in sync with the main dialogue line.

## 6. Subahibi Profile & Save Format Notes

- **Game Profile (`crates/ethornell-app/src/app_settings.rs`)**: Matching `Subarashikihibi*` from `system.arc:ipl._bp` activates *Subahibi* defaults (config screen layout fix, calibrated volume curve, `0.85` dialogue scale, Space-hold no-skip, portable storage, and auto-discovery of `subahibi_bilingual.tsv`) without relying on `LSEnvironment` variables in `Info.plist`.
- **Atomic Save Streams & Storage Modes (`crates/ethornell-app/src/mac_storage.rs`, `crates/ethornell-vm/src/stream_io.rs`)**:
  - Defaults to game-local storage (`[storage] portable = true`) so `BGI.gdb` and `UserData` live inside `<game_dir>`. Setting `portable = false` isolates saves under `~/Library/Application Support/Ethornell/game-<id>` (importing existing game-folder saves once on first switch).
  - Save streams (`*.sud`, `*.cad`, `*.gdb`) buffer writes and commit atomically on stream close via a sibling temporary file + `sync_all` + `rename`, preventing truncated slots on crashes or forced quits.
- **Save Compatibility (`BGI.gdb` vs `.sud`)**:
  - `BGI.gdb` (`BURIKO GDB 3.00`, storing CG/BGM/EXTRA unlocks and read-text flags) shares the same format between Full Voice HD (2018) and 15th Anniversary and can be transferred or merged.
  - Individual `.sud` save slots embed VM bytecode offsets from `scrmain._bp` and are **not** compatible between Full Voice HD (BGI 1.6x) and 15th Anniversary (BGI 2.x compact).

## 7. Standalone macOS `.app` Bundle (`crates/ethornell-app/src/mac_bundle.rs`, `tools/package_macos_app.sh`)

- `ethornell` serves directly as `CFBundleExecutable`, eliminating per-machine C launcher binaries and hardcoded paths.
- On cold `.app` launch without a CLI path, `mac_bundle::resolve_launch_game_folder` briefly pumps `kAEOpenDocuments` (`odoc`) via `NSAppleEventManager` (catching folders dropped onto the `.app` or Dock icon before `winit` takes over `NSApplicationDelegate`), then checks a per-bundle bookmark in `NSUserDefaults` (preferring `NSURLBookmarkCreationWithSecurityScope` with fallback to a standard persistent bookmark when unsigned/non-sandboxed), and finally falls back to a native `NSOpenPanel` with `.arc` presence validation.
- Holding `Option (⌥)` at launch or choosing **Change Game Folder…** from the menu bar (`mac_tools.rs`) re-opens `NSOpenPanel` and updates the saved bookmark. The menu bar also provides **Save Location…** (`Cmd+,`) and a live runtime/physical-footprint **Inspector** (`Cmd+Option+I`).

## 8. Pruned macOS-Only Crate Layout

- Non-macOS targets and dead subsystems — including `wgpu`, Ruffle Flash git dependencies, software MP4/VP9/AV1/H.264/WMV decoders, SMB/NFS `game-network`, and Android/iOS/Vita/Switch/WASM/Windows/Linux host shells — have been removed from the workspace.
- `na_mpeg2_decoder` is kept as a minimal `video-only` in-process MPEG-1 crate without optional desktop `wgpu`/`winit` binaries, keeping `Cargo.lock` at 322 crates.io packages with zero external git dependencies.
