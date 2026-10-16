use std::sync::atomic::{AtomicU32, Ordering};

use ar_graph::{
    CompressorParams, DenoiseParams, Eq5Params, EqBandKind, LimiterParams, VolumeParams,
};

pub const MAX_PARAMS: usize = 24;

/// Lock-free parameter storage shared between the UI and the audio thread.
/// The writer stores all values and then bumps `version`; the reader copies
/// values whenever the version changes.
pub struct ParamBank {
    values: [AtomicU32; MAX_PARAMS],
    version: AtomicU32,
    enabled: AtomicU32,
}

impl Default for ParamBank {
    fn default() -> Self {
        Self {
            values: std::array::from_fn(|_| AtomicU32::new(0)),
            version: AtomicU32::new(0),
            enabled: AtomicU32::new(1),
        }
    }
}

impl ParamBank {
    pub fn store(&self, values: &[f32]) {
        for (slot, v) in self.values.iter().zip(values) {
            slot.store(v.to_bits(), Ordering::Relaxed);
        }
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn version(&self) -> u32 {
        self.version.load(Ordering::Acquire)
    }

    pub fn load(&self, out: &mut [f32; MAX_PARAMS]) {
        for (o, slot) in out.iter_mut().zip(self.values.iter()) {
            *o = f32::from_bits(slot.load(Ordering::Relaxed));
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(u32::from(enabled), Ordering::Relaxed);
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed) != 0
    }
}

/// Converts block parameters to and from the flat array in `ParamBank`.
pub trait ParamCodec: Sized {
    fn encode(&self) -> Vec<f32>;
    fn decode(v: &[f32]) -> Self;
}

impl ParamCodec for VolumeParams {
    fn encode(&self) -> Vec<f32> {
        vec![self.gain_db, f32::from(u8::from(self.muted))]
    }
    fn decode(v: &[f32]) -> Self {
        Self {
            gain_db: v[0],
            muted: v[1] > 0.5,
        }
    }
}

impl ParamCodec for LimiterParams {
    fn encode(&self) -> Vec<f32> {
        vec![self.threshold_db, self.release_ms, self.ceiling_db]
    }
    fn decode(v: &[f32]) -> Self {
        Self {
            threshold_db: v[0],
            release_ms: v[1],
            ceiling_db: v[2],
        }
    }
}

impl ParamCodec for CompressorParams {
    fn encode(&self) -> Vec<f32> {
        vec![
            self.threshold_db,
            self.ratio,
            self.attack_ms,
            self.release_ms,
            self.makeup_db,
        ]
    }
    fn decode(v: &[f32]) -> Self {
        Self {
            threshold_db: v[0],
            ratio: v[1],
            attack_ms: v[2],
            release_ms: v[3],
            makeup_db: v[4],
        }
    }
}

impl ParamCodec for Eq5Params {
    fn encode(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(20);
        for b in &self.bands {
            let kind = match b.kind {
                EqBandKind::LowShelf => 0.0,
                EqBandKind::Peak => 1.0,
                EqBandKind::HighShelf => 2.0,
            };
            out.extend([kind, b.freq_hz, b.gain_db, b.q]);
        }
        out
    }
    fn decode(v: &[f32]) -> Self {
        let mut p = Eq5Params::default();
        for (i, b) in p.bands.iter_mut().enumerate() {
            let o = i * 4;
            b.kind = match v[o] as i32 {
                0 => EqBandKind::LowShelf,
                2 => EqBandKind::HighShelf,
                _ => EqBandKind::Peak,
            };
            b.freq_hz = v[o + 1];
            b.gain_db = v[o + 2];
            b.q = v[o + 3];
        }
        p
    }
}

impl ParamCodec for DenoiseParams {
    fn encode(&self) -> Vec<f32> {
        vec![self.strength]
    }
    fn decode(v: &[f32]) -> Self {
        Self { strength: v[0] }
    }
}
