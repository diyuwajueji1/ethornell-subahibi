//! Native macOS hardware video playback via AVFoundation + VideoToolbox +
//! CoreVideo (`CVPixelBuffer` -> `CVMetalTextureCache` zero-copy Metal sampling).
//!
//! Optional hardware-accelerated override when modern `.mp4`/`.mov` movie files
//! are placed in `<game>/movies/<stem>.mp4`.

use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::rc::{Allocated, Retained, autoreleasepool};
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

// SAFETY: Layout and field types match Apple CoreMedia's `struct CMTime`
// (`int64_t value; int32_t timescale; uint32_t flags; int64_t epoch;`).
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

// SAFETY: Pointer encoding matches `CMTime *` in Apple CoreMedia headers.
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

// Opaque pointee for the Objective-C CVPixelBufferRef return type.
#[repr(C)]
struct RawCvBuffer {
    _opaque: [u8; 0],
}

// SAFETY: CoreVideo encodes CVPixelBufferRef as a pointer to __CVBuffer.
unsafe impl RefEncode for RawCvBuffer {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CVBuffer", &[]));
}

/// Owned CoreVideo `CVPixelBufferRef` released automatically on drop.
struct CvPixelBuffer(NonNull<c_void>);

impl CvPixelBuffer {
    /// Wrap a `CVPixelBufferRef` returned under the CoreFoundation Create/Copy Rule.
    ///
    /// # Safety
    /// `ptr` must either be null or a valid, owned `CVPixelBufferRef` with +1 retain count.
    unsafe fn from_owned_raw(ptr: *mut c_void) -> Option<Self> {
        NonNull::new(ptr).map(Self)
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    fn size(&self) -> (u32, u32) {
        // SAFETY: `self.0` is a live `CVPixelBufferRef` owned by `self`.
        unsafe {
            (
                CVPixelBufferGetWidth(self.0.as_ptr()) as u32,
                CVPixelBufferGetHeight(self.0.as_ptr()) as u32,
            )
        }
    }
}

impl Drop for CvPixelBuffer {
    fn drop(&mut self) {
        // SAFETY: `self.0` holds a balanced +1 CoreFoundation retain count and is released once.
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}

/// Resolve a modern hardware-decodable movie file inside `<game_root>/movies/`
/// (or `<game_root>/`) for an Ethornell movie resource name (e.g. `op.mpg` -> `movies/op.mp4`).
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
    last_pixel_buffer: Option<CvPixelBuffer>,
}

// SAFETY: `MacAvMovie` is constructed, polled, and dropped exclusively on the
// single runtime/main thread; `Send` is required only because `RuntimeTraceApi`
// is stored in `RuntimeEngine`.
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
        autoreleasepool(|_| {
            // SAFETY: All Objective-C selectors, argument types, and return types
            // match Apple's Foundation/AVFoundation/CoreMedia APIs. Temporary
            // autoreleased objects (`NSString`, `NSURL`, `NSNumber`, `NSDictionary`,
            // `AVURLAsset`) are drained at the end of this `autoreleasepool`, while
            // retained handles (`player`, `item`, `output`) are stored in `Retained`.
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
                let playable: Bool = msg_send![&*asset, isPlayable];
                if !playable.as_bool() || !dur_sec.is_finite() || dur_sec <= 0.0 {
                    tracing::warn!(path = %path.display(), "Cannot play macOS movie override");
                    return None;
                }
                let duration_ms = (dur_sec * 1000.0).round() as i32;

                let item: Option<Retained<AnyObject>> =
                    msg_send![class!(AVPlayerItem), playerItemWithAsset: &*asset];
                let item = item?;

                // Request IOSurface-backed BGRA32 frames compatible with Metal zero-copy.
                let fmt_num: Retained<AnyObject> =
                    msg_send![class!(NSNumber), numberWithUnsignedInt: K_CV_PIXEL_FORMAT_TYPE_32_BGRA];
                let metal_yes: Retained<AnyObject> =
                    msg_send![class!(NSNumber), numberWithBool: Bool::YES];
                // These CoreVideo NSString constants are Objective-C dictionary keys.
                let keys: [*const AnyObject; 2] = [
                    kCVPixelBufferPixelFormatTypeKey.cast(),
                    kCVPixelBufferMetalCompatibilityKey.cast(),
                ];
                let vals: [*const AnyObject; 2] =
                    [Retained::as_ptr(&fmt_num), Retained::as_ptr(&metal_yes)];
                let attrs: Option<Retained<AnyObject>> = msg_send![
                    class!(NSDictionary),
                    dictionaryWithObjects: vals.as_ptr(),
                    forKeys: keys.as_ptr(),
                    count: 2usize
                ];
                let attrs = attrs?;

                let output_alloc: Allocated<AnyObject> =
                    msg_send![class!(AVPlayerItemVideoOutput), alloc];
                let output: Option<Retained<AnyObject>> =
                    msg_send![output_alloc, initWithPixelBufferAttributes: &*attrs];
                let output = output?;
                let _: () = msg_send![&*item, addOutput: &*output];

                let player: Option<Retained<AnyObject>> =
                    msg_send![class!(AVPlayer), playerWithPlayerItem: &*item];
                let player = player?;
                let _: () =
                    msg_send![&*player, setActionAtItemEnd: AV_PLAYER_ACTION_AT_ITEM_END_PAUSE];
                let gain = crate::native_audio_volume(volume) as f32;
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
        })
    }

    pub(crate) fn start(&mut self) {
        self.playing = true;
        self.paused = false;
        self.started_playback = false;
        autoreleasepool(|_| {
            // SAFETY: `self.player` is a live `AVPlayer`; selectors match AVFoundation.
            unsafe {
                let zero = CMTimeMakeWithSeconds(0.0, 600);
                let _: () = msg_send![&*self.player, seekToTime: zero];
                let _: () = msg_send![&*self.player, play];
            }
        });
    }

    pub(crate) fn stop(&mut self) {
        self.playing = false;
        self.paused = false;
        autoreleasepool(|_| {
            // SAFETY: `self.player` is a live `AVPlayer`.
            unsafe {
                let _: () = msg_send![&*self.player, pause];
            }
        });
        // Dropping `CvPixelBuffer` invokes `CFRelease` automatically.
        self.last_pixel_buffer = None;
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        autoreleasepool(|_| {
            // SAFETY: `self.player` is a live `AVPlayer`.
            unsafe {
                if paused {
                    let _: () = msg_send![&*self.player, pause];
                } else if self.playing {
                    let _: () = msg_send![&*self.player, play];
                }
            }
        });
    }

    pub(crate) fn set_volume(&mut self, volume: i32) {
        self.volume = volume;
        let gain = crate::native_audio_volume(volume) as f32;
        autoreleasepool(|_| {
            // SAFETY: `self.player` is a live `AVPlayer`; `setVolume:` takes `f32`.
            unsafe {
                let _: () = msg_send![&*self.player, setVolume: gain];
            }
        });
    }

    pub(crate) fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    pub(crate) fn seek_ms(&mut self, position_ms: i32) {
        self.position_ms = position_ms.max(0);
        autoreleasepool(|_| {
            // SAFETY: `self.player` is a live `AVPlayer`; `CMTimeMakeWithSeconds` is pure C.
            unsafe {
                let target = CMTimeMakeWithSeconds(self.position_ms as f64 / 1000.0, 600);
                let _: () = msg_send![&*self.player, seekToTime: target];
            }
        });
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
            .as_ref()
            .map(|pb| (pb.as_ptr(), self.width, self.height, self.frame_revision))
    }

    /// Poll `AVPlayerItemVideoOutput` for a newly decoded VideoToolbox hardware frame
    /// and advance EOF state. Returns true if a new frame was latched.
    pub(crate) fn poll(&mut self) -> bool {
        if !self.playing {
            return false;
        }
        autoreleasepool(|_| {
            // SAFETY: `self.player`, `self.item`, and `self.output` are live retained
            // AVFoundation objects. Any autoreleased Foundation objects (e.g. `NSError`,
            // `NSString` on failure) are reclaimed before `poll()` returns.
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
                let has_new: Bool =
                    msg_send![&*self.output, hasNewPixelBufferForItemTime: cur_time];
                if has_new.as_bool() {
                    let raw_pb: *mut RawCvBuffer = msg_send![
                        &*self.output,
                        copyPixelBufferForItemTime: cur_time,
                        itemTimeForDisplay: std::ptr::null_mut::<CMTime>()
                    ];
                    if let Some(pb) = CvPixelBuffer::from_owned_raw(raw_pb.cast()) {
                        let (w, h) = pb.size();
                        if w > 0 && h > 0 {
                            self.width = w;
                            self.height = h;
                        }
                        // Replacing drops the previous `CvPixelBuffer` (calling `CFRelease`);
                        // any in-flight `CVMetalTextureRef` holds its own internal retain.
                        self.last_pixel_buffer = Some(pb);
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
                        || (self.started_playback
                            && !self.paused
                            && rate == 0.0
                            && cur_sec >= dur_sec - 0.25));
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
        })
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
