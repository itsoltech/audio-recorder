use crate::{AudioBuf, Processor, QUANTUM, SAMPLE_RATE};

const FADE: usize = SAMPLE_RATE as usize / 100; // 10 ms
const MAX_DELAY: usize = 1024;

/// Wraps a processor with an On/Off switch. Switching crossfades over 10 ms
/// and the dry path is delayed by the processor latency, so toggling never
/// produces a jump in time or level.
pub struct Bypass {
    inner: Box<dyn Processor>,
    enabled: bool,
    mix: f32,
    dry: AudioBuf,
    delay: Box<[[f32; MAX_DELAY]; 2]>,
    delay_pos: usize,
    latency: usize,
}

impl Bypass {
    pub fn new(inner: Box<dyn Processor>, enabled: bool) -> Self {
        let latency = inner.latency().min(MAX_DELAY - 1);
        Self {
            inner,
            enabled,
            mix: if enabled { 1.0 } else { 0.0 },
            dry: AudioBuf::default(),
            delay: Box::new([[0.0; MAX_DELAY]; 2]),
            delay_pos: 0,
            latency,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn set_params(&mut self, values: &[f32]) {
        self.inner.set_params(values);
    }

    /// The processor's dynamics while it is switched on.
    pub fn dynamics(&self) -> Option<crate::Dynamics> {
        self.inner.dynamics().filter(|_| self.enabled)
    }

    #[expect(clippy::float_cmp, reason = "a finished fade leaves the mix at exactly 0 or 1")]
    pub fn process(&mut self, buf: &mut AudioBuf) {
        // Delayed dry copy.
        for i in 0..QUANTUM {
            let read = (self.delay_pos + MAX_DELAY - self.latency) % MAX_DELAY;
            for c in 0..2 {
                self.delay[c][self.delay_pos] = buf.ch[c][i];
                self.dry.ch[c][i] = self.delay[c][read];
            }
            self.delay_pos = (self.delay_pos + 1) % MAX_DELAY;
        }
        let target = if self.enabled { 1.0 } else { 0.0 };
        // The inner processor always runs so its state stays warm.
        self.inner.process(buf);
        if self.mix == target {
            if target == 0.0 {
                buf.copy_from(&self.dry);
            }
            return;
        }
        let step = 1.0 / FADE as f32;
        for i in 0..QUANTUM {
            self.mix = if target > self.mix {
                (self.mix + step).min(1.0)
            } else {
                (self.mix - step).max(0.0)
            };
            for c in 0..2 {
                buf.ch[c][i] = self.mix * buf.ch[c][i] + (1.0 - self.mix) * self.dry.ch[c][i];
            }
        }
    }
}
