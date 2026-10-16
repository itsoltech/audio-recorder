//! Offline analysis used by tests and acceptance checks: sine continuity,
//! click synchronization between two recordings and windowed RMS.

mod read;

pub use read::read_audio;

#[derive(Debug, Clone, Default)]
pub struct ContinuityReport {
    /// Sample indices where the sine breaks (gap, click, dropout, jump).
    pub discontinuities: Vec<usize>,
    pub samples: usize,
}

/// Checks a sine of known frequency for breaks. A pure sine satisfies
/// `s[n+1] = 2cos(w)·s[n] − s[n−1]`; the residual of that recursion stays
/// near zero for clean audio and smooth level changes and jumps at breaks.
pub fn continuity(samples: &[f32], sample_rate: u32, freq: f32) -> ContinuityReport {
    let w = std::f64::consts::TAU * f64::from(freq) / f64::from(sample_rate);
    let c2 = 2.0 * w.cos();
    let period = (f64::from(sample_rate) / f64::from(freq)).ceil() as usize;
    let window = period * 2;
    let merge = (sample_rate / 100) as usize; // 10 ms
    let mut out = Vec::new();
    let mut last_flag: Option<usize> = None;
    let mut env = Envelope::new(window);
    for n in 1..samples.len().saturating_sub(1) {
        env.push(samples[n - 1].abs());
        let r = f64::from(samples[n + 1]) - c2 * f64::from(samples[n]) + f64::from(samples[n - 1]);
        let amp = f64::from(env.max());
        let threshold = (0.05 * amp).max(1e-4);
        if r.abs() > threshold && n > window {
            if last_flag.is_none_or(|p| n - p > merge) {
                out.push(n);
            }
            last_flag = Some(n);
        }
    }
    ContinuityReport {
        discontinuities: out,
        samples: samples.len(),
    }
}

/// Sliding maximum over the last `len` values.
struct Envelope {
    buf: Vec<f32>,
    pos: usize,
}

impl Envelope {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            pos: 0,
        }
    }

    fn push(&mut self, v: f32) {
        self.buf[self.pos] = v;
        self.pos = (self.pos + 1) % self.buf.len();
    }

    fn max(&self) -> f32 {
        self.buf.iter().copied().fold(0.0, f32::max)
    }
}

/// Onset positions of short broadband clicks, at least 0.5 s apart.
pub fn detect_clicks(samples: &[f32], sample_rate: u32) -> Vec<usize> {
    if samples.len() < 2 {
        return Vec::new();
    }
    let diffs: Vec<f32> = samples.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let max = diffs.iter().copied().fold(0.0, f32::max);
    let mut sorted = diffs.clone();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[sorted.len() / 2];
    let threshold = 0.3 * max;
    if max <= 0.0 || threshold < 6.0 * median.max(1e-6) && max < 0.05 {
        return Vec::new();
    }
    let min_gap = (sample_rate / 2) as usize;
    let mut out: Vec<usize> = Vec::new();
    for (i, d) in diffs.iter().enumerate() {
        if *d > threshold && out.last().is_none_or(|p| i - p > min_gap) {
            out.push(i + 1);
        }
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    pub pairs: usize,
    /// Offset of `b` relative to `a` at the first matched click.
    pub first_offset_ms: f64,
    pub last_offset_ms: f64,
    /// Change of the offset between the first and the last matched click.
    pub drift_ms: f64,
    pub offsets_ms: Vec<f64>,
}

/// Matches clicks in two signals recorded at the same time and reports how
/// the offset between them changes.
pub fn sync(a: &[f32], b: &[f32], sample_rate: u32) -> SyncReport {
    let ca = detect_clicks(a, sample_rate);
    let cb = detect_clicks(b, sample_rate);
    let max_dist = i64::from(sample_rate / 2);
    let ms = |frames: i64| frames as f64 * 1000.0 / f64::from(sample_rate);
    let offsets: Vec<f64> = ca
        .iter()
        .filter_map(|&pa| {
            cb.iter()
                .map(|&pb| pb as i64 - pa as i64)
                .filter(|d| d.abs() <= max_dist)
                .min_by_key(|d| d.abs())
                .map(ms)
        })
        .collect();
    let first = offsets.first().copied().unwrap_or(0.0);
    let last = offsets.last().copied().unwrap_or(0.0);
    SyncReport {
        pairs: offsets.len(),
        first_offset_ms: first,
        last_offset_ms: last,
        drift_ms: last - first,
        offsets_ms: offsets,
    }
}

/// RMS in dBFS of consecutive non-overlapping windows.
pub fn window_rms_db(samples: &[f32], sample_rate: u32, window_ms: f32) -> Vec<f32> {
    let n = ((sample_rate as f32 * window_ms / 1000.0) as usize).max(1);
    samples
        .chunks_exact(n)
        .map(|w| {
            let rms = (w.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / n as f64).sqrt();
            (20.0 * rms.max(1e-6).log10()) as f32
        })
        .collect()
}

/// Mean RMS (dBFS) of the windows of `processed` where `reference` is quieter
/// than `gate_db`, e.g. the noise-only parts of a speech recording.
pub fn gated_rms_db(reference: &[f32], processed: &[f32], sample_rate: u32, gate_db: f32) -> f32 {
    let r = window_rms_db(reference, sample_rate, 20.0);
    let n = (sample_rate as usize) / 50;
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for (i, db) in r.iter().enumerate() {
        if *db < gate_db
            && let Some(w) = processed.get(i * n..(i + 1) * n)
        {
            sum += w.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>();
            count += n;
        }
    }
    if count == 0 {
        return f32::NAN;
    }
    (10.0 * (sum / count as f64).max(1e-12).log10()) as f32
}
