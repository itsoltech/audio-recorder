use ar_graph::{Eq5Params, EqBandKind};
use biquad::{Biquad, Coefficients, DirectForm2Transposed, ToHertz, Type};

use crate::{AudioBuf, ParamCodec, Processor, SAMPLE_RATE};

/// Five-band EQ. Parameter changes move towards the target in small steps
/// once per quantum so coefficient jumps stay inaudible.
pub struct Eq5 {
    current: Eq5Params,
    target: Eq5Params,
    filters: [[DirectForm2Transposed<f32>; 2]; 5],
    active: [bool; 5],
}

impl Eq5 {
    pub fn new(p: &Eq5Params) -> Self {
        let mut eq = Self {
            current: *p,
            target: *p,
            filters: std::array::from_fn(|_| {
                std::array::from_fn(|_| DirectForm2Transposed::<f32>::new(identity()))
            }),
            active: [false; 5],
        };
        for i in 0..5 {
            eq.update_band(i);
        }
        eq
    }

    fn update_band(&mut self, i: usize) {
        let b = self.current.bands[i];
        self.active[i] = b.gain_db.abs() > 0.01;
        if !self.active[i] {
            return;
        }
        let freq = b.freq_hz.clamp(20.0, 20_000.0);
        let q = b.q.clamp(0.1, 10.0);
        let gain = b.gain_db.clamp(-24.0, 24.0);
        let ty = match b.kind {
            EqBandKind::LowShelf => Type::LowShelf(gain),
            EqBandKind::Peak => Type::PeakingEQ(gain),
            EqBandKind::HighShelf => Type::HighShelf(gain),
        };
        let coefs = Coefficients::<f32>::from_params(ty, (SAMPLE_RATE as f32).hz(), freq.hz(), q)
            .unwrap_or_else(|_| identity());
        for f in &mut self.filters[i] {
            f.update_coefficients(coefs);
        }
    }
}

fn identity() -> Coefficients<f32> {
    Coefficients {
        a1: 0.0,
        a2: 0.0,
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
    }
}

fn approach(cur: &mut f32, target: f32, step: f32) -> bool {
    if (*cur - target).abs() <= step {
        let changed = *cur != target;
        *cur = target;
        changed
    } else {
        *cur += step * (target - *cur).signum();
        true
    }
}

impl Processor for Eq5 {
    fn set_params(&mut self, values: &[f32]) {
        self.target = Eq5Params::decode(values);
        for i in 0..5 {
            self.current.bands[i].kind = self.target.bands[i].kind;
        }
    }

    fn process(&mut self, buf: &mut AudioBuf) {
        for i in 0..5 {
            let (c, t) = (&mut self.current.bands[i], self.target.bands[i]);
            // Per 5 ms quantum: 1 dB gain, 3% frequency, 0.1 Q.
            let mut changed = approach(&mut c.gain_db, t.gain_db, 1.0);
            let step = c.freq_hz * 0.03;
            changed |= approach(&mut c.freq_hz, t.freq_hz, step);
            changed |= approach(&mut c.q, t.q, 0.1);
            if changed {
                self.update_band(i);
            }
        }
        for i in 0..5 {
            if !self.active[i] {
                continue;
            }
            for (ch, f) in buf.ch.iter_mut().zip(self.filters[i].iter_mut()) {
                for s in ch.iter_mut() {
                    *s = f.run(*s);
                }
            }
        }
    }
}
