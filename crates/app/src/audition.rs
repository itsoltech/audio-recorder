//! Pull live preview directly from the edited recording. A stage only reads
//! ahead within its own selection. Each keeps one block, independent of the
//! take length and of the amount of latency the plug-in reports.

use std::collections::VecDeque;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ar_dsp::{AudioBuf, Compressor, Denoise, Eq5, Limiter, Processor, QUANTUM, SAMPLE_RATE, Volume};
use ar_graph::{BlockKind, DenoiseParams};
use ar_library::edits::{EffectKind, Timeline};

use crate::player::{Decoder, open_edited};
use crate::vst::LiveHost;

// Two DSP quanta fit in the host's 512-frame buffer.
const BLOCK: usize = 2 * QUANTUM;
const _: () = assert!(BLOCK <= 512);
const MAX_LATENCY: u32 = 60 * SAMPLE_RATE;

pub fn decoder(
    path: &Path,
    timeline: &Timeline,
    mut hosts: Vec<Option<Arc<dyn Plugin>>>,
    end: u64,
) -> Result<Box<dyn Decoder>, String> {
    let source = open_edited(path, timeline)?;
    let stream = Audition::new(source, timeline, end, |index| hosts.get_mut(index)?.take())?;
    Ok(Box::new(stream))
}

pub(crate) trait Plugin: Send + Sync {
    fn reset(&self, frame: u64) -> Result<(), String>;
    fn process(&self, pcm: &mut [f32]) -> Result<(), String>;
    fn latency(&self) -> u32;
    fn pause(&self) -> Result<(), String>;
}

impl Plugin for LiveHost {
    fn reset(&self, frame: u64) -> Result<(), String> {
        self.reset(frame)
    }

    fn process(&self, pcm: &mut [f32]) -> Result<(), String> {
        self.process(pcm)
    }

    fn latency(&self) -> u32 {
        self.latency()
    }

    fn pause(&self) -> Result<(), String> {
        self.pause()
    }
}

struct Audition {
    input: Input,
    stages: Vec<Stage>,
    cursor: u64,
    end: u64,
    retrying: bool,
    error: Option<String>,
}

impl Audition {
    fn new(
        source: Box<dyn Decoder>,
        timeline: &Timeline,
        end: u64,
        mut plugin: impl FnMut(usize) -> Option<Arc<dyn Plugin>>,
    ) -> Result<Self, String> {
        if end > timeline.frames() {
            return Err("Preview ends past the end of the edit.".into());
        }
        let mut stages = Vec::with_capacity(timeline.effects.len());
        for (index, effect) in timeline.effects.iter().enumerate() {
            if !effect.enabled {
                continue;
            }
            let mut range = effect.range.clone().unwrap_or(0..end);
            range.end = range.end.min(end);
            if range.is_empty() {
                continue;
            }
            let kind = match &effect.kind {
                EffectKind::Gain(gain) => Kind::Gain(*gain),
                EffectKind::Block(BlockKind::SpeechDenoise(p)) if p.strength == 0.0 => continue,
                EffectKind::Block(p) => Kind::Block(Builtin {
                    kind: p.clone(),
                    processor: None,
                    dry: VecDeque::new(),
                }),
                EffectKind::Vst3(_) => Kind::Plugin(plugin(index).ok_or("The VST3 effect is not ready.")?),
            };
            stages.push(Stage {
                range,
                kind,
                active: false,
                block: [0.0; BLOCK * 2],
                input: 0,
                filled: 0,
                ready: 0..0,
                delay: None,
                skip: 0,
            });
        }
        Ok(Self {
            input: Input {
                source,
                packet: Vec::new(),
                offset: 0,
                stop: Arc::default(),
                budget: 0,
            },
            stages,
            cursor: 0,
            end,
            retrying: false,
            error: None,
        })
    }

    fn restart(&mut self, frame: u64) -> Result<(), String> {
        if frame > self.end {
            return Err("Preview starts past the end of the selection.".into());
        }
        self.input.packet.clear();
        self.input.offset = 0;
        if frame < self.end && (!self.input.source.seek(frame) || self.input.source.failed()) {
            return Err("Cannot seek the recording.".into());
        }
        self.cursor = frame;
        for stage in &mut self.stages {
            if self.input.stopped() {
                break;
            }
            if stage.range.contains(&frame) {
                stage.start(frame)?;
            } else {
                stage.pause()?;
            }
        }
        Ok(())
    }
}

impl Decoder for Audition {
    fn next(&mut self, out: &mut Vec<f32>) -> bool {
        if self.failed() || self.cursor == self.end || self.input.stopped() {
            return false;
        }
        // Yield preroll packets to the player during long codec seeks and
        // delay compensation so a new transport request can interrupt them.
        self.input.budget = 64;
        let count = (self.end - self.cursor).min(BLOCK as u64) as usize;
        let mut block = [0.0; BLOCK * 2];
        loop {
            let result = self
                .input
                .pull(&mut self.stages, self.cursor, &mut block[..count * 2]);
            if self.input.stopped() {
                return false;
            }
            match result {
                Ok(n) => {
                    if n > 0 {
                        out.extend_from_slice(&block[..n * 2]);
                        self.cursor += n as u64;
                        self.retrying = false;
                    }
                    return true;
                }
                Err(Failure::LatencyChanged) if !self.retrying => {
                    // Discard all downstream look-ahead. Replay from the
                    // first frame not yet handed to the player.
                    self.retrying = true;
                    if let Err(message) = self.restart(self.cursor) {
                        self.error = Some(message);
                        return false;
                    }
                }
                Err(Failure::LatencyChanged) => {
                    self.error = Some("The VST3 effect keeps changing latency. Stop adjusting it and retry.".into());
                    return false;
                }
                Err(Failure::Message(message)) => {
                    self.error = Some(message);
                    return false;
                }
            }
        }
    }

    fn seek(&mut self, frame: u64) -> bool {
        if self.failed() || self.input.stopped() {
            return false;
        }
        self.retrying = false;
        self.error = self.restart(frame).err();
        !self.failed()
    }

    fn failed(&self) -> bool {
        self.error.is_some()
    }

    fn error(&self) -> Option<String> {
        self.error.clone()
    }

    fn interactive(&self) -> bool {
        true
    }

    fn set_stop(&mut self, stop: Arc<AtomicBool>) {
        self.input.stop = stop;
    }
}

impl Drop for Audition {
    fn drop(&mut self) {
        // Only seek/next on the serialized player worker can activate a
        // stage. Dropping an unstarted decoder on the UI never sends IPC.
        for stage in &mut self.stages {
            let _ = stage.pause();
        }
    }
}

enum Failure {
    Message(String),
    LatencyChanged,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

fn validate(pcm: &[f32]) -> Result<(), Failure> {
    if pcm.iter().any(|s| !s.is_finite()) {
        return Err(Failure::Message("Audio contains a non-finite sample.".into()));
    }
    Ok(())
}

struct Input {
    source: Box<dyn Decoder>,
    packet: Vec<f32>,
    offset: usize,
    stop: Arc<AtomicBool>,
    budget: usize,
}

impl Input {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    // Pull up to one packet, in absolute edited frame coordinates. Recursion
    // is bounded by the validated timeline's effect count.
    fn pull(&mut self, stages: &mut [Stage], frame: u64, out: &mut [f32]) -> Result<usize, Failure> {
        if self.stopped() || self.budget == 0 {
            return Ok(0);
        }
        let Some((stage, upstream)) = stages.split_last_mut() else { return self.read(out) };
        if frame < stage.range.start {
            let n = (stage.range.start - frame).min((out.len() / 2) as u64) as usize;
            return self.pull(upstream, frame, &mut out[..n * 2]);
        }
        if frame >= stage.range.end {
            stage.pause()?;
            return self.pull(upstream, frame, out);
        }
        let remaining = stage.range.end - frame;
        if let Kind::Gain(gain) = &stage.kind {
            let n = remaining.min((out.len() / 2) as u64) as usize;
            let n = self.pull(upstream, frame, &mut out[..n * 2])?;
            for sample in &mut out[..n * 2] {
                *sample *= gain;
            }
            validate(&out[..n * 2])?;
            return Ok(n);
        }
        if !stage.active {
            stage.start(frame)?;
        }
        while stage.ready.is_empty() {
            if self.stopped() || self.budget == 0 {
                return Ok(0);
            }
            let fixed = matches!(stage.kind, Kind::Block(_));
            let size = if fixed {
                QUANTUM
            } else {
                let wanted = remaining.min((out.len() / 2) as u64) as usize;
                (wanted + stage.skip).min(BLOCK)
            };
            // Once the wet input ends, flush with local silence. Pulling
            // more here would change the look-ahead and lose the dry suffix.
            let count = (stage.range.end - stage.input).min(size as u64) as usize;
            // Only built-ins need a full quantum. Let a VST3 consume a
            // shorter upstream packet immediately, avoiding a whole extra
            // block of read-ahead per plug-in with even one frame of delay.
            while stage.filled < count && (fixed || stage.filled == 0) {
                let dst = &mut stage.block[stage.filled * 2..count * 2];
                let n = self.pull(upstream, stage.input + stage.filled as u64, dst)?;
                if n == 0 {
                    return Ok(0);
                }
                stage.filled += n;
            }
            if self.stopped() || self.budget == 0 {
                return Ok(0);
            }
            self.budget -= 1;
            let size = if stage.filled < count { stage.filled } else { size };
            stage.block[stage.filled * 2..size * 2].fill(0.0);
            stage.run(size, remaining)?;
            stage.input += stage.filled as u64;
            stage.filled = 0;
        }
        let n = stage.ready.len().min(out.len() / 2);
        let start = stage.ready.start;
        out[..n * 2].copy_from_slice(&stage.block[start * 2..(start + n) * 2]);
        stage.ready.start += n;
        Ok(n)
    }

    fn read(&mut self, out: &mut [f32]) -> Result<usize, Failure> {
        while self.offset == self.packet.len() {
            if self.stopped() || self.budget == 0 {
                return Ok(0);
            }
            self.budget -= 1;
            self.packet.clear();
            self.offset = 0;
            if !self.source.next(&mut self.packet) || self.source.failed() || !self.packet.len().is_multiple_of(2) {
                return Err(Failure::Message("Cannot decode the recording. It may be damaged or incomplete.".into()));
            }
        }
        let n = out.len().min(self.packet.len() - self.offset);
        out[..n].copy_from_slice(&self.packet[self.offset..self.offset + n]);
        self.offset += n;
        validate(&out[..n])?;
        Ok(n / 2)
    }
}

enum Kind {
    Gain(f32),
    Block(Builtin),
    Plugin(Arc<dyn Plugin>),
}

struct Stage {
    range: Range<u64>,
    kind: Kind,
    active: bool,
    // A block is either accumulating input or serving its aligned output.
    block: [f32; BLOCK * 2],
    input: u64,
    filled: usize,
    ready: Range<usize>,
    delay: Option<usize>,
    skip: usize,
}

impl Stage {
    fn start(&mut self, frame: u64) -> Result<(), String> {
        match &mut self.kind {
            Kind::Gain(_) => return Ok(()),
            Kind::Block(block) => block.reset()?,
            Kind::Plugin(host) => host.reset(frame)?,
        }
        self.active = true;
        self.input = frame;
        self.filled = 0;
        self.ready = 0..0;
        self.delay = None;
        self.skip = 0;
        Ok(())
    }

    fn pause(&mut self) -> Result<(), String> {
        if self.active {
            self.active = false;
            if let Kind::Plugin(host) = &self.kind {
                host.pause()?;
            }
        }
        Ok(())
    }

    fn run(&mut self, size: usize, remaining: u64) -> Result<(), Failure> {
        let pcm = &mut self.block[..size * 2];
        let delay = match &mut self.kind {
            Kind::Gain(_) => unreachable!("gain processes the upstream packet in place"),
            Kind::Block(block) => block.process(pcm),
            Kind::Plugin(host) => {
                host.process(pcm)?;
                let latency = host.latency();
                if latency > MAX_LATENCY {
                    return Err(Failure::Message("The plug-in reported over a minute of latency.".into()));
                }
                latency as usize
            }
        };
        validate(pcm)?;
        // A plug-in can announce its initial latency on the first block.
        match self.delay {
            None => {
                self.delay = Some(delay);
                self.skip = delay;
            }
            Some(previous) if previous != delay => return Err(Failure::LatencyChanged),
            _ => {}
        }
        let first = self.skip.min(size);
        self.skip -= first;
        self.ready = first..first + remaining.min((size - first) as u64) as usize;
        Ok(())
    }
}

struct Builtin {
    kind: BlockKind,
    processor: Option<Box<dyn Processor>>,
    dry: VecDeque<AudioBuf>,
}

impl Builtin {
    fn reset(&mut self) -> Result<(), String> {
        self.dry.clear();
        self.processor = Some(match &self.kind {
            BlockKind::Volume(p) => Box::new(Volume::new(p)),
            BlockKind::Compressor(p) => Box::new(Compressor::new(p)),
            BlockKind::Eq5(p) => Box::new(Eq5::new(p)),
            BlockKind::Limiter(p) => Box::new(Limiter::new(p)),
            BlockKind::SpeechDenoise(_) => Box::new(Denoise::new(&DenoiseParams { strength: 1.0 })),
            _ => return Err("Unsupported recording effect.".into()),
        });
        Ok(())
    }

    fn process(&mut self, pcm: &mut [f32]) -> usize {
        let mut buf = AudioBuf::default();
        for (i, &[l, r]) in pcm.as_chunks::<2>().0.iter().enumerate() {
            buf.ch[0][i] = l;
            buf.ch[1][i] = r;
        }
        let processor = self.processor.as_mut().expect("active DSP");
        let mut delay = processor.latency();
        // Match the offline mix, including the denoiser's extra 480 frames
        // of overlap in addition to the DSP's own frame buffer.
        let mut wet = 1.0;
        if let BlockKind::SpeechDenoise(p) = &self.kind {
            delay += 480;
            debug_assert!(delay.is_multiple_of(QUANTUM));
            wet = p.strength;
            if wet < 1.0 {
                self.dry.push_back(buf.clone());
            }
        }
        processor.process(&mut buf);
        if self.dry.len() > delay / QUANTUM {
            let mut dry = self.dry.pop_front().expect("delayed dry audio");
            dry.scale(1.0 - wet);
            buf.scale(wet);
            buf.add_from(&dry);
        }
        for (i, frame) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            *frame = [buf.ch[0][i], buf.ch[1][i]];
        }
        delay
    }
}

#[cfg(test)]
mod tests;
