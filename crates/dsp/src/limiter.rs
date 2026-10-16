use ar_graph::LimiterParams;

use crate::{AudioBuf, Dynamics, ParamCodec, Processor, SAMPLE_RATE, db_to_lin, lin_to_db, one_pole_coef};

/// Look-ahead brickwall limiter. The input is raised by
/// `ceiling - threshold`; the gain computed from the look-ahead window keeps
/// every sample at or below the ceiling.
pub struct Limiter {
    pre_gain: f32,
    pre_target: f32,
    ceiling: f32,
    release_coef: f32,
    release_env: f32,
    // Ring buffers of length LOOKAHEAD.
    delay: [[f32; LOOKAHEAD]; 2],
    req: [f32; LOOKAHEAD],
    hold: [f32; LOOKAHEAD],
    hold_sum: f32,
    pos: usize,
    smooth: f32,
    last: Dynamics,
}

const LOOKAHEAD: usize = (SAMPLE_RATE as usize * 3) / 2000; // 1.5 ms

impl Limiter {
    pub fn new(p: &LimiterParams) -> Self {
        let mut l = Self {
            pre_gain: 1.0,
            pre_target: 1.0,
            ceiling: 1.0,
            release_coef: 0.0,
            release_env: 1.0,
            delay: [[0.0; LOOKAHEAD]; 2],
            req: [1.0; LOOKAHEAD],
            hold: [1.0; LOOKAHEAD],
            hold_sum: LOOKAHEAD as f32,
            pos: 0,
            smooth: one_pole_coef(5.0),
            last: Dynamics::default(),
        };
        l.apply(p);
        l.pre_gain = l.pre_target;
        l
    }

    fn apply(&mut self, p: &LimiterParams) {
        let ceiling_db = p.ceiling_db.clamp(-12.0, 0.0);
        let threshold_db = p.threshold_db.clamp(-30.0, 0.0);
        self.ceiling = db_to_lin(ceiling_db);
        self.pre_target = db_to_lin(ceiling_db - threshold_db);
        self.release_coef = one_pole_coef(p.release_ms.clamp(1.0, 1000.0));
    }
}

impl Processor for Limiter {
    fn set_params(&mut self, values: &[f32]) {
        self.apply(&LimiterParams::decode(values));
    }

    fn latency(&self) -> usize {
        LOOKAHEAD - 1
    }

    fn dynamics(&self) -> Option<Dynamics> {
        Some(self.last)
    }

    fn process(&mut self, buf: &mut AudioBuf) {
        let n = LOOKAHEAD;
        let mut last = Dynamics::default();
        let mut min_gain = 1.0f32;
        for i in 0..buf.ch[0].len() {
            // The input before the Threshold gain, as the graph's x axis.
            last.level = last.level.max(buf.ch[0][i].abs().max(buf.ch[1][i].abs()));
            self.pre_gain += (self.pre_target - self.pre_gain) * self.smooth;
            let l = buf.ch[0][i] * self.pre_gain;
            let r = buf.ch[1][i] * self.pre_gain;
            let peak = l.abs().max(r.abs());
            let required = if peak > self.ceiling {
                self.ceiling / peak
            } else {
                1.0
            };
            // Instant attack, smooth release.
            self.release_env += (1.0 - self.release_env) * self.release_coef;
            self.release_env = self.release_env.min(required);
            self.req[self.pos] = self.release_env;
            // Minimum over the look-ahead window, then a box average of the
            // same length so the gain is fully applied when the peak leaves
            // the delay line.
            let held = self.req.iter().copied().fold(1.0f32, f32::min);
            self.hold_sum += held - self.hold[self.pos];
            self.hold[self.pos] = held;
            let gain = (self.hold_sum / n as f32).min(1.0);
            min_gain = min_gain.min(gain);

            let next = (self.pos + 1) % n;
            let dl = self.delay[0][next];
            let dr = self.delay[1][next];
            self.delay[0][self.pos] = l;
            self.delay[1][self.pos] = r;
            self.pos = next;

            buf.ch[0][i] = (dl * gain).clamp(-self.ceiling, self.ceiling);
            buf.ch[1][i] = (dr * gain).clamp(-self.ceiling, self.ceiling);
        }
        last.reduction_db = -lin_to_db(min_gain);
        self.last = last;
    }
}
