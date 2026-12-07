//! Native macOS movie/effect registry backed by AVFoundation + VideoToolbox
//! (`MacAvMovie`) without any software MPEG/H.264/VP9/AV1 decoder dependencies.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::PathBuf;

use ethornell_image::DecodedImage;

use crate::MovieBytes;
use crate::audio_runtime::{AudioCommand, StreamBytes};
use crate::mac_av_movie::MacAvMovie;

const MOVIE_AUDIO_CHANNEL_BASE: i32 = 0x4000_0000;

pub(crate) fn movie_audio_channel(handle: i32) -> i32 {
    MOVIE_AUDIO_CHANNEL_BASE.saturating_add(handle.max(0))
}

#[derive(Debug, Clone)]
pub(crate) struct MovieAudio {
    pub(crate) handle: i32,
    pub(crate) generation: u64,
    pub(crate) active: bool,
    pub(crate) paused: bool,
    pub(crate) volume: i32,
    pub(crate) position_ms: i32,
    pub(crate) bytes: StreamBytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MovieAudioSent {
    generation: u64,
    paused: bool,
    volume: i32,
}

pub(crate) fn movie_audio_commands(
    movies: Vec<MovieAudio>,
    sent: &mut BTreeMap<i32, MovieAudioSent>,
) -> Vec<AudioCommand> {
    let mut commands = Vec::new();
    let mut present = Vec::with_capacity(movies.len());
    for movie in movies {
        present.push(movie.handle);
        let channel = movie_audio_channel(movie.handle);
        if !movie.active && sent.remove(&movie.handle).is_some() {
            commands.push(AudioCommand::Stop {
                channel,
                fade_ms: 0,
            });
        }
    }
    sent.retain(|handle, _| {
        let keep = present.contains(handle);
        if !keep {
            commands.push(AudioCommand::Stop {
                channel: movie_audio_channel(*handle),
                fade_ms: 0,
            });
        }
        keep
    });
    commands
}

#[derive(Debug)]
pub(crate) struct MovieFrameUpdate {
    pub(crate) bitmap: i32,
    pub(crate) image: DecodedImage,
}

#[derive(Debug)]
struct GraphEffectProcess {
    archive: String,
    resource: String,
    parameters: [i32; 4],
    duration_ms: i32,
    active: bool,
    paused: bool,
    looping: bool,
    position_ms: i32,
    volume: i32,
    result: i32,
    movie: Option<MacAvMovie>,
}

impl Default for GraphEffectProcess {
    fn default() -> Self {
        Self {
            archive: String::new(),
            resource: String::new(),
            parameters: [0; 4],
            duration_ms: 0,
            active: false,
            paused: false,
            looping: false,
            position_ms: 0,
            volume: 128,
            result: 0,
            movie: None,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct GraphEffectRegistry {
    processes: BTreeMap<i32, GraphEffectProcess>,
}

impl GraphEffectRegistry {
    pub(crate) fn contains(&self, handle: i32) -> bool {
        self.processes.contains_key(&handle)
    }

    pub(crate) fn configure_loader(
        &mut self,
        handle: i32,
        mode: i32,
        values: [i32; 4],
    ) -> i32 {
        let process = self.processes.entry(handle).or_default();
        process.parameters = values;
        process.result = mode;
        0
    }

    /// Configure a native macOS AVFoundation hardware movie from a local `.mp4`/`.mov` path.
    pub(crate) fn configure_mac_movie(
        &mut self,
        handle: i32,
        archive: String,
        resource: String,
        path: PathBuf,
        volume: i32,
    ) -> i32 {
        let Some(movie) = MacAvMovie::open(path, volume) else {
            return -1;
        };
        let duration_ms = movie.duration_ms();
        let process = self.processes.entry(handle).or_default();
        process.archive = archive;
        process.resource = resource;
        process.duration_ms = duration_ms;
        process.position_ms = 0;
        process.volume = volume;
        process.active = false;
        process.paused = false;
        process.result = 0;
        process.movie = Some(movie);
        0
    }

    /// Fallback for BGI calls passing raw bytes without a local `.mp4` override:
    /// software MPEG/MP4 decoding is intentionally compiled out on this Apple Silicon build.
    pub(crate) fn configure_media(
        &mut self,
        handle: i32,
        archive: String,
        resource: String,
        _bytes: MovieBytes,
    ) -> i32 {
        tracing::warn!(
            handle,
            archive = %archive,
            resource = %resource,
            "software video decoding disabled on native macOS build; place converted .mp4 in <game>/movies/"
        );
        -1
    }

    pub(crate) fn configure_resource(
        &mut self,
        handle: i32,
        archive: String,
        resource: String,
    ) -> i32 {
        let process = self.processes.entry(handle).or_default();
        process.archive = archive;
        process.resource = resource;
        0
    }

    pub(crate) fn configure_rect(
        &mut self,
        handle: i32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> i32 {
        let process = self.processes.entry(handle).or_default();
        process.parameters = [x, y, w, h];
        0
    }

    pub(crate) fn invoke(&mut self, handle: i32) -> ethornell_vm::GraphEffectInvocation {
        let Some(process) = self.processes.get_mut(&handle) else {
            return ethornell_vm::GraphEffectInvocation {
                status: -1,
                duration_ms: 0,
            };
        };
        if let Some(movie) = process.movie.as_mut() {
            movie.set_looping(process.looping);
            movie.set_volume(process.volume);
            movie.start();
            process.duration_ms = movie.duration_ms();
            process.active = true;
            process.paused = false;
            return ethornell_vm::GraphEffectInvocation {
                status: 0,
                duration_ms: process.duration_ms,
            };
        }
        process.active = false;
        ethornell_vm::GraphEffectInvocation {
            status: 0,
            duration_ms: process.duration_ms,
        }
    }

    pub(crate) fn cancel(&mut self, handle: i32) -> i32 {
        let Some(process) = self.processes.get_mut(&handle) else {
            return -1;
        };
        process.active = false;
        if let Some(movie) = process.movie.as_mut() {
            movie.stop();
        }
        0
    }

    /// 0 while playing, 1 once finished/stopped, -1 if handle does not exist.
    pub(crate) fn state(&self, handle: i32) -> i32 {
        let Some(process) = self.processes.get(&handle) else {
            return -1;
        };
        if let Some(movie) = process.movie.as_ref() {
            if movie.is_playing() { 0 } else { 1 }
        } else if process.active {
            0
        } else {
            1
        }
    }

    pub(crate) fn seek(&mut self, handle: i32, position_ms: i32) -> i32 {
        let Some(process) = self.processes.get_mut(&handle) else {
            return -1;
        };
        process.position_ms = position_ms.max(0);
        if let Some(movie) = process.movie.as_mut() {
            movie.seek_ms(process.position_ms);
        }
        0
    }

    pub(crate) fn position_ms(&self, handle: i32) -> Result<i32, i32> {
        let Some(process) = self.processes.get(&handle) else {
            return Err(-1);
        };
        if let Some(movie) = process.movie.as_ref() {
            Ok(movie.position_ms())
        } else {
            Ok(process.position_ms)
        }
    }

    pub(crate) fn set_volume(&mut self, handle: i32, volume: i32) -> i32 {
        let Some(process) = self.processes.get_mut(&handle) else {
            return -1;
        };
        process.volume = volume.clamp(0, 128);
        if let Some(movie) = process.movie.as_mut() {
            movie.set_volume(process.volume);
        }
        0
    }

    pub(crate) fn set_movie_options(&mut self, handle: i32, looping: bool, volume: i32) -> i32 {
        let Some(process) = self.processes.get_mut(&handle) else {
            return -1;
        };
        process.looping = looping;
        process.volume = volume.clamp(0, 128);
        if let Some(movie) = process.movie.as_mut() {
            movie.set_looping(looping);
            movie.set_volume(process.volume);
        }
        0
    }

    pub(crate) fn set_paused(&mut self, handle: i32, paused: bool) -> i32 {
        let Some(process) = self.processes.get_mut(&handle) else {
            return -1;
        };
        process.paused = paused;
        if let Some(movie) = process.movie.as_mut() {
            movie.set_paused(paused);
        }
        0
    }

    pub(crate) fn close_movie_slot(&mut self, handle: i32) -> i32 {
        if let Some(mut process) = self.processes.remove(&handle) {
            if let Some(movie) = process.movie.as_mut() {
                movie.stop();
            }
            0
        } else {
            -1
        }
    }

    pub(crate) fn movie_playing(&self, handle: i32) -> bool {
        self.processes
            .get(&handle)
            .and_then(|p| p.movie.as_ref())
            .is_some_and(MacAvMovie::is_playing)
    }

    pub(crate) fn movie_size(&self, handle: i32) -> Option<(u32, u32)> {
        self.processes
            .get(&handle)
            .and_then(|p| p.movie.as_ref())
            .map(MacAvMovie::size)
    }

    pub(crate) fn movie_pixel_buffer(&self, handle: i32) -> Option<(*mut c_void, u32, u32, u64)> {
        self.processes
            .get(&handle)
            .and_then(|p| p.movie.as_ref())
            .and_then(MacAvMovie::pixel_buffer)
    }

    pub(crate) fn movie_frame_revision(&self, handle: i32) -> u64 {
        self.processes
            .get(&handle)
            .and_then(|p| p.movie.as_ref())
            .map_or(0, MacAvMovie::frame_revision)
    }

    pub(crate) fn prepare_initial_movie_frame(&mut self, handle: i32) -> Option<MovieFrameUpdate> {
        if let Some(movie) = self.processes.get_mut(&handle).and_then(|p| p.movie.as_mut()) {
            movie.poll();
        }
        None
    }

    pub(crate) fn is_movie(&self, handle: i32) -> bool {
        self.processes
            .get(&handle)
            .is_some_and(|p| p.movie.is_some())
    }

    pub(crate) fn has_playing_movie(&self) -> bool {
        self.processes
            .values()
            .filter_map(|p| p.movie.as_ref())
            .any(MacAvMovie::is_playing)
    }

    pub(crate) fn tick_movies(&mut self, _elapsed_ms: i32) -> Vec<MovieFrameUpdate> {
        for process in self.processes.values_mut() {
            if let Some(movie) = process.movie.as_mut() {
                movie.poll();
                process.position_ms = movie.position_ms();
                process.duration_ms = movie.duration_ms();
                process.active = movie.is_playing();
            }
        }
        Vec::new()
    }

    pub(crate) fn movie_diagnostics(&self) -> Vec<(i32, bool, i32, Option<usize>)> {
        self.processes
            .iter()
            .filter_map(|(&handle, process)| {
                let movie = process.movie.as_ref()?;
                Some((
                    handle,
                    movie.is_playing(),
                    movie.position_ms(),
                    Some(movie.frame_revision() as usize),
                ))
            })
            .collect()
    }

    /// AVPlayer outputs soundtrack audio directly via CoreAudio in hardware lockstep
    /// with VideoToolbox frames, so no separate kira stream commands are emitted.
    pub(crate) fn movie_audio(&self) -> Vec<MovieAudio> {
        Vec::new()
    }

    pub(crate) fn release(&mut self, handle: i32) -> i32 {
        if let Some(mut process) = self.processes.remove(&handle) {
            if let Some(movie) = process.movie.as_mut() {
                movie.stop();
            }
            0
        } else {
            -1
        }
    }

    pub(crate) fn stop_all_movies(&mut self) {
        for process in self.processes.values_mut() {
            if let Some(movie) = process.movie.as_mut() {
                movie.stop();
            }
            process.active = false;
        }
    }

    pub(crate) fn set_all_movie_volumes(&mut self, volume: i32) -> i32 {
        let clamped = volume.clamp(0, 128);
        for process in self.processes.values_mut() {
            process.volume = clamped;
            if let Some(movie) = process.movie.as_mut() {
                movie.set_volume(clamped);
            }
        }
        0
    }

    pub(crate) fn result(&self, handle: i32) -> Option<i32> {
        self.processes.get(&handle).map(|p| p.result)
    }

    pub(crate) fn duration_ms(&self, handle: i32) -> i32 {
        self.processes
            .get(&handle)
            .map_or(0, |p| p.movie.as_ref().map_or(p.duration_ms, MacAvMovie::duration_ms))
    }

    pub(crate) fn source(&self, handle: i32) -> Option<(&str, &str)> {
        self.processes
            .get(&handle)
            .map(|p| (p.archive.as_str(), p.resource.as_str()))
    }

    pub(crate) fn parameters(&self, handle: i32) -> Option<[i32; 4]> {
        self.processes.get(&handle).map(|p| p.parameters)
    }
}
