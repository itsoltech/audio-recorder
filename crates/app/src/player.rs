//! Playback of recordings from the recordings list. One recording plays at a
//! time; decoding runs on its own thread and feeds the default output device.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use ar_engine::StreamResampler;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use uuid::Uuid;

const RATE: u64 = 48_000;

trait Decoder: Send {
    /// Appends decoded interleaved stereo samples; false at the end.
    fn next(&mut self, out: &mut Vec<f32>) -> bool;
    fn seek(&mut self, frame: u64) -> u64;
}

// ------------------------------------------------------------- symphonia

struct SymphoniaDecoder {
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    track: u32,
    channels: usize,
    scratch: Vec<f32>,
}

impl SymphoniaDecoder {
    fn open(path: &Path) -> Result<Self, String> {
        use symphonia::core::codecs::audio::AudioDecoderOptions;
        use symphonia::core::formats::probe::Hint;
        use symphonia::core::formats::{FormatOptions, TrackType};
        use symphonia::core::io::MediaSourceStream;
        use symphonia::core::meta::MetadataOptions;

        let file = File::open(path).map_err(|e| e.to_string())?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| e.to_string())?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or("no audio track")?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or("no audio parameters")?
            .clone();
        let track_id = track.id;
        let channels = params.channels.as_ref().map_or(2, |c| c.count());
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|e| e.to_string())?;
        Ok(Self {
            format,
            decoder,
            track: track_id,
            channels,
            scratch: Vec::new(),
        })
    }
}

impl Decoder for SymphoniaDecoder {
    fn next(&mut self, out: &mut Vec<f32>) -> bool {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                _ => return false,
            };
            if packet.track_id != self.track {
                continue;
            }
            let Ok(buf) = self.decoder.decode(&packet) else {
                continue;
            };
            self.scratch.clear();
            buf.copy_to_vec_interleaved::<f32>(&mut self.scratch);
            push_stereo(&self.scratch, self.channels, out);
            return true;
        }
    }

    fn seek(&mut self, frame: u64) -> u64 {
        use symphonia::core::formats::{SeekMode, SeekTo};
        let ts = symphonia::core::units::Timestamp::from(frame as i64);
        let res = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Timestamp {
                ts,
                track_id: self.track,
            },
        );
        self.decoder.reset();
        match res {
            Ok(_) => frame,
            Err(_) => 0,
        }
    }
}

fn push_stereo(input: &[f32], channels: usize, out: &mut Vec<f32>) {
    if channels == 2 {
        out.extend_from_slice(input);
    } else if channels == 1 {
        for s in input {
            out.push(*s);
            out.push(*s);
        }
    } else if channels > 2 {
        for f in input.chunks_exact(channels) {
            out.push(f[0]);
            out.push(f[1]);
        }
    }
}

// ---------------------------------------------------------------- opus

struct OpusDecoder {
    path: PathBuf,
    reader: ogg::PacketReader<File>,
    decoder: opus::Decoder,
    channels: usize,
    headers_left: usize,
    skip: usize,
    pcm: Vec<f32>,
}

impl OpusDecoder {
    fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let mut reader = ogg::PacketReader::new(file);
        let head = reader
            .read_packet()
            .map_err(|e| e.to_string())?
            .ok_or("empty file")?;
        if head.data.len() < 19 || &head.data[..8] != b"OpusHead" {
            return Err("not an Opus file".into());
        }
        let channels = head.data[9].max(1) as usize;
        let pre_skip = u16::from_le_bytes([head.data[10], head.data[11]]) as usize;
        let ch = if channels == 1 {
            opus::Channels::Mono
        } else {
            opus::Channels::Stereo
        };
        let decoder = opus::Decoder::new(48_000, ch).map_err(|e| e.to_string())?;
        Ok(Self {
            path: path.to_path_buf(),
            reader,
            decoder,
            channels: channels.min(2),
            headers_left: 1,
            skip: pre_skip,
            pcm: vec![0.0; 5760 * 2],
        })
    }
}

impl Decoder for OpusDecoder {
    fn next(&mut self, out: &mut Vec<f32>) -> bool {
        loop {
            let packet = match self.reader.read_packet() {
                Ok(Some(p)) => p,
                _ => return false,
            };
            if self.headers_left > 0 {
                self.headers_left -= 1;
                continue;
            }
            let Ok(n) = self.decoder.decode_float(&packet.data, &mut self.pcm, false) else {
                continue;
            };
            let samples = &self.pcm[..n * self.channels];
            let skip = self.skip.min(n);
            self.skip -= skip;
            push_stereo(&samples[skip * self.channels..], self.channels, out);
            return true;
        }
    }

    fn seek(&mut self, frame: u64) -> u64 {
        // Reopen and skip whole packets up to the target granule.
        let Ok(mut fresh) = OpusDecoder::open(&self.path) else {
            return 0;
        };
        let target = frame + fresh.skip as u64;
        let mut reached = 0u64;
        loop {
            match fresh.reader.read_packet() {
                Ok(Some(p)) => {
                    if fresh.headers_left > 0 {
                        fresh.headers_left -= 1;
                        continue;
                    }
                    if p.absgp_page() >= target {
                        // Decode from this page's packets onwards.
                        let _ = fresh.decoder.decode_float(&p.data, &mut fresh.pcm, false);
                        reached = frame;
                        fresh.skip = 0;
                        break;
                    }
                }
                _ => break,
            }
        }
        *self = fresh;
        reached
    }
}

fn open_decoder(path: &Path) -> Result<Box<dyn Decoder>, String> {
    let is_opus = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("opus") || e.eq_ignore_ascii_case("ogg"));
    if is_opus {
        Ok(Box::new(OpusDecoder::open(path)?))
    } else {
        Ok(Box::new(SymphoniaDecoder::open(path)?))
    }
}

// ---------------------------------------------------------------- player

struct Shared {
    position: AtomicU64,
    playing: AtomicBool,
    seek: AtomicI64,
    stop: AtomicBool,
    finished: AtomicBool,
    /// Set on seek; the output callback drops queued audio and clears it.
    flush: AtomicBool,
}

struct Playback {
    id: Uuid,
    shared: Arc<Shared>,
    join: Option<JoinHandle<()>>,
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[derive(Default)]
pub struct Player {
    current: Option<Playback>,
}

impl Player {
    pub fn is_playing(&self, id: Uuid) -> bool {
        self.current.as_ref().is_some_and(|p| {
            p.id == id
                && p.shared.playing.load(Ordering::Relaxed)
                && !p.shared.finished.load(Ordering::Relaxed)
        })
    }

    pub fn is_active(&self, id: Uuid) -> bool {
        self.current.as_ref().is_some_and(|p| p.id == id)
    }

    /// Seconds played of the active recording.
    pub fn position(&self, id: Uuid) -> Option<f64> {
        self.current
            .as_ref()
            .filter(|p| p.id == id)
            .map(|p| p.shared.position.load(Ordering::Relaxed) as f64 / RATE as f64)
    }

    pub fn any_playing(&self) -> bool {
        self.current.as_ref().is_some_and(|p| {
            p.shared.playing.load(Ordering::Relaxed) && !p.shared.finished.load(Ordering::Relaxed)
        })
    }

    pub fn toggle(&mut self, id: Uuid, path: &Path) -> Result<(), String> {
        if let Some(p) = &self.current
            && p.id == id
            && !p.shared.finished.load(Ordering::Relaxed)
        {
            let playing = p.shared.playing.load(Ordering::Relaxed);
            p.shared.playing.store(!playing, Ordering::Relaxed);
            return Ok(());
        }
        self.play(id, path, 0.0)
    }

    pub fn seek(&mut self, id: Uuid, path: &Path, seconds: f64) -> Result<(), String> {
        if let Some(p) = &self.current
            && p.id == id
            && !p.shared.finished.load(Ordering::Relaxed)
        {
            p.shared
                .seek
                .store((seconds.max(0.0) * RATE as f64) as i64, Ordering::Relaxed);
            p.shared.playing.store(true, Ordering::Relaxed);
            return Ok(());
        }
        self.play(id, path, seconds)
    }

    pub fn stop(&mut self) {
        self.current = None;
    }

    fn play(&mut self, id: Uuid, path: &Path, start: f64) -> Result<(), String> {
        self.current = None;
        let decoder = open_decoder(path)?;
        let shared = Arc::new(Shared {
            position: AtomicU64::new(0),
            playing: AtomicBool::new(true),
            seek: AtomicI64::new(if start > 0.0 {
                (start * RATE as f64) as i64
            } else {
                -1
            }),
            stop: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            flush: AtomicBool::new(false),
        });
        let s = shared.clone();
        let join = std::thread::Builder::new()
            .name("ar-player".into())
            .spawn(move || {
                if let Err(e) = run(decoder, &s) {
                    tracing::warn!("playback: {e}");
                }
                s.finished.store(true, Ordering::Relaxed);
            })
            .map_err(|e| e.to_string())?;
        self.current = Some(Playback {
            id,
            shared,
            join: Some(join),
        });
        Ok(())
    }
}

fn run(mut decoder: Box<dyn Decoder>, shared: &Arc<Shared>) -> Result<(), String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("no output device")?;
    let config = device
        .default_output_config()
        .map_err(|e| e.to_string())?;
    let rate = config.sample_rate();
    let channels = config.channels() as usize;
    let (mut producer, mut consumer) = rtrb::RingBuffer::<f32>::new(RATE as usize * 2);
    let cb_shared = shared.clone();
    let stream = device
        .build_output_stream(
            cpal::StreamConfig {
                channels: config.channels(),
                sample_rate: rate,
                buffer_size: cpal::BufferSize::Default,
            },
            move |data: &mut [f32], _: &_| {
                if cb_shared.flush.load(Ordering::Acquire) {
                    let n = consumer.slots();
                    if let Ok(c) = consumer.read_chunk(n) {
                        c.commit_all();
                    }
                    cb_shared.flush.store(false, Ordering::Release);
                }
                let playing = cb_shared.playing.load(Ordering::Relaxed);
                for frame in data.chunks_mut(channels) {
                    let (l, r) = if playing && consumer.slots() >= 2 {
                        (
                            consumer.pop().unwrap_or(0.0),
                            consumer.pop().unwrap_or(0.0),
                        )
                    } else {
                        (0.0, 0.0)
                    };
                    if channels == 1 {
                        frame[0] = 0.5 * (l + r);
                    } else {
                        frame[0] = l;
                        frame[1] = r;
                        for s in &mut frame[2..] {
                            *s = 0.0;
                        }
                    }
                }
            },
            |e| tracing::warn!("player output: {e}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;

    let mut resampler = StreamResampler::new(rate as f64 / RATE as f64, 1.0);
    let mut decoded = Vec::with_capacity(16384);
    let mut written_device_frames: u64 = 0;
    let mut base: u64 = 0;
    let ratio = rate as f64 / RATE as f64;
    let mut ended = false;
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
        let seek = shared.seek.swap(-1, Ordering::Relaxed);
        if seek >= 0 {
            base = decoder.seek(seek as u64);
            written_device_frames = 0;
            // Let the output callback drop audio queued before the seek.
            shared.flush.store(true, Ordering::Release);
            for _ in 0..200 {
                if !shared.flush.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            ended = false;
        }
        let queued = (producer.buffer().capacity() - producer.slots()) as u64 / 2;
        let played_device = written_device_frames.saturating_sub(queued);
        shared.position.store(
            base + (played_device as f64 / ratio) as u64,
            Ordering::Relaxed,
        );
        if ended {
            if queued == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        if producer.slots() < 8192 * 2 {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        decoded.clear();
        if !decoder.next(&mut decoded) {
            ended = true;
            continue;
        }
        resampler.process(&decoded, |out| {
            for s in out {
                if producer.push(*s).is_err() {
                    break;
                }
            }
            written_device_frames += (out.len() / 2) as u64;
        });
    }
    drop(stream);
    Ok(())
}
