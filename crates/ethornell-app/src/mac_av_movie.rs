//! Native macOS hardware video playback via AVFoundation + VideoToolbox +
//! CoreVideo (`CVPixelBuffer` → `CVMetalTextureCache` zero-copy Metal sampling).
//!
//! Replaces software MPEG/H.264/VP9/AV1 decoding on Apple Silicon when modern
//! `.mp4`/`.mov` movie files are placed in `<game>/movies/<stem>.mp4`.

use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};

use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

// SAFETY: Matches Apple CoreMedia's `struct CMTime { int64_t; int32_t; uint32_t; int64_t; }`.
unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[
            i64::ENCODING,
            i32::ENCODING,
            u32::ENCODING,
            i64::ENCODING,
        ],
    );
}

unsafe impl RefEncode for CMTime {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMTimeGetSeconds(time: CMTime) -> f64;
    fn CMTimeMakeWithSeconds(seconds: f64, preferred_timescale: i32) -> CMTime;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: *const c_void;
    static kCVPixelBufferMetalCompatibilityKey: *const c_void;
    fn CVPixelBufferGetWidth(pixel_buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetHeight(pixel_buffer: *mut c_void) -> usize;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

const K_CV_PIXEL_FORMAT_TYPE_32_BGRA: u32 = 0x4247_5241; // 'BGRA'
const AV_PLAYER_ACTION_AT_ITEM_END_PAUSE: isize = 1;
const AV_PLAYER_ITEM_STATUS_FAILED: isize = 2;

/// Resolve a modern hardware-decodable movie file inside `<game_root>/movies/`
/// (or `<game_root>/`) for an Ethornell movie resource name (e.g. `op.mpg` → `movies/op.mp4`).
pub(crate) fn resolve_movie_path(game_root: &Path, resource: &str) -> Option<PathBuf> {
    let trimmed = resource.trim().trim_matches(|c| c == '/' || c == '\\');
    let file_name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())?;
    let lower = stem.to_ascii_lowercase();
    let movies_dir = game_root.join("movies");
    for dir in [&movies_dir, game_root] {
        for name in [lower.as_str(), stem] {
            for ext in ["mp4", "mov", "m4v"] {
                let candidate = dir.join(format!("{name}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub(crate) struct MacAvMovie {
    player: Retained<AnyObject>,
    item: Retained<AnyObject>,
    output: Retained<AnyObject>,
    path: PathBuf,
    width: u32,
    height: u32,
    duration_ms: i32,
    position_ms: i32,
    volume: i32,
    looping: bool,
    paused: bool,
    playing: bool,
    started_playback: bool,
    frame_revision: u64,
    last_pixel_buffer: Option<*mut c_void>,
}

// SAFETY: MacAvMovie is owned and accessed exclusively on the main/runtime thread.
unsafe impl Send for MacAvMovie {}

impl std::fmt::Debug for MacAvMovie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacAvMovie")
            .field("path", &self.path)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("duration_ms", &self.duration_ms)
            .field("position_ms", &self.position_ms)
            .field("playing", &self.playing)
            .field("paused", &self.paused)
            .field("frame_revision", &self.frame_revision)
            .finish()
    }
}

impl MacAvMovie {
    pub(crate) fn open(path: PathBuf, volume: i32) -> Option<Self> {
        let path_str = path.to_str()?;
        let c_path = std::ffi::CString::new(path_str).ok()?;
        unsafe {
            let ns_str: Option<Retained<AnyObject>> =
                msg_send![class!(NSString), stringWithUTF8String: c_path.as_ptr()];
            let ns_str = ns_str?;
            let url: Option<Retained<AnyObject>> =
                msg_send![class!(NSURL), fileURLWithPath: &*ns_str];
            let url = url?;

            let asset: Option<Retained<AnyObject>> =
                msg_send![class!(AVURLAsset), assetWithURL: &*url];
            let asset = asset?;

            // Query duration synchronously from the local MP4 moov atom.
            let asset_dur: CMTime = msg_send![&*asset, duration];
            let dur_sec = CMTimeGetSeconds(asset_dur);
            let duration_ms = if dur_sec.is_finite() && dur_sec > 0.0 {
                (dur_sec * 1000.0).round() as i32
            } else {
                0
            };

            let item: Option<Retained<AnyObject>> =
                msg_send![class!(AVPlayerItem), playerItemWithAsset: &*asset];
            let item = item?;

            // Request IOSurface-backed BGRA32 frames compatible with Metal zero-copy.
            let fmt_num: Retained<AnyObject> =
                msg_send![class!(NSNumber), numberWithUnsignedInt: K_CV_PIXEL_FORMAT_TYPE_32_BGRA];
            let metal_yes: Retained<AnyObject> =
                msg_send![class!(NSNumber), numberWithBool: Bool::YES];
            let keys: [*const c_void; 2] = [
                kCVPixelBufferPixelFormatTypeKey,
                kCVPixelBufferMetalCompatibilityKey,
            ];
            let vals: [*const AnyObject; 2] = [Retained::as_ptr(&fmt_num), Retained::as_ptr(&metal_yes)];
            let attrs: Option<Retained<AnyObject>> = msg_send![
                class!(NSDictionary),
                dictionaryWithObjects: vals.as_ptr(),
                forKeys: keys.as_ptr(),
                count: 2usize
            ];
            let attrs = attrs?;

            let output_alloc: Allocated<AnyObject> = msg_send![class!(AVPlayerItemVideoOutput), alloc];
            let output: Option<Retained<AnyObject>> =
                msg_send![output_alloc, initWithPixelBufferAttributes: &*attrs];
            let output = output?;
            let _: () = msg_send![&*item, addOutput: &*output];

            let player: Option<Retained<AnyObject>> =
                msg_send![class!(AVPlayer), playerWithPlayerItem: &*item];
            let player = player?;
            let _: () = msg_send![&*player, setActionAtItemEnd: AV_PLAYER_ACTION_AT_ITEM_END_PAUSE];
            let gain = crate::native_audio_volume(volume);
            let _: () = msg_send![&*player, setVolume: gain];

            tracing::info!(
                path = %path.display(),
                duration_ms,
                volume,
                "opened native macOS AVFoundation hardware movie"
            );

            Some(Self {
                player,
                item,
                output,
                path,
                width: 1280,
                height: 960,
                duration_ms,
                position_ms: 0,
                volume,
                looping: false,
                paused: false,
                playing: false,
                started_playback: false,
                frame_revision: 0,
                last_pixel_buffer: None,
            })
        }
    }

    pub(crate) fn start(&mut self) {
        self.playing = true;
        self.paused = false;
        self.started_playback = false;
        unsafe {
            let zero = CMTimeMakeWithSeconds(0.0, 600);
            let _: () = msg_send![&*self.player, seekToTime: zero];
            let _: () = msg_send![&*self.player, play];
        }
    }

    pub(crate) fn stop(&mut self) {
        self.playing = false;
        self.paused = false;
        unsafe {
            let _: () = msg_send![&*self.player, pause];
        }
        if let Some(pb) = self.last_pixel_buffer.take() {
            unsafe { CFRelease(pb) };
        }
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        unsafe {
            if paused {
                let _: () = msg_send![&*self.player, pause];
            } else if self.playing {
                let _: () = msg_send![&*self.player, play];
            }
        }
    }

    pub(crate) fn set_volume(&mut self, volume: i32) {
        self.volume = volume;
        let gain = crate::native_audio_volume(volume);
        unsafe {
            let _: () = msg_send![&*self.player, setVolume: gain];
        }
    }

    pub(crate) fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    pub(crate) fn seek_ms(&mut self, position_ms: i32) {
        self.position_ms = position_ms.max(0);
        unsafe {
            let target = CMTimeMakeWithSeconds(self.position_ms as f64 / 1000.0, 600);
            let _: () = msg_send![&*self.player, seekToTime: target];
        }
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.playing
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub(crate) fn duration_ms(&self) -> i32 {
        self.duration_ms
    }

    pub(crate) fn position_ms(&self) -> i32 {
        self.position_ms
    }

    pub(crate) fn frame_revision(&self) -> u64 {
        self.frame_revision
    }

    pub(crate) fn pixel_buffer(&self) -> Option<(*mut c_void, u32, u32, u64)> {
        self.last_pixel_buffer
            .map(|pb| (pb, self.width, self.height, self.frame_revision))
    }

    /// Poll AVPlayerItemVideoOutput for a newly decoded VideoToolbox hardware frame
    /// and advance EOF state. Returns true if a new frame was latched.
    pub(crate) fn poll(&mut self) -> bool {
        if !self.playing {
            return false;
        }
        unsafe {
            let status: isize = msg_send![&*self.item, status];
            if status == AV_PLAYER_ITEM_STATUS_FAILED {
                let err: Option<Retained<AnyObject>> = msg_send![&*self.item, error];
                let desc = err.and_then(|e| {
                    let s: Option<Retained<AnyObject>> = msg_send![&*e, localizedDescription];
                    s.map(|ns| {
                        let c: *const c_char = msg_send![&*ns, UTF8String];
                        if c.is_null() {
                            String::new()
                        } else {
                            CStr::from_ptr(c).to_string_lossy().into_owned()
                        }
                    })
                });
                tracing::warn!(
                    path = %self.path.display(),
                    error = ?desc,
                    "AVPlayerItem failed during native macOS movie playback"
                );
                self.playing = false;
                return false;
            }

            let cur_time: CMTime = msg_send![&*self.player, currentTime];
            let cur_sec = CMTimeGetSeconds(cur_time);
            if cur_sec.is_finite() && cur_sec >= 0.0 {
                self.position_ms = (cur_sec * 1000.0).round() as i32;
                if cur_sec > 0.05 {
                    self.started_playback = true;
                }
            }

            let item_dur: CMTime = msg_send![&*self.item, duration];
            let dur_sec = CMTimeGetSeconds(item_dur);
            if dur_sec.is_finite() && dur_sec > 0.0 {
                self.duration_ms = (dur_sec * 1000.0).round() as i32;
            }

            let mut updated = false;
            let has_new: Bool = msg_send![&*self.output, hasNewPixelBufferForItemTime: cur_time];
            if has_new.as_bool() {
                let pb: *mut c_void = msg_send![
                    &*self.output,
                    copyPixelBufferForItemTime: cur_time,
                    itemTimeForDisplay: std::ptr::null_mut::<CMTime>()
                ];
                if !pb.is_null() {
                    let w = CVPixelBufferGetWidth(pb) as u32;
                    let h = CVPixelBufferGetHeight(pb) as u32;
                    if w > 0 && h > 0 {
                        self.width = w;
                        self.height = h;
                    }
                    if let Some(old) = self.last_pixel_buffer.replace(pb) {
                        CFRelease(old);
                    }
                    self.frame_revision = self.frame_revision.wrapping_add(1).max(1);
                    self.started_playback = true;
                    updated = true;
                }
            }

            let rate: f32 = msg_send![&*self.player, rate];
            let at_end = dur_sec.is_finite()
                && dur_sec > 0.05
                && cur_sec.is_finite()
                && (cur_sec >= dur_sec - 0.04
                    || (self.started_playback && !self.paused && rate == 0.0 && cur_sec >= dur_sec - 0.25));
            if at_end {
                if self.looping {
                    let zero = CMTimeMakeWithSeconds(0.0, 600);
                    let _: () = msg_send![&*self.player, seekToTime: zero];
                    let _: () = msg_send![&*self.player, play];
                } else {
                    tracing::info!(
                        path = %self.path.display(),
                        frames = self.frame_revision,
                        position_ms = self.position_ms,
                        duration_ms = self.duration_ms,
                        "native macOS AVFoundation movie reached end"
                    );
                    self.playing = false;
                }
            }
            updated
        }
    }
}

impl Drop for MacAvMovie {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_movie_path_prefers_movies_subdirectory_mp4() {
        let dir = std::env::temp_dir().join(format!(
            "ethornell-mac-av-movie-test-{}",
            std::process::id()
        ));
        let movies = dir.join("movies");
        std::fs::create_dir_all(&movies).unwrap();
        let op_mp4 = movies.join("op.mp4");
        std::fs::write(&op_mp4, b"ftyp").unwrap();

        assert_eq!(resolve_movie_path(&dir, "op.mpg"), Some(op_mp4.clone()));
        assert_eq!(resolve_movie_path(&dir, "OP.MPG"), Some(op_mp4));
        assert_eq!(resolve_movie_path(&dir, "missing.mpg"), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
