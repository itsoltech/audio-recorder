//! Real-time audio processing blocks. Everything here works on fixed-size
//! stereo quanta and never allocates in `process`.

mod bypass;
mod compressor;
mod denoise;
mod eq;
mod limiter;
mod params;
mod volume;

pub use bypass::Bypass;
pub use compressor::Compressor;
pub use denoise::Denoise;
pub use eq::{Eq5, response_db};
pub use limiter::Limiter;
pub use params::{MAX_PARAMS, ParamBank, ParamCodec};
pub use volume::Volume;

pub const SAMPLE_RATE: u32 = 48_000;
pub const QUANTUM: usize = 240;

/// One quantum of planar stereo audio.
#[derive(Clone)]
pub struct AudioBuf {
    pub ch: [[f32; QUANTUM]; 2],
}

impl Default for AudioBuf {
    fn default() -> Self {
        Self {
            ch: [[0.0; QUANTUM]; 2],
        }
    }
}

impl AudioBuf {
    pub fn clear(&mut self) {
        for c in &mut self.ch {
            c.fill(0.0);
        }
    }

    pub fn copy_from(&mut self, other: &AudioBuf) {
        self.ch = other.ch;
    }

    pub fn add_from(&mut self, other: &AudioBuf) {
        for (dst, src) in self.ch.iter_mut().zip(other.ch.iter()) {
            for (d, s) in dst.iter_mut().zip(src.iter()) {
                *d += *s;
            }
        }
    }

    pub fn scale(&mut self, g: f32) {
        for c in &mut self.ch {
            for s in c.iter_mut() {
                *s *= g;
            }
        }
    }

    pub fn levels(&self) -> Levels {
        let mut l = Levels::default();
        for (i, c) in self.ch.iter().enumerate() {
            let mut peak = 0.0f32;
            let mut sum = 0.0f32;
            for s in c {
                peak = peak.max(s.abs());
                sum += s * s;
            }
            l.peak[i] = peak;
            l.rms[i] = (sum / QUANTUM as f32).sqrt();
        }
        l.clip = l.peak[0] > 1.0 || l.peak[1] > 1.0;
        l
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Levels {
    pub peak: [f32; 2],
    pub rms: [f32; 2],
    pub clip: bool,
}

/// What a dynamics processor did in its last quantum, for the response
/// graphs: the loudest level its detector saw (linear) and how far it
/// turned the sound down (dB, zero or more).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Dynamics {
    pub level: f32,
    pub reduction_db: f32,
}

/// An in-place stereo processor.
pub trait Processor: Send {
    /// Re-reads parameters; called once per quantum before `process` when
    /// the parameter bank changed.
    fn set_params(&mut self, values: &[f32]);
    fn process(&mut self, buf: &mut AudioBuf);
    /// Delay in samples added by the processor.
    fn latency(&self) -> usize {
        0
    }
    /// Detector level and gain reduction of the last quantum, for
    /// processors that control level.
    fn dynamics(&self) -> Option<Dynamics> {
        None
    }
}

pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn lin_to_db(lin: f32) -> f32 {
    20.0 * lin.max(1e-9).log10()
}

/// Per-sample coefficient of a one-pole smoother with time constant `ms`.
pub fn one_pole_coef(ms: f32) -> f32 {
    if ms <= 0.0 {
        return 1.0;
    }
    1.0 - (-1.0 / (ms * 0.001 * SAMPLE_RATE as f32)).exp()
}
