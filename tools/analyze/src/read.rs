use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Reads an audio file as planar f32 channels. WAV is read directly; other
/// formats are converted with `ffmpeg` (a development-time dependency).
pub fn read_audio(path: &Path) -> Result<(Vec<Vec<f32>>, u32)> {
    let is_wav = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
    if is_wav {
        return read_wav(path);
    }
    let tmp = std::env::temp_dir().join(format!("ar-analyze-{}.wav", std::process::id()));
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(path)
        .args(["-c:a", "pcm_f32le"])
        .arg(&tmp)
        .status()
        .context("running ffmpeg")?;
    if !status.success() {
        bail!("ffmpeg could not decode {}", path.display());
    }
    let out = read_wav(&tmp);
    let _ = std::fs::remove_file(&tmp);
    out
}

fn read_wav(path: &Path) -> Result<(Vec<Vec<f32>>, u32)> {
    let mut reader = hound::WavReader::open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()?
        }
    };
    let mut planar = vec![Vec::with_capacity(interleaved.len() / channels); channels];
    for frame in interleaved.chunks_exact(channels) {
        for (c, s) in frame.iter().enumerate() {
            planar[c].push(*s);
        }
    }
    Ok((planar, spec.sample_rate))
}
