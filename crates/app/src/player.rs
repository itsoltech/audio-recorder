//! Playback of recordings from the recordings list. One recording plays at a
//! time; decoding runs on its own thread and feeds the default output device.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use symphonia::core::io::MediaSource;

use ar_engine::StreamResampler;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use uuid::Uuid;

const RATE: u64 = 48_000;

trait Decoder: Send {
    /// Appends decoded interleaved stereo samples; false at the end.
    fn next(&mut self, out: &mut Vec<f32>) -> bool;
    fn seek(&mut self, frame: u64) -> bool;
}

// ------------------------------------------------------------- symphonia

/// Older Audio Recorder FLACs advertised the short last frame as their
/// minimum block size. Symphonia then rejects the fixed-block frame headers.
/// Present a corrected minimum to the decoder without touching the file.
struct LegacyFlac {
    file: File,
    position: u64,
}

fn playback_source(mut file: File) -> io::Result<Box<dyn MediaSource>> {
    let mut header = [0; 46];
    let legacy = file.read_exact(&mut header).is_ok()
        && &header[..8] == b"fLaC\x80\x00\x00\x22"
        && u16::from_be_bytes([header[8], header[9]]) < 4096
        && header[10..12] == 4096u16.to_be_bytes()
        && header[18..20] == [0x0b, 0xb8]
        && header[20] >> 4 == 0
        && header[26..42] == [0; 16]
        && header[42..44] == [0xff, 0xf8]
        && header[44] >> 4 == 12;
    file.rewind()?;
    if legacy { Ok(Box::new(LegacyFlac { file, position: 0 })) } else { Ok(Box::new(file)) }
}

impl Read for LegacyFlac {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buf)?;
        for (at, b) in [8u64, 9].into_iter().zip(4096u16.to_be_bytes()) {
            if let Some(i) = at.checked_sub(self.position)
                && let Some(byte) = buf[..n].get_mut(i as usize)
            {
                *byte = b;
            }
        }
        self.position += n as u64;
        Ok(n)
    }
}
impl Seek for LegacyFlac {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.position = self.file.seek(pos)?;
        Ok(self.position)
    }
}
impl MediaSource for LegacyFlac {
    fn is_seekable(&self) -> bool {
        self.file.is_seekable()
    }
    fn byte_len(&self) -> Option<u64> {
        self.file.byte_len()
    }
}

struct SymphoniaDecoder {
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    track: u32,
    channels: usize,
    scratch: Vec<f32>,
    skip: usize,
}

impl SymphoniaDecoder {
    fn open(path: &Path) -> Result<Self, String> {
        use symphonia::core::codecs::audio::AudioDecoderOptions;
        use symphonia::core::formats::probe::Hint;
        use symphonia::core::formats::{FormatOptions, TrackType};
        use symphonia::core::io::MediaSourceStream;
        use symphonia::core::meta::MetadataOptions;

        let file = File::open(path).map_err(|e| e.to_string())?;
        let source = playback_source(file).map_err(|e| e.to_string())?;
        let mss = MediaSourceStream::new(source, symphonia::core::io::MediaSourceStreamOptions::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let format = symphonia::default::get_probe()
            .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
            .map_err(|e| e.to_string())?;
        let track = format.default_track(TrackType::Audio).ok_or("no audio track")?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or("no audio parameters")?
            .clone();
        let track_id = track.id;
        let channels = params
            .channels
            .as_ref()
            .map_or(2, symphonia::core::audio::Channels::count);
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|e| e.to_string())?;
        Ok(Self {
            format,
            decoder,
            track: track_id,
            channels,
            scratch: Vec::new(),
            skip: 0,
        })
    }
}

impl Decoder for SymphoniaDecoder {
    fn next(&mut self, out: &mut Vec<f32>) -> bool {
        loop {
            let Ok(Some(packet)) = self.format.next_packet() else {
                return false;
            };
            if packet.track_id != self.track {
                continue;
            }
            let Ok(buf) = self.decoder.decode(&packet) else {
                continue;
            };
            self.scratch.clear();
            buf.copy_to_vec_interleaved::<f32>(&mut self.scratch);
            let skip = self.skip.min(self.scratch.len());
            self.skip -= skip;
            push_stereo(&self.scratch[skip..], self.channels, out);
            return true;
        }
    }

    fn seek(&mut self, frame: u64) -> bool {
        use symphonia::core::formats::{SeekMode, SeekTo};
        let ts = symphonia::core::units::Timestamp::from(frame as i64);
        let res = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Timestamp {
                ts,
                track_id: self.track,
            },
        );
        let Ok(found) = res else { return false };
        self.decoder.reset();
        // Accurate seeks land at the start of the containing WAV/FLAC packet.
        self.skip = frame.saturating_sub(found.actual_ts.get() as u64) as usize * self.channels;
        true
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
    // Raw PCM frame and file offset of each complete page encountered.
    pages: Vec<(u64, u64)>,
    raw_frame: u64,
    pre_skip: u64,
    reader: ogg::PacketReader<File>,
    decoder: opus::Decoder,
    channels: usize,
    skip: u64,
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
        let pre_skip = u64::from(u16::from_le_bytes([head.data[10], head.data[11]]));
        let ch = if channels == 1 { opus::Channels::Mono } else { opus::Channels::Stereo };
        let decoder = opus::Decoder::new(48_000, ch).map_err(|e| e.to_string())?;
        reader.read_packet_expected().map_err(|e| e.to_string())?; // OpusTags
        let offset = reader.get_mut().stream_position().map_err(|e| e.to_string())?;
        Ok(Self {
            pages: vec![(0, offset)],
            raw_frame: 0,
            pre_skip,
            reader,
            decoder,
            channels: channels.min(2),
            skip: pre_skip,
            pcm: vec![0.0; 5760 * 2],
        })
    }
}

// Opus requires 80 ms of preroll when seeking into a stream.
const PREROLL: u64 = 3840;

impl Decoder for OpusDecoder {
    fn next(&mut self, out: &mut Vec<f32>) -> bool {
        loop {
            let Ok(Some(packet)) = self.reader.read_packet() else {
                return false;
            };
            // Granule positions describe whole pages. Count individual packet
            // durations so a seek can land inside any packet on that page.
            let Ok(n) = self.decoder.get_nb_samples(&packet.data) else { continue };
            let start = self.raw_frame;
            self.raw_frame += n as u64;
            if packet.last_in_page()
                && self.raw_frame > self.pages.last().expect("initial offset").0
                && let Ok(offset) = self.reader.get_mut().stream_position()
            {
                self.pages.push((self.raw_frame, offset));
            }
            if self.skip >= n as u64 + PREROLL {
                self.skip -= n as u64;
                return true;
            }
            let Ok(n) = self.decoder.decode_float(&packet.data, &mut self.pcm, false) else {
                continue;
            };
            let end =
                if packet.last_in_stream() { n.min(packet.absgp_page().saturating_sub(start) as usize) } else { n };
            let skip = self.skip.min(end as u64);
            self.skip -= skip;
            push_stereo(&self.pcm[skip as usize * self.channels..end * self.channels], self.channels, out);
            return true;
        }
    }

    fn seek(&mut self, frame: u64) -> bool {
        let target = frame + self.pre_skip;
        let index = self
            .pages
            .partition_point(|&(pos, _)| pos <= target.saturating_sub(PREROLL));
        let (start, offset) = self.pages[index - 1];
        if self.reader.seek_bytes(SeekFrom::Start(offset)).is_err() || self.decoder.reset_state().is_err() {
            return false;
        }
        self.raw_frame = start;
        self.skip = target - start;
        true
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

type LoopRange = (u64, u64);

fn frames(seconds: f64) -> u64 {
    (seconds * RATE as f64).round().clamp(0.0, i64::MAX as f64) as u64
}

#[derive(Clone, Copy)]
struct Request {
    start: u64,
    speed: f64,
    range: Option<LoopRange>,
}

struct Transport {
    position: u64,
    request: Option<Request>,
    finished: bool,
}

struct Shared {
    // Only the UI and decoder use this lock. The output callback stays lock-free.
    transport: Mutex<Transport>,
    playing: AtomicBool,
    stop: AtomicBool,
    flush: AtomicBool,
    // Gate playback immediately, even before the decoder notices a seek.
    changing: AtomicBool,
}

impl Shared {
    fn new(request: Request) -> Self {
        Self {
            transport: Mutex::new(Transport {
                position: request.start,
                request: Some(request),
                finished: false,
            }),
            playing: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            flush: AtomicBool::new(false),
            changing: AtomicBool::new(false),
        }
    }

    fn transport(&self) -> std::sync::MutexGuard<'_, Transport> {
        self.transport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed) && !self.transport().finished
    }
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

pub struct Player {
    current: Option<Playback>,
    speed: f64,
    looping: Option<(Uuid, LoopRange)>,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            current: None,
            speed: 1.0,
            looping: None,
        }
    }
}

impl Player {
    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn set_speed(&mut self, speed: f64) {
        if !speed.is_finite() {
            return;
        }
        let speed = speed.clamp(0.5, 2.0);
        if (self.speed - speed).abs() > f64::EPSILON {
            self.speed = speed;
            self.refresh();
        }
    }

    fn range(&self, id: Uuid) -> Option<LoopRange> {
        self.looping
            .filter(|&(owner, _)| id == owner)
            .map(|(_, range)| range)
    }

    pub fn loop_range(&self, id: Uuid) -> Option<(f64, f64)> {
        self.range(id)
            .map(|(a, b)| (a as f64 / RATE as f64, b as f64 / RATE as f64))
    }

    /// The start is inclusive and the end exclusive, in recording seconds.
    pub fn set_loop(&mut self, id: Uuid, range: Option<(f64, f64)>) {
        let range = range
            .filter(|(a, b)| a.is_finite() && b.is_finite())
            .map(|(a, b)| (frames(a), frames(b)))
            .filter(|(a, b)| a < b);
        if self.range(id) == range {
            return;
        }
        let previous = self.looping;
        self.looping = range.map(|range| (id, range));
        if self.is_active(id) || previous.is_some_and(|(owner, _)| self.is_active(owner)) {
            self.refresh();
        }
    }

    fn refresh(&self) {
        let Some(p) = &self.current else { return };
        let mut state = p.shared.transport();
        if state.finished {
            return;
        }
        let range = self.range(p.id);
        let mut start = state.position;
        if let Some((a, b)) = range
            && !(a..b).contains(&start)
        {
            start = a;
        }
        p.shared.changing.store(true, Ordering::Release);
        state.position = start;
        state.request = Some(Request {
            start,
            speed: self.speed,
            range,
        });
    }

    pub fn is_playing(&self, id: Uuid) -> bool {
        self.current
            .as_ref()
            .is_some_and(|p| p.id == id && p.shared.is_playing())
    }

    pub fn is_active(&self, id: Uuid) -> bool {
        self.current.as_ref().is_some_and(|p| p.id == id)
    }

    /// Seconds played of the active recording.
    pub fn position(&self, id: Uuid) -> Option<f64> {
        self.current
            .as_ref()
            .filter(|p| p.id == id)
            .map(|p| p.shared.transport().position as f64 / RATE as f64)
    }

    pub fn any_playing(&self) -> bool {
        self.current.as_ref().is_some_and(|p| p.shared.is_playing())
    }

    pub fn toggle(&mut self, id: Uuid, path: &Path) -> Result<(), String> {
        if let Some(p) = &self.current
            && p.id == id
            && !p.shared.transport().finished
        {
            p.shared.playing.fetch_xor(true, Ordering::Relaxed);
            return Ok(());
        }
        self.play(id, path, self.range(id).map_or(0, |(a, _)| a))
    }

    pub fn seek(&mut self, id: Uuid, path: &Path, seconds: f64) -> Result<(), String> {
        let start = frames(seconds);
        if self.range(id).is_some_and(|(a, b)| !(a..b).contains(&start)) {
            self.looping = None;
        }
        if let Some(p) = &self.current
            && p.id == id
        {
            let mut state = p.shared.transport();
            if !state.finished {
                p.shared.changing.store(true, Ordering::Release);
                state.position = start;
                state.request = Some(Request {
                    start,
                    speed: self.speed,
                    range: self.range(id),
                });
                p.shared.playing.store(true, Ordering::Release);
                return Ok(());
            }
        }
        self.play(id, path, start)
    }

    pub fn stop(&mut self) {
        self.current = None;
    }

    fn start_request(&mut self, id: Uuid, start: u64) -> Request {
        self.looping = self.looping.filter(|&(owner, _)| owner == id);
        Request {
            start,
            speed: self.speed,
            range: self.range(id),
        }
    }

    fn play(&mut self, id: Uuid, path: &Path, start: u64) -> Result<(), String> {
        let decoder = open_decoder(path)?;
        self.current = None;
        let shared = Arc::new(Shared::new(self.start_request(id, start)));
        let s = shared.clone();
        let join = std::thread::Builder::new()
            .name("ar-player".into())
            .spawn(move || {
                if let Err(e) = run(decoder, &s) {
                    tracing::warn!("playback: {e}");
                }
                s.transport().finished = true;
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

// Decoder packets can straddle B. Trim in source frames before resampling,
// feeding consecutive wraps through the same filter to preserve its phase.
struct Source {
    cursor: u64,
    range: Option<LoopRange>,
    cache: Vec<f32>,
}

impl Source {
    fn next(&mut self, decoder: &mut dyn Decoder, pcm: &mut Vec<f32>) -> bool {
        pcm.clear();
        if let Some((a, b)) = self.range
            && self.cursor == b
        {
            if self.cache.len() as u64 / 2 == b - a {
                pcm.extend_from_slice(&self.cache);
                return true;
            }
            if !decoder.seek(a) {
                return false;
            }
            self.cursor = a;
        }
        if !decoder.next(pcm) {
            // A rounded duration can put B just past the last packet.
            if let Some((a, _)) = self.range
                && self.cursor > a
            {
                self.range = Some((a, self.cursor));
                return true;
            }
            return false;
        }
        if let Some((a, b)) = self.range {
            pcm.truncate((b - self.cursor) as usize * 2);
            // Avoid repeated disk seeks and codec preroll on short loops.
            if b - a <= RATE * 2 && self.cursor == a + self.cache.len() as u64 / 2 {
                self.cache.extend_from_slice(pcm);
            }
        }
        self.cursor += pcm.len() as u64 / 2;
        true
    }
}

// One uninterrupted run at a fixed speed. A seek or control change replaces
// the whole segment, including filter history and any unqueued output.
struct Segment {
    source: Source,
    start: u64,
    ratio: f64,
    resampler: StreamResampler,
    delay: usize,
    input_frames: u64,
    written: u64,
    pending: Vec<f32>,
    offset: usize,
    ended: bool,
}

impl Segment {
    fn new(request: Request, rate: u32) -> Self {
        let ratio = f64::from(rate) / RATE as f64 / request.speed;
        let resampler = StreamResampler::new(ratio, 1.0);
        // StreamResampler uses a 64-tap sinc filter except in passthrough.
        let delay = if resampler.is_adjustable() { (32.0 * ratio) as usize } else { 0 };
        Self {
            source: Source {
                cursor: request.start,
                range: request.range,
                cache: Vec::new(),
            },
            start: request.start,
            ratio,
            resampler,
            delay,
            input_frames: 0,
            written: 0,
            pending: Vec::new(),
            offset: 0,
            ended: false,
        }
    }

    fn position(&self, queued: u64) -> u64 {
        let played = self.written - queued;
        let elapsed = ((played as f64 / self.ratio) as u64).min(self.input_frames);
        let frame = self.start + elapsed;
        if let Some((a, b)) = self.source.range { a + (frame - a) % (b - a) } else { frame }
    }

    fn fill(&mut self, decoder: &mut dyn Decoder, pcm: &mut Vec<f32>) {
        self.pending.clear();
        self.offset = 0;
        if self.source.next(decoder, pcm) {
            self.input_frames += pcm.len() as u64 / 2;
        } else {
            self.ended = true;
            // Drain the partial 128-frame chunk and the sinc filter tail.
            pcm.resize(256 * 2, 0.0);
        }
        self.resampler.process(pcm, |out| {
            let trim = self.delay.min(out.len() / 2);
            self.delay -= trim;
            self.pending.extend_from_slice(&out[trim * 2..]);
        });
        if self.ended {
            let total = (self.input_frames as f64 * self.ratio).round() as u64;
            self.pending
                .truncate(total.saturating_sub(self.written) as usize * 2);
        }
    }

    fn push(&mut self, producer: &mut rtrb::Producer<[f32; 2]>) {
        let (sent, _) = producer.push_partial_slice(self.pending[self.offset..].as_chunks::<2>().0);
        self.offset += sent.len() * 2;
        self.written += sent.len() as u64;
    }
}

fn run(mut decoder: Box<dyn Decoder>, shared: &Arc<Shared>) -> Result<(), String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("no output device")?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    let rate = config.sample_rate();
    let channels = config.channels() as usize;
    let (mut producer, mut consumer) = rtrb::RingBuffer::<[f32; 2]>::new(RATE as usize);
    let cb_shared = shared.clone();
    let error_shared = shared.clone();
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
                let playing = cb_shared.playing.load(Ordering::Acquire) && !cb_shared.changing.load(Ordering::Acquire);
                for frame in data.chunks_mut(channels) {
                    let [l, r] = if playing { consumer.pop().unwrap_or_default() } else { [0.0; 2] };
                    if channels == 1 {
                        frame[0] = f32::midpoint(l, r);
                    } else {
                        frame[0] = l;
                        frame[1] = r;
                        for s in &mut frame[2..] {
                            *s = 0.0;
                        }
                    }
                }
            },
            move |e| {
                error_shared.stop.store(true, Ordering::Relaxed);
                tracing::warn!("player output: {e}");
            },
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;

    let mut pcm = Vec::with_capacity(16384);
    let initial = shared
        .transport()
        .request
        .take()
        .expect("initial playback request");
    let mut segment = Segment::new(initial, rate);
    if initial.start > 0 && !decoder.seek(initial.start) {
        return Err("cannot seek recording".into());
    }
    while !shared.stop.load(Ordering::Relaxed) {
        let queued = (producer.buffer().capacity() - producer.slots()) as u64;
        let drained = segment.ended && segment.offset == segment.pending.len();
        let request = {
            let mut state = shared.transport();
            if state.request.is_none() {
                if drained && queued == 0 {
                    state.position = segment.source.cursor;
                    state.finished = true;
                    break;
                }
                if shared.changing.load(Ordering::Relaxed) {
                    shared.changing.store(false, Ordering::Release);
                }
                state.position = segment.position(queued);
            }
            state.request.take()
        };
        if let Some(request) = request {
            shared.flush.store(true, Ordering::Release);
            segment = Segment::new(request, rate);
            if !decoder.seek(request.start) {
                return Err("cannot seek recording".into());
            }
            // Never queue new audio until the callback has discarded the old
            // queue. Pausing does not suspend callbacks or this handshake.
            while shared.flush.load(Ordering::Acquire) && !shared.stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            continue;
        }
        if drained || producer.slots() == 0 {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        if segment.offset == segment.pending.len() {
            segment.fill(&mut *decoder, &mut pcm);
        }
        segment.push(&mut producer);
    }
    drop(stream);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ramp {
        frame: u64,
        end: u64,
    }

    impl Decoder for Ramp {
        fn next(&mut self, pcm: &mut Vec<f32>) -> bool {
            if self.frame >= self.end {
                return false;
            }
            let end = (self.frame + 317).min(self.end);
            for i in self.frame..end {
                let v = i as f32 / self.end as f32;
                pcm.extend([v, -v]);
            }
            self.frame = end;
            true
        }

        fn seek(&mut self, frame: u64) -> bool {
            self.frame = frame;
            true
        }
    }

    #[test]
    fn controls_are_scoped_to_the_take_except_speed() {
        let mut player = Player::default();
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let path = Path::new("unused");
        player.set_loop(id, Some((1.0, 2.0)));
        assert_eq!(player.loop_range(id), Some((1.0, 2.0)));
        assert_eq!(player.loop_range(other), None);
        assert!((player.speed() - 1.0).abs() < f64::EPSILON);
        // A paused transport without a decoder thread or device.
        let shared = Arc::new(Shared::new(Request {
            start: 0,
            speed: 1.0,
            range: None,
        }));
        shared.playing.store(false, Ordering::Relaxed);
        player.current = Some(Playback {
            id,
            shared: shared.clone(),
            join: None,
        });
        player.set_speed(0.25);
        assert!((player.speed() - 0.5).abs() < f64::EPSILON);
        assert_eq!(player.position(id), Some(1.0));
        assert!(!player.is_playing(id));
        player.seek(id, path, 1.5).unwrap();
        player.toggle(id, path).unwrap();
        player.set_speed(5.0);
        player.set_speed(f64::NAN);
        assert!(!player.is_playing(id));
        let req = shared.transport().request.unwrap();
        assert_eq!(req.start, 72_000);
        assert_eq!(req.range, Some((48_000, 96_000)));
        assert!((req.speed - 2.0).abs() < f64::EPSILON);
        player.seek(id, path, 2.0).unwrap();
        assert_eq!(player.loop_range(id), None);
        assert_eq!(shared.transport().request.unwrap().range, None);
        assert!(player.is_playing(id));
        player.set_loop(id, Some((3.0, 4.0)));
        assert_eq!(player.position(id), Some(3.0));
        player.set_loop(other, Some((1.0, 5.0)));
        assert_eq!(player.loop_range(id), None);
        player.set_loop(id, None);
        assert_eq!(player.loop_range(other), Some((1.0, 5.0)));
        player.stop();
        let request = player.start_request(id, 0);
        assert!(request.range.is_none());
        assert_eq!(player.loop_range(other), None);
        assert!((request.speed - 2.0).abs() < f64::EPSILON);
    }

    #[test]
    fn loop_wraps_mid_packet_and_tracks_consumption() {
        let mut decoder = Ramp { frame: 9, end: 100 };
        let request = Request {
            start: 9,
            speed: 1.0,
            range: Some((7, 12)),
        };
        let mut segment = Segment::new(request, 48_000);
        let mut pcm = Vec::new();
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(3);
        for i in 0..150 {
            while consumer.slots() == 0 {
                if segment.offset == segment.pending.len() {
                    segment.fill(&mut decoder, &mut pcm);
                    assert!(!segment.ended);
                }
                segment.push(&mut producer);
            }
            let expected = 7 + (i + 2) % 5;
            assert_eq!(segment.position(consumer.slots() as u64), expected);
            let [l, r] = consumer.pop().unwrap();
            assert!((l - expected as f32 / 100.0).abs() < f32::EPSILON);
            assert!((l + r).abs() < f32::EPSILON);
        }
    }

    #[test]
    fn fractional_speed_wraps_at_eof_without_restarting_the_filter() {
        let mut decoder = Ramp { frame: 107, end: 211 };
        let request = Request {
            start: 107,
            speed: 1.25,
            range: Some((107, 212)),
        };
        let mut segment = Segment::new(request, 48_000);
        let mut pcm = Vec::new();
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(2048);
        for _ in 0..20 {
            segment.fill(&mut decoder, &mut pcm);
            assert!(!segment.ended);
            segment.push(&mut producer);
        }
        assert!(consumer.slots() > 1200);
        for i in 0..1200 {
            let frame = 107 + (i * 5 / 4) % 104;
            assert_eq!(segment.position(consumer.slots() as u64), frame);
            let [l, _] = consumer.pop().unwrap();
            assert!(l > 0.3);
        }
    }

    #[test]
    fn speed_resamples_without_losing_partial_packets_or_the_tail() {
        for (rate, speed) in [(48_000, 0.5), (48_000, 2.0), (44_100, 1.25)] {
            let mut decoder = Ramp { frame: 0, end: 2003 };
            let mut segment = Segment::new(
                Request {
                    start: 0,
                    speed,
                    range: None,
                },
                rate,
            );
            let mut pcm = Vec::new();
            let (mut producer, mut consumer) = rtrb::RingBuffer::new(37);
            let mut samples = Vec::new();
            while !segment.ended {
                segment.fill(&mut decoder, &mut pcm);
                while segment.offset < segment.pending.len() {
                    segment.push(&mut producer);
                    while let Ok([l, r]) = consumer.pop() {
                        assert!((l + r).abs() < 1e-6);
                        samples.push(l);
                    }
                }
            }
            let expected = (2003.0 * f64::from(rate) / (48_000.0 * speed)).round() as usize;
            assert_eq!(samples.len(), expected);
            assert!((samples[expected / 2] - 0.5).abs() < 0.005);
            assert!(samples[expected - 5] > 0.9);
        }
    }
    #[test]
    fn wav_seek_discards_the_packet_prefix() {
        let path = std::env::temp_dir().join(format!("{}.wav", Uuid::new_v4()));
        let mut bytes = b"RIFF".to_vec();
        bytes.extend(2036u32.to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(48_000u32.to_le_bytes());
        bytes.extend(96_000u32.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(2000u32.to_le_bytes());
        for sample in 0i16..1000 {
            bytes.extend(sample.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();
        let decoder = open_decoder(&path);
        std::fs::remove_file(path).unwrap();
        let mut decoder = decoder.unwrap();
        for frame in [723, 42, 0, 999] {
            let mut pcm = Vec::new();
            assert!(decoder.seek(frame));
            assert!(decoder.next(&mut pcm));
            assert!((pcm[0] * 32768.0 - frame as f32).abs() < 0.01);
        }
    }

    #[test]
    fn flac_seek_tracks_a_recorded_ramp_across_blocks() {
        for frames in [960usize, 8192, 24_000] {
            let path = std::env::temp_dir().join(format!("{}.flac", Uuid::new_v4()));
            let (mut tx, rx) = rtrb::RingBuffer::new(frames * 2);
            for i in 0..frames {
                let value = i as f32 / 32_768.;
                tx.push(value).unwrap();
                tx.push(value).unwrap();
            }
            drop(tx);
            let recorder = ar_recorder::start(
                ar_recorder::RecorderConfig {
                    id: Uuid::new_v4(),
                    session_id: Uuid::new_v4(),
                    session_name: "Test".into(),
                    applications: vec!["Music".into()],
                    path: path.clone(),
                    format: ar_graph::RecordFormat::Flac { bits: 24 },
                    channels: ar_graph::RecordChannels::Mono,
                },
                rx,
                Arc::default(),
            )
            .unwrap();
            let recording = recorder.finish().unwrap();
            assert_eq!(recording.applications, ["Music"]);
            assert!(recording.error.is_none());
            let mut bytes = std::fs::read(&path).unwrap();
            assert_eq!(&bytes[8..12], &[16, 0, 16, 0]);
            let mut decoder = open_decoder(&path).unwrap();
            let mut pcm = Vec::new();
            while decoder.next(&mut pcm) {}
            assert_eq!(pcm.len(), frames * 2);
            if frames == 24_000 {
                // Recreate the 0.2.0 STREAMINFO minimum including the short tail.
                bytes[8..10].copy_from_slice(&3520u16.to_be_bytes());
                std::fs::write(&path, &bytes).unwrap();
                let mut source = playback_source(File::open(&path).unwrap()).unwrap();
                source.seek(SeekFrom::Start(8)).unwrap();
                let mut byte = [0];
                source.read_exact(&mut byte).unwrap();
                assert_eq!(byte, [16]);
                source.read_exact(&mut byte).unwrap();
                assert_eq!(byte, [0]);
                decoder = open_decoder(&path).unwrap();
                pcm.clear();
                while decoder.next(&mut pcm) {}
                assert_eq!(pcm.len(), frames * 2);
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
            }
            std::fs::remove_file(path).unwrap();
            for frame in [frames as u64 - 1, 3, 0, frames as u64 / 2] {
                pcm.clear();
                assert!(decoder.seek(frame), "seek to {frame}");
                while pcm.is_empty() && decoder.next(&mut pcm) {}
                assert!(!pcm.is_empty(), "no samples at {frame}");
                assert!((pcm[0] * 32768. - frame as f32).abs() < 0.1, "expected {frame} got {}", pcm[0] * 32768.);
            }
        }
    }

    #[test]
    fn opus_seek_preserves_the_target_packet_and_trims_padding() {
        use ogg::writing::{
            PacketWriteEndInfo::{EndPage, EndStream, NormalPacket},
            PacketWriter,
        };
        let path = std::env::temp_dir().join(format!("{}.opus", Uuid::new_v4()));
        let mut encoder = opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Audio).unwrap();
        let skip = encoder.get_lookahead().unwrap() as u16;
        let mut writer = PacketWriter::new(File::create_new(&path).unwrap());
        let mut head = b"OpusHead".to_vec();
        head.extend([1, 1]);
        head.extend(skip.to_le_bytes());
        head.extend(48_000u32.to_le_bytes());
        head.extend([0; 3]);
        writer.write_packet(head, 1, EndPage, 0).unwrap();
        writer
            .write_packet(b"OpusTags".to_vec(), 1, EndPage, 0)
            .unwrap();
        let total = 14_500;
        for i in 1..=16 {
            let mut packet = vec![0; 4000];
            let n = encoder.encode_float(&[0.0; 960], &mut packet).unwrap();
            packet.truncate(n);
            let end = if i == 16 {
                EndStream
            } else if i % 4 == 0 {
                EndPage
            } else {
                NormalPacket
            };
            writer
                .write_packet(packet, 1, end, (i * 960).min(total + u64::from(skip)))
                .unwrap();
        }
        drop(writer);
        let decoder = open_decoder(&path);
        std::fs::remove_file(path).unwrap();
        let mut decoder = decoder.unwrap();
        for frame in [337, 9807, 4857, 0, total - 1] {
            let mut pcm = Vec::new();
            assert!(decoder.seek(frame));
            while decoder.next(&mut pcm) {}
            assert_eq!(pcm.len() as u64 / 2, total - frame);
        }
    }
}
