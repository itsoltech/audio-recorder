//! Ring-buffer endpoints between device callbacks and the session thread.
//!
//! A source endpoint lives for a whole session run. Device streams come and
//! go (app relaunch, device replug); each new stream gets a fresh
//! `SourceWriter` that converts the device rate to 48 kHz and writes into
//! the same ring. The engine-side `SourceReader` corrects the remaining clock
//! drift with a slowly adjusted resampler driven by the ring fill level.
//! Sink endpoints mirror this for output devices.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use ar_graph::ChannelSel;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::resample::StreamResampler;
use crate::telemetry::BlockTelemetry;
use crate::{AudioBuf, QUANTUM, SAMPLE_RATE};

const RING_FRAMES: usize = SAMPLE_RATE as usize; // 1 s
const MAX_DRIFT: f64 = 1.005;

/// Fifo of interleaved stereo frames with a fixed capacity.
struct Fifo {
    buf: Vec<f32>,
    head: usize,
    len: usize,
}

impl Fifo {
    fn new(frames: usize) -> Self {
        Self {
            buf: vec![0.0; frames * 2],
            head: 0,
            len: 0,
        }
    }

    fn frames(&self) -> usize {
        self.len / 2
    }

    fn push(&mut self, data: &[f32]) {
        let cap = self.buf.len();
        for &s in data {
            if self.len == cap {
                // Full: drop the oldest sample.
                self.head = (self.head + 1) % cap;
                self.len -= 1;
            }
            let idx = (self.head + self.len) % cap;
            self.buf[idx] = s;
            self.len += 1;
        }
    }

    fn pop(&mut self) -> f32 {
        let s = self.buf[self.head];
        self.head = (self.head + 1) % self.buf.len();
        self.len -= 1;
        s
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

/// PI controller that turns a fill-level error into a resampling ratio.
struct DriftControl {
    avg: f64,
    integral: f64,
}

impl DriftControl {
    fn new() -> Self {
        Self {
            avg: 0.0,
            integral: 0.0,
        }
    }

    fn reset(&mut self, fill: f64) {
        self.avg = fill;
        self.integral = 0.0;
    }

    /// Returns the relative ratio; `> 1` produces more output per input.
    fn update(&mut self, fill: f64, target: f64, invert: bool) -> f64 {
        self.avg += (fill - self.avg) * 0.01;
        let err = (self.avg - target) / f64::from(SAMPLE_RATE);
        self.integral = (self.integral + err * 0.0002).clamp(-0.004, 0.004);
        let corr = (err * 0.05 + self.integral).clamp(-0.0045, 0.0045);
        if invert { 1.0 + corr } else { 1.0 - corr }
    }
}

fn channel_map(sel: ChannelSel, channels: usize) -> (usize, usize) {
    match sel {
        _ if channels == 1 => (0, 0),
        ChannelSel::Stereo { first } => {
            let l = (first as usize).min(channels - 1);
            (l, (l + 1).min(channels - 1))
        }
        ChannelSel::Mono { channel } => {
            let c = (channel as usize).min(channels - 1);
            (c, c)
        }
    }
}

// ---------------------------------------------------------------- sources

pub struct SourceShared {
    producer: Mutex<Producer<f32>>,
    /// Largest number of 48 kHz frames delivered by one callback.
    max_burst: AtomicU32,
    /// Bumped when a new stream attaches, so the reader re-primes.
    generation: AtomicU32,
    pub telemetry: Arc<BlockTelemetry>,
}

pub fn source_endpoint(telemetry: Arc<BlockTelemetry>) -> (Arc<SourceShared>, SourceReader) {
    let (producer, consumer) = RingBuffer::new(RING_FRAMES * 2);
    let shared = Arc::new(SourceShared {
        producer: Mutex::new(producer),
        max_burst: AtomicU32::new(QUANTUM as u32),
        generation: AtomicU32::new(0),
        telemetry,
    });
    let reader = SourceReader {
        consumer,
        shared: shared.clone(),
        drift: StreamResampler::new(1.0, MAX_DRIFT),
        control: DriftControl::new(),
        fifo: Fifo::new(8192),
        chunk: vec![0.0; 128 * 2],
        primed: false,
        generation: 0,
        fade_in: 0,
        margin: 0,
    };
    (shared, reader)
}

impl SourceShared {
    /// Creates a writer for a new device stream.
    pub fn writer(self: &Arc<Self>, device_rate: u32, channels: ChannelSel) -> SourceWriter {
        self.generation.fetch_add(1, Ordering::Relaxed);
        SourceWriter {
            shared: self.clone(),
            resampler: StreamResampler::new(f64::from(SAMPLE_RATE) / f64::from(device_rate), 1.0),
            channels,
            scratch: vec![0.0; 4096 * 2],
        }
    }
}

/// Owned by a device callback. Never blocks: if the ring is momentarily
/// locked by a stream swap, the buffer is dropped.
pub struct SourceWriter {
    shared: Arc<SourceShared>,
    resampler: StreamResampler,
    channels: ChannelSel,
    scratch: Vec<f32>,
}

impl SourceWriter {
    /// `data` is interleaved with `channels` channels at the device rate.
    pub fn write(&mut self, data: &[f32], channels: usize) {
        if channels == 0 {
            return;
        }
        let (l, r) = channel_map(self.channels, channels);
        let max_frames = self.scratch.len() / 2;
        for frames in data.chunks(max_frames * channels) {
            let n = frames.len() / channels;
            for i in 0..n {
                self.scratch[i * 2] = frames[i * channels + l];
                self.scratch[i * 2 + 1] = frames[i * channels + r];
            }
            let Ok(mut producer) = self.shared.producer.try_lock() else {
                return;
            };
            let mut burst = 0usize;
            self.resampler.process(&self.scratch[..n * 2], |out| {
                burst += out.len() / 2;
                let free = producer.slots();
                let take = out.len().min(free) & !1;
                if let Ok(chunk) = producer.write_chunk_uninit(take) {
                    chunk.fill_from_iter(out[..take].iter().copied());
                }
                if take < out.len() {
                    self.shared.telemetry.overruns.fetch_add(1, Ordering::Relaxed);
                }
            });
            self.shared
                .max_burst
                .fetch_max(burst as u32, Ordering::Relaxed);
        }
    }

    /// For sources that deliver separate channel slices (e.g. Core Audio).
    pub fn write_planar(&mut self, left: &[f32], right: &[f32]) {
        let n = left.len().min(right.len());
        let max_frames = self.scratch.len() / 2;
        let mut start = 0;
        while start < n {
            let end = (start + max_frames).min(n);
            let mut interleaved = std::mem::take(&mut self.scratch);
            for (i, k) in (start..end).enumerate() {
                interleaved[i * 2] = left[k];
                interleaved[i * 2 + 1] = right[k];
            }
            self.write(&interleaved[..(end - start) * 2], 2);
            self.scratch = interleaved;
            start = end;
        }
    }
}

/// Engine side of a source.
pub struct SourceReader {
    consumer: Consumer<f32>,
    shared: Arc<SourceShared>,
    drift: StreamResampler,
    control: DriftControl,
    fifo: Fifo,
    chunk: Vec<f32>,
    primed: bool,
    generation: u32,
    fade_in: usize,
    /// Extra buffering added after underruns (adaptive jitter margin).
    margin: usize,
}

impl SourceReader {
    fn target(&self) -> usize {
        self.shared.max_burst.load(Ordering::Relaxed) as usize + 2 * QUANTUM + self.margin
    }

    fn available(&self) -> usize {
        self.consumer.slots() / 2 + self.fifo.frames()
    }

    /// Fills `buf` with one quantum. Returns false (and silence) while the
    /// source has no data.
    pub fn read(&mut self, buf: &mut AudioBuf) -> bool {
        let generation = self.shared.generation.load(Ordering::Relaxed);
        if generation != self.generation {
            self.generation = generation;
            self.primed = false;
        }
        let target = self.target();
        if !self.primed {
            // Start with 10 ms of headroom above the target; the drift
            // control then settles the fill level at the target over a few
            // seconds. Anything beyond the start level is stale and dropped.
            let start_level = target + 2 * QUANTUM;
            let excess = self.available().saturating_sub(start_level);
            self.discard(excess);
            if self.available() < start_level {
                buf.clear();
                return false;
            }
            self.primed = true;
            self.control.reset(target as f64);
            self.fade_in = FADE_FRAMES;
        }
        // Far too much buffered (e.g. the session thread stalled): drop.
        if self.available() > target * 4 + SAMPLE_RATE as usize / 10 {
            let excess = self.available() - target;
            self.discard(excess);
            self.shared
                .telemetry
                .overruns
                .fetch_add(1, Ordering::Relaxed);
        }
        let rel = self.control.update(self.available() as f64, target as f64, false);
        self.drift.set_relative(rel);
        while self.fifo.frames() < QUANTUM {
            if self.consumer.slots() < self.chunk.len() {
                break;
            }
            let Ok(chunk) = self.consumer.read_chunk(self.chunk.len()) else {
                break;
            };
            let (a, b) = chunk.as_slices();
            self.chunk[..a.len()].copy_from_slice(a);
            self.chunk[a.len()..a.len() + b.len()].copy_from_slice(b);
            chunk.commit_all();
            let fifo = &mut self.fifo;
            self.drift.process(&self.chunk, |out| fifo.push(out));
        }
        if self.fifo.frames() < QUANTUM {
            // Underrun: emit what is there, then re-prime.
            for i in 0..QUANTUM {
                let (l, r) = if self.fifo.frames() > 0 {
                    (self.fifo.pop(), self.fifo.pop())
                } else {
                    (0.0, 0.0)
                };
                buf.ch[0][i] = l;
                buf.ch[1][i] = r;
            }
            self.primed = false;
            self.margin = (self.margin + QUANTUM).min(4 * QUANTUM);
            self.shared
                .telemetry
                .underruns
                .fetch_add(1, Ordering::Relaxed);
            return true;
        }
        for i in 0..QUANTUM {
            buf.ch[0][i] = self.fifo.pop();
            buf.ch[1][i] = self.fifo.pop();
        }
        self.apply_fade(buf);
        true
    }

    fn apply_fade(&mut self, buf: &mut AudioBuf) {
        if self.fade_in == 0 {
            return;
        }
        for i in 0..QUANTUM {
            let g = 1.0 - self.fade_in as f32 / FADE_FRAMES as f32;
            buf.ch[0][i] *= g;
            buf.ch[1][i] *= g;
            self.fade_in = self.fade_in.saturating_sub(1);
        }
    }

    fn discard(&mut self, mut frames: usize) {
        let from_fifo = frames.min(self.fifo.frames());
        for _ in 0..from_fifo * 2 {
            self.fifo.pop();
        }
        frames -= from_fifo;
        let samples = (frames * 2).min(self.consumer.slots());
        if let Ok(chunk) = self.consumer.read_chunk(samples) {
            chunk.commit_all();
        }
    }

    pub fn reset(&mut self) {
        self.fifo.clear();
        self.primed = false;
    }
}

const FADE_FRAMES: usize = SAMPLE_RATE as usize / 200; // 5 ms

// ------------------------------------------------------------------ sinks

pub struct SinkShared {
    consumer: Mutex<Consumer<f32>>,
    /// Largest number of 48 kHz frames requested by one callback.
    max_burst: AtomicU32,
    pub telemetry: Arc<BlockTelemetry>,
}

pub fn sink_endpoint(telemetry: Arc<BlockTelemetry>) -> (SinkWriter, Arc<SinkShared>) {
    let (producer, consumer) = RingBuffer::new(RING_FRAMES * 2);
    let shared = Arc::new(SinkShared {
        consumer: Mutex::new(consumer),
        max_burst: AtomicU32::new(QUANTUM as u32),
        telemetry,
    });
    let writer = SinkWriter {
        producer,
        shared: shared.clone(),
        drift: StreamResampler::new(1.0, MAX_DRIFT),
        control: DriftControl::new(),
        interleaved: vec![0.0; QUANTUM * 2],
        started: false,
    };
    (writer, shared)
}

impl SinkShared {
    pub fn reader(self: &Arc<Self>, device_rate: u32) -> SinkReader {
        SinkReader {
            shared: self.clone(),
            resampler: StreamResampler::new(f64::from(device_rate) / f64::from(SAMPLE_RATE), 1.0),
            fifo: Fifo::new(16384),
            chunk: vec![0.0; 128 * 2],
            device_rate,
            primed: false,
        }
    }
}

/// Engine side of an output device.
pub struct SinkWriter {
    producer: Producer<f32>,
    shared: Arc<SinkShared>,
    drift: StreamResampler,
    control: DriftControl,
    interleaved: Vec<f32>,
    started: bool,
}

impl SinkWriter {
    fn fill(&self) -> usize {
        (self.producer.buffer().capacity() - self.producer.slots()) / 2
    }

    pub fn write(&mut self, buf: &AudioBuf) {
        let target = self.shared.max_burst.load(Ordering::Relaxed) as usize + 2 * QUANTUM;
        let fill = self.fill();
        if !self.started {
            self.control.reset(target as f64);
            self.started = true;
        }
        // The device consumes slower than we produce when the ring grows:
        // produce fewer frames.
        let rel = self.control.update(fill as f64, target as f64, false);
        self.drift.set_relative(rel);
        for i in 0..QUANTUM {
            self.interleaved[i * 2] = buf.ch[0][i];
            self.interleaved[i * 2 + 1] = buf.ch[1][i];
        }
        let producer = &mut self.producer;
        let telemetry = &self.shared.telemetry;
        self.drift.process(&self.interleaved, |out| {
            let take = out.len().min(producer.slots()) & !1;
            if let Ok(chunk) = producer.write_chunk_uninit(take) {
                chunk.fill_from_iter(out[..take].iter().copied());
            }
            if take < out.len() {
                telemetry.overruns.fetch_add(1, Ordering::Relaxed);
            }
        });
    }
}

/// Owned by an output device callback.
pub struct SinkReader {
    shared: Arc<SinkShared>,
    resampler: StreamResampler,
    fifo: Fifo,
    chunk: Vec<f32>,
    device_rate: u32,
    primed: bool,
}

impl SinkReader {
    /// Fills interleaved `out` with `channels` channels at the device rate.
    pub fn read(&mut self, out: &mut [f32], channels: usize) {
        if channels == 0 {
            return;
        }
        let frames = out.len() / channels;
        let burst = (frames as u64 * u64::from(SAMPLE_RATE) / u64::from(self.device_rate)) as u32;
        self.shared.max_burst.fetch_max(burst, Ordering::Relaxed);
        let Ok(mut consumer) = self.shared.consumer.try_lock() else {
            out.fill(0.0);
            return;
        };
        let target = self.shared.max_burst.load(Ordering::Relaxed) as usize + 2 * QUANTUM;
        if !self.primed {
            if consumer.slots() / 2 < target + 2 * QUANTUM {
                out.fill(0.0);
                return;
            }
            self.primed = true;
        }
        while self.fifo.frames() < frames && consumer.slots() >= self.chunk.len() {
            let Ok(chunk) = consumer.read_chunk(self.chunk.len()) else {
                break;
            };
            let (a, b) = chunk.as_slices();
            self.chunk[..a.len()].copy_from_slice(a);
            self.chunk[a.len()..a.len() + b.len()].copy_from_slice(b);
            chunk.commit_all();
            let fifo = &mut self.fifo;
            self.resampler.process(&self.chunk, |o| fifo.push(o));
        }
        let short = self.fifo.frames() < frames;
        for f in 0..frames {
            let (l, r) = if self.fifo.frames() > 0 {
                (self.fifo.pop(), self.fifo.pop())
            } else {
                (0.0, 0.0)
            };
            let frame = &mut out[f * channels..(f + 1) * channels];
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
        if short {
            self.primed = false;
            self.shared
                .telemetry
                .underruns
                .fetch_add(1, Ordering::Relaxed);
        }
    }
}
