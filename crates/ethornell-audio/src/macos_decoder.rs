//! Read-only Ogg callback source for macOS Audio Toolbox. Audio decoding stays
//! on the calling loader or Kira's streaming worker, outside the device callback.
use coreaudio_sys::{
    AudioBuffer, AudioBufferList, AudioFileClose, AudioFileID, AudioFileOpenWithCallbacks,
    AudioStreamBasicDescription, ExtAudioFileDispose, ExtAudioFileGetProperty, ExtAudioFileRead,
    ExtAudioFileRef, ExtAudioFileSeek, ExtAudioFileSetProperty, ExtAudioFileWrapAudioFileID,
    kAudioFormatFlagsNativeFloatPacked, kAudioFormatLinearPCM, kExtAudioFileProperty_ClientDataFormat,
    kExtAudioFileProperty_FileDataFormat, kExtAudioFileProperty_FileLengthFrames,
};
use kira::dsp::Frame;
use kira::sound::FromFileError;
use std::{ffi::c_void, io, mem::size_of, ptr};

const BLOCK_FRAMES: usize = 4096;

pub(crate) fn is_vorbis(bytes: &[u8]) -> bool {
    if !bytes.starts_with(b"OggS") {
        return false;
    }
    bytes
        .get(26)
        .and_then(|&segments| bytes.get(27 + usize::from(segments)..))
        .is_some_and(|packet| packet.starts_with(b"\x01vorbis"))
}

pub(crate) struct VorbisDecoder {
    // AudioFile retains a pointer to the Vec object, which must stay in place.
    payload: Box<Vec<u8>>,
    file: AudioFileID,
    decoder: ExtAudioFileRef,
    samples: Vec<f32>,
    channels: usize,
    pub(crate) position: usize,
    pub(crate) sample_rate: u32,
    pub(crate) frame_count: usize,
}

// All operations, including disposal, use exclusive access. The two handles
// and their immutable, pinned callback payload can move to Kira's worker.
unsafe impl Send for VorbisDecoder {}

impl VorbisDecoder {
    pub(crate) fn open(payload: Vec<u8>) -> Result<Self, (Vec<u8>, FromFileError)> {
        let mut state = Self {
            payload: Box::new(payload),
            file: ptr::null_mut(),
            decoder: ptr::null_mut(),
            samples: Vec::new(),
            channels: 0,
            position: 0,
            sample_rate: 0,
            frame_count: 0,
        };
        if let Err(error) = state.initialize() {
            return Err((state.into_payload(), error));
        }
        tracing::debug!(
            sample_rate = state.sample_rate,
            frames = state.frame_count,
            "using macOS Vorbis decoder"
        );
        Ok(state)
    }

    fn initialize(&mut self) -> Result<(), FromFileError> {
        // SAFETY: Box keeps the Vec address valid until both handles close.
        check("open Ogg", unsafe {
            AudioFileOpenWithCallbacks(
                ptr::from_mut(self.payload.as_mut()).cast(),
                Some(read_bytes),
                None,
                Some(payload_size),
                None,
                0,
                &mut self.file,
            )
        })?;
        // SAFETY: file is open. The wrapper borrows it until disposed.
        check("create decoder", unsafe {
            ExtAudioFileWrapAudioFileID(self.file, 0, &mut self.decoder)
        })?;
        let mut format = AudioStreamBasicDescription::default();
        let mut size = size_of::<AudioStreamBasicDescription>() as u32;
        // SAFETY: format is a writable ASBD with the documented size.
        check("read source format", unsafe {
            ExtAudioFileGetProperty(
                self.decoder,
                kExtAudioFileProperty_FileDataFormat,
                &mut size,
                ptr::from_mut(&mut format).cast(),
            )
        })?;
        if !format.mSampleRate.is_finite() || !(1.0..=u32::MAX as f64).contains(&format.mSampleRate) {
            return Err(FromFileError::UnknownSampleRate);
        }
        if !matches!(format.mChannelsPerFrame, 1 | 2) {
            return Err(FromFileError::UnsupportedChannelConfiguration);
        }
        let channels = format.mChannelsPerFrame;
        let bytes_per_frame = channels * size_of::<f32>() as u32;
        let pcm = AudioStreamBasicDescription {
            mSampleRate: format.mSampleRate,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagsNativeFloatPacked,
            mBytesPerPacket: bytes_per_frame,
            mFramesPerPacket: 1,
            mBytesPerFrame: bytes_per_frame,
            mChannelsPerFrame: channels,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        // SAFETY: this ASBD describes the interleaved buffer passed to read.
        check("set PCM format", unsafe {
            ExtAudioFileSetProperty(
                self.decoder,
                kExtAudioFileProperty_ClientDataFormat,
                size_of::<AudioStreamBasicDescription>() as u32,
                ptr::from_ref(&pcm).cast(),
            )
        })?;
        let mut frames = 0_i64;
        let mut size = size_of::<i64>() as u32;
        // SAFETY: FileLengthFrames writes a signed 64-bit frame count.
        check("read frame count", unsafe {
            ExtAudioFileGetProperty(
                self.decoder,
                kExtAudioFileProperty_FileLengthFrames,
                &mut size,
                ptr::from_mut(&mut frames).cast(),
            )
        })?;
        self.channels = channels as usize;
        self.sample_rate = format.mSampleRate as u32;
        self.frame_count = usize::try_from(frames).map_err(|_| FromFileError::UnknownDuration)?;
        self.samples.resize(BLOCK_FRAMES * self.channels, 0.0);
        Ok(())
    }

    pub(crate) fn decode(&mut self, limit: usize) -> Result<Vec<Frame>, FromFileError> {
        let mut frames = limit.min(BLOCK_FRAMES) as u32;
        if frames == 0 {
            return Ok(Vec::new());
        }
        let mut output = AudioBufferList {
            mNumberBuffers: 1,
            mBuffers: [AudioBuffer {
                mNumberChannels: self.channels as u32,
                mDataByteSize: frames * self.channels as u32 * size_of::<f32>() as u32,
                mData: self.samples.as_mut_ptr().cast(),
            }],
        };
        // SAFETY: output describes one interleaved buffer with room for all
        // requested samples. The call finishes before the buffer is read.
        check("decode Ogg", unsafe { ExtAudioFileRead(self.decoder, &mut frames, &mut output) })?;
        let samples = self
            .samples
            .get(..frames as usize * self.channels)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "oversized PCM output"))?;
        self.position += frames as usize;
        if self.channels == 1 {
            Ok(samples.iter().copied().map(Frame::from_mono).collect())
        } else {
            Ok(samples
                .chunks_exact(2)
                .map(|pair| Frame::new(pair[0], pair[1]))
                .collect())
        }
    }

    pub(crate) fn decode_exact(&mut self, frame_count: usize) -> Result<Vec<Frame>, FromFileError> {
        if frame_count > self.frame_count {
            return Err(FromFileError::UnknownDuration);
        }
        let mut frames = Vec::new();
        while frames.len() < frame_count {
            let next = self.decode(frame_count - frames.len())?;
            if next.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "short system Vorbis output",
                )
                .into());
            }
            frames.extend(next);
        }
        Ok(frames)
    }

    pub(crate) fn seek(&mut self, frame: usize) -> Result<(), FromFileError> {
        let position = i64::try_from(frame).map_err(|_| FromFileError::UnknownDuration)?;
        // SAFETY: the decoder remains open and is exclusively borrowed.
        check("seek Ogg", unsafe { ExtAudioFileSeek(self.decoder, position) })?;
        self.position = frame;
        Ok(())
    }

    pub(crate) fn payload_copy(&self) -> Vec<u8> {
        self.payload.as_ref().clone()
    }

    pub(crate) fn into_payload(mut self) -> Vec<u8> {
        self.close();
        std::mem::take(self.payload.as_mut())
    }

    fn close(&mut self) {
        // SAFETY: each handle is closed exactly once, borrower first.
        unsafe {
            if !self.decoder.is_null() {
                ExtAudioFileDispose(std::mem::replace(&mut self.decoder, ptr::null_mut()));
            }
            if !self.file.is_null() {
                AudioFileClose(std::mem::replace(&mut self.file, ptr::null_mut()));
            }
        }
    }
}

impl Drop for VorbisDecoder {
    fn drop(&mut self) {
        self.close();
    }
}

fn check(operation: &str, status: i32) -> Result<(), FromFileError> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("{operation}: Audio Toolbox status {status}")).into())
    }
}

unsafe extern "C" fn payload_size(context: *mut c_void) -> i64 {
    // SAFETY: AudioFile was given a live boxed Vec and never owns it.
    let data = unsafe { &*context.cast::<Vec<u8>>() };
    data.len().min(i64::MAX as usize) as i64
}

unsafe extern "C" fn read_bytes(
    context: *mut c_void,
    position: i64,
    count: u32,
    buffer: *mut c_void,
    actual: *mut u32,
) -> i32 {
    // SAFETY: AudioFile provides the same context and a writable result slot.
    let data = unsafe { &*context.cast::<Vec<u8>>() };
    let rest = usize::try_from(position)
        .ok()
        .and_then(|at| data.get(at..))
        .unwrap_or_default();
    let actual_count = rest.len().min(count as usize);
    // SAFETY: AudioFile provides at least count writable bytes when nonzero.
    unsafe {
        *actual = actual_count as u32;
        if actual_count != 0 {
            ptr::copy_nonoverlapping(rest.as_ptr(), buffer.cast::<u8>(), actual_count);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_vorbis_decodes_and_rewinds_non_silent_pcm() {
        let payload = include_bytes!("../testdata/sine-440hz-10007-frames.ogg");
        assert!(is_vorbis(payload));
        let mut decoder = VorbisDecoder::open(payload.to_vec()).unwrap();
        assert_eq!(decoder.sample_rate, 44_100);
        assert_eq!(decoder.frame_count, 10_007);

        let beginning = decoder.decode(4096).unwrap();
        assert_eq!(beginning.len(), 4096);
        assert!(beginning.iter().any(|frame| frame.left.abs() > 0.1));
        decoder.seek(0).unwrap();
        assert_eq!(decoder.decode(4096).unwrap(), beginning);
    }
}
