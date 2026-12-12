//! Reads the original program stream through its archive or file descriptor.
use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};

use na_mpeg2_decoder::{Demuxer, Packet, StreamType};

use crate::audio_runtime::StreamBytes;
use crate::graph_effect::{sequence_frame_rate, sequence_frame_size};

const READ_BYTES: usize = 64 * 1024;
const MAX_PARTIAL_PACKET_BYTES: usize = 1024 * 1024;
const MAX_AUDIO_BYTES: usize = 32 * 1024 * 1024;

pub(super) trait MovieReader: Read + Seek + Send + std::fmt::Debug {}
impl<T: Read + Seek + Send + std::fmt::Debug> MovieReader for T {}

#[derive(Debug)]
pub(super) struct MpegPackets {
    input: Box<dyn MovieReader>,
    demuxer: Demuxer,
    buffer: Box<[u8]>,
    packets: VecDeque<Packet>,
    eof: bool,
}

pub(super) struct Metadata {
    pub(super) size: (u32, u32),
    pub(super) duration_ms: i32,
    pub(super) frame_interval_ms: i32,
    pub(super) audio: Option<StreamBytes>,
    pub(super) audio_start_ms: i32,
}

impl MpegPackets {
    pub(super) fn open(input: Box<dyn MovieReader>) -> io::Result<(Self, Metadata)> {
        let mut source = Self {
            input,
            demuxer: Demuxer::new_auto(),
            buffer: vec![0; READ_BYTES].into_boxed_slice(),
            packets: VecDeque::new(),
            eof: false,
        };
        // Measure the timeline and collect only the compressed soundtrack for
        // the engine's existing audio stream. Video stays in the source file.
        let mut size = None;
        let mut fps = None;
        let mut first_video_pts = None;
        let mut first_audio_pts = None;
        let mut max_video_pts = None;
        let mut frames = 0_u64;
        let mut audio = Vec::new();
        // Start codes can straddle two PES packets.
        let mut header_bytes = Vec::new();
        let mut picture_code = 0xff_ff_ff_ff_u32;
        while let Some(packet) = source.next_packet()? {
            match packet.stream_type {
                StreamType::MpegVideo => {
                    if let Some(pts) = packet.pts_90k {
                        first_video_pts.get_or_insert(pts);
                        max_video_pts = Some(max_video_pts.map_or(pts, |max: i64| max.max(pts)));
                    }
                    if size.is_none() || fps.is_none() {
                        header_bytes.extend_from_slice(&packet.data);
                        size = size.or_else(|| sequence_frame_size(&header_bytes));
                        fps = fps.or_else(|| sequence_frame_rate(&header_bytes));
                        let tail = header_bytes.len().saturating_sub(7);
                        header_bytes.drain(..tail);
                    }
                    for &byte in &packet.data {
                        picture_code = (picture_code << 8) | u32::from(byte);
                        frames += u64::from(picture_code == 0x0000_0100);
                    }
                }
                StreamType::MpegAudio => {
                    if let Some(pts) = packet.pts_90k {
                        first_audio_pts.get_or_insert(pts);
                    }
                    if audio.len().saturating_add(packet.data.len()) > MAX_AUDIO_BYTES {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "movie soundtrack too large",
                        ));
                    }
                    audio.extend_from_slice(&packet.data);
                }
                StreamType::Unknown => {}
            }
        }

        let size = size.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "missing MPEG sequence header")
        })?;
        let fps = fps.unwrap_or(25.0);
        let frame_ms = (1000.0 / fps).round().max(1.0) as i32;
        let video_span = first_video_pts.zip(max_video_pts)
            .map_or(0, |(first, last)| last.saturating_sub(first));
        let duration_ms = if video_span > 0 {
            video_span / 90 + i64::from(frame_ms)
        } else {
            (frames as f64 * 1000.0 / fps).round() as i64
        }.clamp(0, i64::from(i32::MAX)) as i32;
        let audio_start_ms = first_video_pts.zip(first_audio_pts)
            .map_or(0, |(video, audio)| (audio - video) / 90)
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        source.rewind()?;
        Ok((source, Metadata {
            size,
            duration_ms,
            frame_interval_ms: frame_ms,
            audio: (!audio.is_empty()).then(|| StreamBytes(audio.into())),
            audio_start_ms,
        }))
    }

    pub(super) fn rewind(&mut self) -> io::Result<()> {
        self.input.seek(SeekFrom::Start(0))?;
        self.demuxer = Demuxer::new_auto();
        self.packets.clear();
        self.eof = false;
        Ok(())
    }

    pub(super) fn next_video_packet(&mut self) -> io::Result<Option<Packet>> {
        while let Some(packet) = self.next_packet()? {
            if packet.stream_type == StreamType::MpegVideo {
                return Ok(Some(packet));
            }
        }
        Ok(None)
    }

    fn next_packet(&mut self) -> io::Result<Option<Packet>> {
        loop {
            if let Some(packet) = self.packets.pop_front() {
                return Ok(Some(packet));
            }
            if self.eof {
                return Ok(None);
            }
            let len = self.input.read(&mut self.buffer)?;
            let packets = if len == 0 {
                self.eof = true;
                // Terminate a final unbounded PES just as a program-end code would.
                self.demuxer.push(&[0, 0, 1, 0xb9], None)
            } else {
                self.demuxer.push(&self.buffer[..len], None)
            };
            if self.demuxer.pending_bytes() > MAX_PARTIAL_PACKET_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "movie PES exceeds buffer limit",
                ));
            }
            self.packets = packets.into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn append_pes(stream: &mut Vec<u8>, id: u8, payload: &[u8]) {
        stream.extend_from_slice(&[0, 0, 1, id]);
        stream.extend_from_slice(&((payload.len() + 1) as u16).to_be_bytes());
        stream.push(0x0f);
        stream.extend_from_slice(payload);
    }

    #[test]
    fn streams_split_headers_and_rewinds_for_playback() {
        let mut program = vec![0, 0, 1, 0xba, 0x21, 0, 1, 0, 1, 0x80, 0, 1];
        let header_start = [0, 0, 1, 0xb3];
        // The header describes a 1280 x 960, 25 fps MPEG stream.
        let header_end = [0x50, 0x03, 0xc0, 0x13];
        append_pes(&mut program, 0xe0, &header_start);
        append_pes(&mut program, 0xc0, b"audio");
        append_pes(&mut program, 0xe0, &header_end);
        append_pes(&mut program, 0xe0, &[0, 0, 1, 0x00]);

        let (mut stream, meta) = MpegPackets::open(Box::new(Cursor::new(program))).unwrap();
        assert_eq!(meta.size, (1280, 960));
        assert_eq!(meta.frame_interval_ms, 40);
        assert_eq!(meta.duration_ms, 40);
        assert_eq!(&*meta.audio.unwrap().0, b"audio");

        assert_eq!(stream.next_video_packet().unwrap().unwrap().data, header_start);
        assert_eq!(stream.next_video_packet().unwrap().unwrap().data, header_end);
        stream.rewind().unwrap();
        assert_eq!(stream.next_video_packet().unwrap().unwrap().data, header_start);
    }
}
