use ar_graph::CompressorParams;

use crate::{AudioBuf, Dynamics, ParamCodec, Processor, db_to_lin, lin_to_db, one_pole_coef};

/// Feed-forward compressor with a stereo-linked RMS detector and hard knee.
pub struct Compressor {
    threshold_db: f32,
    ratio: f32,
    attack: f32,
    release: f32,
    makeup: f32,
    makeup_target: f32,
    env_sq: f32,
    smooth: f32,
    last: Dynamics,
}

impl Compressor {
    pub fn new(p: &CompressorParams) -> Self {
        let mut c = Self {
            threshold_db: 0.0,
            ratio: 1.0,
            attack: 1.0,
            release: 1.0,
            makeup: 1.0,
            makeup_target: 1.0,
            env_sq: 0.0,
            smooth: one_pole_coef(5.0),
            last: Dynamics::default(),
        };
        c.apply(p);
        c.makeup = c.makeup_target;
        c
    }

    fn apply(&mut self, p: &CompressorParams) {
        self.threshold_db = p.threshold_db.clamp(-60.0, 0.0);
        self.ratio = p.ratio.clamp(1.0, 20.0);
        self.attack = one_pole_coef(p.attack_ms.clamp(0.1, 200.0));
        self.release = one_pole_coef(p.release_ms.clamp(5.0, 2000.0));
        self.makeup_target = db_to_lin(p.makeup_db.clamp(0.0, 24.0));
    }
}

impl Processor for Compressor {
    fn set_params(&mut self, values: &[f32]) {
        self.apply(&CompressorParams::decode(values));
    }

    fn dynamics(&self) -> Option<Dynamics> {
        Some(self.last)
    }

    fn process(&mut self, buf: &mut AudioBuf) {
        let mut last = Dynamics::default();
        let [l, r] = &mut buf.ch;
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let sq = f32::midpoint(*a * *a, *b * *b);
            let coef = if sq > self.env_sq {
                self.attack
            } else {
                self.release
            };
            self.env_sq += (sq - self.env_sq) * coef;
            let level_db = 0.5 * lin_to_db(self.env_sq.max(1e-12));
            let over = level_db - self.threshold_db;
            let gain_db = if over > 0.0 {
                over / self.ratio - over
            } else {
                0.0
            };
            self.makeup += (self.makeup_target - self.makeup) * self.smooth;
            let g = db_to_lin(gain_db) * self.makeup;
            *a *= g;
            *b *= g;
            last.level = last.level.max(self.env_sq.sqrt());
            last.reduction_db = last.reduction_db.max(-gain_db);
        }
        self.last = last;
    }
}
