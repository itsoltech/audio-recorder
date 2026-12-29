//! Offline effects use a single, private copy of the edited stereo stream.
//! Each pass replaces just its selection. The final float WAV can be sought
//! without rebuilding processor state or quantizing the result.

use std::collections::VecDeque;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use ar_dsp::{AudioBuf, Compressor, Denoise, Eq5, Limiter, Processor, QUANTUM, SAMPLE_RATE, Volume};
use ar_graph::{BlockKind, DenoiseParams};
use ar_library::edits::{EffectKind, Timeline, VstPlugin};
use tempfile::NamedTempFile;

const FRAME_BYTES: u64 = 8;
// Hound writes a 68-byte WAVEFORMATEXTENSIBLE header for float PCM.
// The RIFF size includes everything except the first eight bytes.
const MAX_FRAMES: u64 = (u32::MAX as u64 - 60) / FRAME_BYTES;
const MAX_PEAKS: u64 = 131_072;
const WAV: hound::WavSpec = hound::WavSpec {
    channels: 2,
    sample_rate: SAMPLE_RATE,
    bits_per_sample: 32,
    sample_format: hound::SampleFormat::Float,
};

type RenderResult<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Debug)]
pub struct Rendered {
    pub file: NamedTempFile,
    pub peaks: Vec<(f32, f32)>,
}

pub fn render(path: &Path, timeline: &Timeline, cancel: &AtomicBool) -> Result<Rendered, String> {
    render_chain(path, timeline, cancel, crate::vst::render).map_err(|e| e.to_string())
}

fn check_cancel(cancel: &AtomicBool) -> RenderResult<()> {
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled.".into());
    }
    Ok(())
}

fn render_chain(
    path: &Path,
    timeline: &Timeline,
    cancel: &AtomicBool,
    mut vst: impl FnMut(&VstPlugin, &Path, &Path, u64, &AtomicBool) -> Result<(), String>,
) -> RenderResult<Rendered> {
    check_cancel(cancel)?;
    let frames = timeline.frames();
    if frames > MAX_FRAMES {
        return Err("This edit is too long for a 32-bit float WAV. Trim the recording first.".into());
    }
    let mut pcm = decode(path, timeline, cancel)?;
    for effect in timeline.effects.iter().filter(|effect| effect.enabled) {
        check_cancel(cancel)?;
        let range = effect.range.clone().unwrap_or(0..frames);
        match &effect.kind {
            EffectKind::Gain(gain) => process(&mut pcm, range, cancel, 0, |buf| buf.scale(*gain))?,
            EffectKind::Block(kind) => apply_block(&mut pcm, range, cancel, kind)?,
            EffectKind::Vst3(plugin) => {
                apply_vst(&mut pcm, frames, range, cancel, |input, output, len| {
                    vst(plugin, input, output, len, cancel)
                })?;
            }
        }
    }
    write_wav(&mut pcm, frames, cancel)
}

fn decode(path: &Path, timeline: &Timeline, cancel: &AtomicBool) -> RenderResult<NamedTempFile> {
    // open_edited validates the timeline, including all effect parameters
    // and ranges, and applies the cuts and gain envelopes only.
    let mut decoder = crate::player::open_edited(path, timeline)?;
    let mut pcm = NamedTempFile::new()?;
    let mut writer = BufWriter::new(&mut pcm);
    let mut packet = Vec::new();
    let mut remaining = timeline.frames();
    while remaining > 0 {
        check_cancel(cancel)?;
        packet.clear();
        if !decoder.next(&mut packet) || decoder.failed() {
            return Err("Could not decode the recording. The file may be damaged or incomplete.".into());
        }
        let count = packet.len() as u64 / 2;
        if !packet.len().is_multiple_of(2) || count > remaining {
            return Err("Invalid stereo audio packet.".into());
        }
        write_samples(&mut writer, packet.iter().copied())?;
        remaining -= count;
    }
    writer.flush()?;
    drop(writer);
    Ok(pcm)
}

fn write_samples(writer: &mut impl Write, samples: impl Iterator<Item = f32>) -> RenderResult<()> {
    for sample in samples {
        if !sample.is_finite() {
            return Err("Audio contains a non-finite sample.".into());
        }
        writer.write_all(&sample.to_le_bytes())?;
    }
    Ok(())
}

fn samples(bytes: &[u8]) -> impl Iterator<Item = f32> {
    bytes.as_chunks::<4>().0.iter().copied().map(f32::from_le_bytes)
}

fn apply_block(pcm: &mut NamedTempFile, range: Range<u64>, cancel: &AtomicBool, kind: &BlockKind) -> RenderResult<()> {
    let mut processor: Box<dyn Processor> = match kind {
        BlockKind::Volume(p) => Box::new(Volume::new(p)),
        BlockKind::Compressor(p) => Box::new(Compressor::new(p)),
        BlockKind::Eq5(p) => Box::new(Eq5::new(p)),
        BlockKind::Limiter(p) => Box::new(Limiter::new(p)),
        BlockKind::SpeechDenoise(p) => return denoise(pcm, range, cancel, p.strength),
        _ => return Err("Unsupported recording effect.".into()),
    };
    process(pcm, range, cancel, processor.latency(), |buf| processor.process(buf))
}

fn denoise(pcm: &mut NamedTempFile, range: Range<u64>, cancel: &AtomicBool, wet: f32) -> RenderResult<()> {
    if wet == 0.0 {
        return Ok(());
    }
    // In addition to Denoise's frame buffer, nnnoiseless synthesizes
    // the previous 480 samples of its overlapping analysis window.
    // Mix dry audio here so both paths have the full delay.
    let mut processor = Denoise::new(&DenoiseParams { strength: 1.0 });
    let delay = processor.latency() + 480;
    debug_assert!(delay.is_multiple_of(QUANTUM));
    let mut dry = VecDeque::new();
    process(pcm, range, cancel, delay, |buf| {
        if wet < 1.0 {
            dry.push_back(buf.clone());
        }
        processor.process(buf);
        if dry.len() > delay / QUANTUM {
            let mut input = dry.pop_front().expect("delayed dry audio");
            input.scale(1.0 - wet);
            buf.scale(wet);
            buf.add_from(&input);
        }
    })
}

fn process(
    pcm: &mut NamedTempFile,
    range: Range<u64>,
    cancel: &AtomicBool,
    delay: usize,
    mut run: impl FnMut(&mut AudioBuf),
) -> RenderResult<()> {
    // Independent cursors. Writes can only trail the samples already read,
    // even for a delay smaller than a quantum (the limiter's look-ahead).
    let start = SeekFrom::Start(range.start * FRAME_BYTES);
    let mut input = pcm.reopen()?;
    input.seek(start)?;
    pcm.seek(start)?;
    let mut reader = BufReader::new(input);
    let mut writer = BufWriter::new(pcm);
    let frames = (range.end - range.start) as usize;
    let mut bytes = [0; QUANTUM * FRAME_BYTES as usize];
    for pos in (0..frames + delay).step_by(QUANTUM) {
        check_cancel(cancel)?;
        let mut buf = AudioBuf::default();
        // Pad the last partial block and flush delayed samples with silence.
        // Never feed samples from beyond the selection into the look-ahead.
        let count = frames.saturating_sub(pos).min(QUANTUM);
        let chunk = &mut bytes[..count * FRAME_BYTES as usize];
        reader.read_exact(chunk)?;
        for (i, sample) in samples(chunk).enumerate() {
            buf.ch[i % 2][i / 2] = sample;
        }
        run(&mut buf);
        let first = delay.saturating_sub(pos).min(QUANTUM);
        let end = (frames + delay - pos).min(QUANTUM);
        write_samples(&mut writer, (first..end).flat_map(|i| [buf.ch[0][i], buf.ch[1][i]]))?;
    }
    writer.flush()?;
    Ok(())
}

fn apply_vst(
    pcm: &mut NamedTempFile,
    frames: u64,
    range: Range<u64>,
    cancel: &AtomicBool,
    run: impl FnOnce(&Path, &Path, u64) -> Result<(), String>,
) -> RenderResult<()> {
    let len = range.end - range.start;
    let start = SeekFrom::Start(range.start * FRAME_BYTES);
    // Only ranged plug-ins need a third file. Expose exactly the selected
    // input to the host and release that copy as soon as the host exits.
    let mut output = NamedTempFile::new()?;
    if len == frames {
        run(pcm.path(), output.path(), len)?;
    } else {
        let mut input = NamedTempFile::new()?;
        pcm.seek(start)?;
        copy_pcm(pcm, &mut input, len, cancel)?;
        run(input.path(), output.path(), len)?;
    }
    check_cancel(cancel)?;
    if output.as_file().metadata()?.len() != len * FRAME_BYTES {
        return Err("The VST3 effect returned an incorrect audio length.".into());
    }
    if len == frames {
        copy_pcm(&mut output, io::sink(), len, cancel)?;
        *pcm = output;
    } else {
        pcm.seek(start)?;
        copy_pcm(&mut output, pcm, len, cancel)?;
    }
    Ok(())
}

// Check even whole-file plug-in results before a subsequent effect can
// consume them or hide invalid samples.
fn copy_pcm(input: &mut impl Read, mut output: impl Write, frames: u64, cancel: &AtomicBool) -> RenderResult<()> {
    let mut remaining = frames * FRAME_BYTES;
    let mut buffer = vec![0; 64 * 1024];
    while remaining > 0 {
        check_cancel(cancel)?;
        let count = remaining.min(buffer.len() as u64) as usize;
        let bytes = &mut buffer[..count];
        input.read_exact(bytes)?;
        if samples(bytes).any(|s| !s.is_finite()) {
            return Err("Audio contains a non-finite sample.".into());
        }
        output.write_all(bytes)?;
        remaining -= count as u64;
    }
    Ok(())
}

fn write_wav(pcm: &mut NamedTempFile, frames: u64, cancel: &AtomicBool) -> RenderResult<Rendered> {
    pcm.rewind()?;
    let mut input = BufReader::new(pcm);
    let mut file = tempfile::Builder::new().suffix(".wav").tempfile()?;
    let mut writer = hound::WavWriter::new(BufWriter::new(&mut file), WAV)?;
    // The known length lets us choose the same power-of-two bucket width
    // as edit_audio::analyze up front and keep this last pass cancellable.
    let width = frames.div_ceil(MAX_PEAKS).next_power_of_two();
    let mut peaks = Vec::with_capacity(frames.div_ceil(width) as usize);
    let mut bucket = vec![0; (width * FRAME_BYTES) as usize];
    for start in (0..frames).step_by(width as usize) {
        check_cancel(cancel)?;
        let bytes = &mut bucket[..((frames - start).min(width) * FRAME_BYTES) as usize];
        input.read_exact(bytes)?;
        let mut low = f32::MAX;
        let mut high = f32::MIN;
        for sample in samples(bytes) {
            low = low.min(sample);
            high = high.max(sample);
            writer.write_sample(sample)?;
        }
        peaks.push((low, high));
    }
    writer.finalize()?;
    file.rewind()?;
    check_cancel(cancel)?;
    Ok(Rendered { file, peaks })
}

#[cfg(test)]
mod tests;
