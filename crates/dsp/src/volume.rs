use ar_graph::VolumeParams;

use crate::{AudioBuf, ParamCodec, Processor, db_to_lin, one_pole_coef};

pub struct Volume {
    gain: f32,
    target: f32,
    coef: f32,
}

impl Volume {
    pub fn new(p: &VolumeParams) -> Self {
        let target = Self::target(p);
        Self {
            gain: target,
            target,
            coef: one_pole_coef(5.0),
        }
    }

    fn target(p: &VolumeParams) -> f32 {
        if p.muted {
            0.0
        } else {
            db_to_lin(p.gain_db.clamp(VolumeParams::MIN_DB, VolumeParams::MAX_DB))
        }
    }
}

impl Processor for Volume {
    fn set_params(&mut self, values: &[f32]) {
        self.target = Self::target(&VolumeParams::decode(values));
    }

    fn process(&mut self, buf: &mut AudioBuf) {
        if (self.gain - self.target).abs() < 1e-6 {
            self.gain = self.target;
            buf.scale(self.gain);
            return;
        }
        let [l, r] = &mut buf.ch;
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            self.gain += (self.target - self.gain) * self.coef;
            *a *= self.gain;
            *b *= self.gain;
        }
    }
}
