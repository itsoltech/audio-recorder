use ar_graph::DenoiseParams;
use nnnoiseless::DenoiseState;

use crate::{AudioBuf, ParamCodec, Processor, QUANTUM, one_pole_coef};

const FRAME: usize = nnnoiseless::FRAME_SIZE; // 480 samples at 48 kHz
const SCALE: f32 = 32768.0;

/// `RNNoise` speech denoiser, one model state per channel. Collects two
/// quanta into one `RNNoise` frame, so it adds one frame of latency.
pub struct Denoise {
    states: [Box<DenoiseState<'static>>; 2],
    input: [[f32; FRAME]; 2],
    output: [[f32; FRAME]; 2],
    dry: [[f32; FRAME]; 2],
    fill: usize,
    strength: f32,
    target: f32,
    coef: f32,
}

impl Denoise {
    pub fn new(p: &DenoiseParams) -> Self {
        let s = p.strength.clamp(0.0, 1.0);
        Self {
            states: [DenoiseState::new(), DenoiseState::new()],
            input: [[0.0; FRAME]; 2],
            output: [[0.0; FRAME]; 2],
            dry: [[0.0; FRAME]; 2],
            fill: 0,
            strength: s,
            target: s,
            coef: one_pole_coef(10.0),
        }
    }
}

impl Processor for Denoise {
    fn set_params(&mut self, values: &[f32]) {
        self.target = DenoiseParams::decode(values).strength.clamp(0.0, 1.0);
    }

    fn latency(&self) -> usize {
        FRAME
    }

    fn process(&mut self, buf: &mut AudioBuf) {
        // Output the previous frame's matching half while collecting input.
        let off = self.fill;
        for c in 0..2 {
            for i in 0..QUANTUM {
                let x = buf.ch[c][i];
                self.input[c][off + i] = x * SCALE;
                let s = if c == 0 {
                    self.strength += (self.target - self.strength) * self.coef;
                    self.strength
                } else {
                    self.strength
                };
                let wet = self.output[c][off + i] / SCALE;
                let dry = self.dry[c][off + i];
                buf.ch[c][i] = s * wet + (1.0 - s) * dry;
            }
        }
        // Keep the dry signal aligned with the processed one.
        for c in 0..2 {
            for i in 0..QUANTUM {
                self.dry[c][off + i] = self.input[c][off + i] / SCALE;
            }
        }
        self.fill += QUANTUM;
        if self.fill == FRAME {
            self.fill = 0;
            for c in 0..2 {
                let (state, out, inp) = (&mut self.states[c], &mut self.output[c], &self.input[c]);
                state.process_frame(out, inp);
            }
        }
    }
}
