use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use ar_dsp::Levels;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BlockState {
    Idle = 0,
    Running = 1,
    Waiting = 2,
    Warning = 3,
    Error = 4,
}

impl BlockState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => BlockState::Running,
            2 => BlockState::Waiting,
            3 => BlockState::Warning,
            4 => BlockState::Error,
            _ => BlockState::Idle,
        }
    }
}

/// Live values of one block, written by the audio thread and the session
/// supervisor, read by the UI.
#[derive(Default)]
pub struct BlockTelemetry {
    peak: [AtomicU32; 2],
    rms: [AtomicU32; 2],
    clip: AtomicBool,
    state: AtomicU8,
    pub underruns: AtomicU32,
    pub overruns: AtomicU32,
    /// Seconds of audio dropped by this block (e.g. disk full).
    pub dropped_frames: AtomicU64,
    /// Detector level (linear) and gain reduction (dB) of a Compressor or
    /// Limiter, the largest since the last read.
    dyn_level: AtomicU32,
    dyn_reduction: AtomicU32,
    /// Short label shown on the block, and the full message.
    message: std::sync::Mutex<(Option<&'static str>, Option<String>)>,
}

impl BlockTelemetry {
    pub fn record_levels(&self, l: &Levels) {
        for i in 0..2 {
            // Peaks are non-negative, so the bit pattern orders like the value.
            self.peak[i].fetch_max(l.peak[i].to_bits(), Ordering::Relaxed);
            self.rms[i].store(l.rms[i].to_bits(), Ordering::Relaxed);
        }
        if l.clip {
            self.clip.store(true, Ordering::Relaxed);
        }
    }

    pub fn record_dynamics(&self, level: f32, reduction_db: f32) {
        // Both are non-negative, so the bit patterns order like the values.
        self.dyn_level
            .fetch_max(level.max(0.0).to_bits(), Ordering::Relaxed);
        self.dyn_reduction
            .fetch_max(reduction_db.max(0.0).to_bits(), Ordering::Relaxed);
    }

    /// Detector level and gain reduction since the last call.
    pub fn take_dynamics(&self) -> (f32, f32) {
        (
            f32::from_bits(self.dyn_level.swap(0, Ordering::Relaxed)),
            f32::from_bits(self.dyn_reduction.swap(0, Ordering::Relaxed)),
        )
    }

    /// Returns levels since the last call and resets peak and clip.
    pub fn take_levels(&self) -> Levels {
        let mut l = Levels::default();
        for i in 0..2 {
            l.peak[i] = f32::from_bits(self.peak[i].swap(0, Ordering::Relaxed));
            l.rms[i] = f32::from_bits(self.rms[i].load(Ordering::Relaxed));
        }
        l.clip = self.clip.swap(false, Ordering::Relaxed);
        l
    }

    pub fn set_state(&self, state: BlockState, message: Option<String>) {
        self.set_status(state, None, message);
    }

    /// Like `set_state`, with a short label such as "Not running" that the
    /// block shows in place of its meters.
    pub fn set_status(&self, state: BlockState, label: Option<&'static str>, message: Option<String>) {
        self.state.store(state as u8, Ordering::Relaxed);
        if let Ok(mut m) = self.message.lock() {
            *m = (label, message);
        }
    }

    pub fn state(&self) -> BlockState {
        BlockState::from_u8(self.state.load(Ordering::Relaxed))
    }

    pub fn message(&self) -> Option<String> {
        self.message.lock().ok().and_then(|m| m.1.clone())
    }

    pub fn label(&self) -> Option<&'static str> {
        self.message.lock().ok().and_then(|m| m.0)
    }

    pub fn reset(&self) {
        self.set_state(BlockState::Idle, None);
        self.underruns.store(0, Ordering::Relaxed);
        self.overruns.store(0, Ordering::Relaxed);
        self.dropped_frames.store(0, Ordering::Relaxed);
        self.take_levels();
    }
}

#[derive(Default)]
pub struct SessionTelemetry {
    /// Recording time, excluding quanta processed while paused.
    pub frames: AtomicU64,
    pub running: AtomicBool,
    /// Pauses all recorder feeds without stopping the live graph.
    pub paused: AtomicBool,
    pub late_wakeups: AtomicU32,
}

impl SessionTelemetry {
    pub fn seconds(&self) -> f64 {
        self.frames.load(Ordering::Relaxed) as f64 / f64::from(ar_dsp::SAMPLE_RATE)
    }
}
