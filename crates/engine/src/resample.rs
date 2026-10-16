use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

/// Interleaved stereo resampler for device streams. Accepts any number of
/// frames per call and produces whatever output is ready. Allocates only at
/// construction.
pub struct StreamResampler {
    inner: Option<Async<f32>>,
    chunk: usize,
    pending: Vec<f32>,
    pending_frames: usize,
    out: Vec<f32>,
}

const CHUNK: usize = 128;

impl StreamResampler {
    /// `ratio` is output rate / input rate. A ratio of 1.0 passes audio
    /// through unchanged. `max_relative` bounds later ratio adjustments.
    pub fn new(ratio: f64, max_relative: f64) -> Self {
        let inner = if (ratio - 1.0).abs() < 1e-9 && max_relative <= 1.0 {
            None
        } else {
            let params = SincInterpolationParameters::new(64, WindowFunction::BlackmanHarris2)
                .oversampling_factor(128)
                .interpolation(SincInterpolationType::Linear);
            Some(
                Async::<f32>::new_sinc(ratio, max_relative.max(1.0001), &params, CHUNK, 2, FixedAsync::Input)
                    .expect("valid resampler parameters"),
            )
        };
        let out_max = inner.as_ref().map_or(CHUNK, Resampler::output_frames_max);
        Self {
            inner,
            chunk: CHUNK,
            pending: vec![0.0; CHUNK * 2],
            pending_frames: 0,
            out: vec![0.0; out_max * 2],
        }
    }

    pub fn is_adjustable(&self) -> bool {
        self.inner.is_some()
    }

    /// Relative ratio change for drift compensation (1.0 = nominal).
    pub fn set_relative(&mut self, rel: f64) {
        if let Some(r) = self.inner.as_mut()
            && let Some(a) = r.as_adjustable()
        {
            let _ = a.set_resample_ratio_relative(rel, true);
        }
    }

    pub fn ratio(&self) -> f64 {
        self.inner.as_ref().map_or(1.0, Resampler::resample_ratio)
    }

    /// Feeds interleaved stereo frames; `emit` receives interleaved output.
    pub fn process(&mut self, input: &[f32], mut emit: impl FnMut(&[f32])) {
        let Some(r) = self.inner.as_mut() else {
            emit(input);
            return;
        };
        let mut src = input;
        while !src.is_empty() {
            let need = (self.chunk - self.pending_frames) * 2;
            let take = need.min(src.len());
            let start = self.pending_frames * 2;
            self.pending[start..start + take].copy_from_slice(&src[..take]);
            self.pending_frames += take / 2;
            src = &src[take..];
            if self.pending_frames == self.chunk {
                self.pending_frames = 0;
                let in_frames = self.chunk;
                let out_frames = self.out.len() / 2;
                let input = InterleavedSlice::new(&self.pending[..], 2, in_frames).expect("buffer size");
                let mut output = InterleavedSlice::new_mut(&mut self.out[..], 2, out_frames).expect("buffer size");
                if let Ok((_, produced)) = r.process_into_buffer(&input, &mut output, None) {
                    emit(&self.out[..produced * 2]);
                }
            }
        }
    }
}
