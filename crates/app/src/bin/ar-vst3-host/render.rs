use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};

use objc2::rc::autoreleasepool;
use vst3_host::{AudioBuffers, Plugin, TransportPosition};

use super::{BLOCK, RATE, Result, service};

const FRAME_BYTES: usize = 2 * size_of::<f32>();
// Reject broken reports such as u32::MAX before draining hours of silence.
const MAX_LATENCY: u32 = 60 * 48_000;

pub(super) struct Audio {
    input: File,
    output: File,
    frames: u64,
}

impl Audio {
    pub(super) fn open(input: &str, output: &str, frames: u64) -> Result<Self> {
        let bytes = frames
            .checked_mul(FRAME_BYTES as u64)
            .filter(|&n| n != 0)
            .ok_or("Invalid VST3 render length.")?;
        let input = File::open(input)?;
        let source = input.metadata()?;
        if !source.is_file() || source.len() != bytes {
            return Err("The VST3 input does not match the requested frame count.".into());
        }
        // The parent creates a separate, empty scratch file. Never truncate
        // a populated file, including another name for the input.
        let output = File::options().write(true).open(output)?;
        let target = output.metadata()?;
        if !target.is_file() || target.len() != 0 {
            return Err("Expected an empty VST3 output file.".into());
        }
        Ok(Self { input, output, frames })
    }

    pub(super) fn render(self, effect: &mut Plugin) -> Result<()> {
        let mut input = BufReader::new(self.input);
        let mut output = BufWriter::new(self.output);
        let mut first = true;
        stream(&mut input, &mut output, self.frames, |block| {
            autoreleasepool(|_| {
                effect.process_audio(block)?;
                let flags = service(effect)?;
                // Some effects announce their latency only on the first
                // block. Servicing a restart reactivates the processor, so
                // replay this block once before committing any samples.
                if flags.io_changed() || flags.latency_changed() {
                    if !first {
                        return Err("The plug-in restarted during rendering.".into());
                    }
                    effect.set_transport_position(TransportPosition::default())?;
                    effect.process_audio(block)?;
                    let flags = service(effect)?;
                    if flags.io_changed() || flags.latency_changed() {
                        return Err("The plug-in keeps restarting.".into());
                    }
                }
                if first {
                    effect.refresh_metadata()?;
                    first = false;
                }
                Ok(effect.latency_samples())
            })
        })?;
        // Check the processor directly in case a plug-in failed to signal
        // its changed latency through restartComponent.
        let expected = effect.latency_samples();
        effect.refresh_metadata()?;
        if effect.latency_samples() != expected {
            return Err("The plug-in changed latency during rendering.".into());
        }
        output.flush()?;
        Ok(())
    }
}

/// Submit exactly the input followed by the reported latency in silence.
/// Discard that many leading output frames, even across block boundaries.
fn stream(
    input: &mut impl Read,
    output: &mut impl Write,
    frames: u64,
    mut process: impl FnMut(&mut AudioBuffers) -> Result<u32>,
) -> Result<()> {
    let mut block = AudioBuffers::new(2, 2, BLOCK, RATE);
    let mut bytes = [0; BLOCK * FRAME_BYTES];
    let mut end = frames;
    let mut pos = 0;
    while pos < end {
        let n = (end - pos).min(BLOCK as u64) as usize;
        let count = frames.saturating_sub(pos).min(n as u64) as usize;
        // vst3-host derives numSamples from the channel lengths.
        block.block_size = n;
        for channel in block.inputs.iter_mut().chain(&mut block.outputs) {
            channel.resize(n, 0.0);
        }
        block.clear();
        let source = &mut bytes[..count * FRAME_BYTES];
        input.read_exact(source)?;
        for (i, sample) in source.as_chunks::<4>().0.iter().enumerate() {
            let value = f32::from_le_bytes(*sample);
            if !value.is_finite() {
                return Err("The VST3 input contains invalid samples.".into());
            }
            block.inputs[i % 2][i / 2] = value;
        }

        let latency = process(&mut block)?;
        if latency > MAX_LATENCY {
            return Err("The plug-in reported over a minute of latency.".into());
        }
        let delay = u64::from(latency);
        if pos == 0 {
            end = frames.checked_add(delay).ok_or("Render length overflow.")?;
        } else if delay != end - frames {
            return Err("The plug-in changed latency during rendering.".into());
        }

        let result = &mut bytes[..n * FRAME_BYTES];
        for (i, sample) in result.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let value = block.outputs[i % 2][i / 2];
            if !value.is_finite() {
                return Err("The plug-in returned invalid samples.".into());
            }
            *sample = value.to_le_bytes();
        }
        let skip = delay.saturating_sub(pos).min(n as u64) as usize;
        output.write_all(&result[skip * FRAME_BYTES..])?;
        pos += n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    #[test]
    fn compensates_delays_across_blocks_and_short_clips() -> Result<()> {
        for frames in [1, BLOCK - 1, BLOCK, BLOCK * 2 + 7] {
            let mut source = Vec::new();
            let mut expected = Vec::new();
            for i in 0..frames {
                let left = i as f32 + 0.25;
                let right = -(i as f32) - 0.75;
                source.extend(left.to_le_bytes());
                source.extend(right.to_le_bytes());
                expected.extend((left * 0.5).to_le_bytes());
                expected.extend((right * 2.0).to_le_bytes());
            }
            for delay in [0, 1, BLOCK, BLOCK * 2 + 3] {
                let mut queue = VecDeque::from(vec![[0.0; 2]; delay]);
                let mut input = source.as_slice();
                let mut output = Vec::new();
                let mut processed = 0;
                stream(&mut input, &mut output, frames as u64, |block| {
                    for i in 0..block.block_size {
                        queue.push_back([block.inputs[0][i], block.inputs[1][i]]);
                        let [left, right] = queue.pop_front().expect("queued frame");
                        block.outputs[0][i] = left * 0.5;
                        block.outputs[1][i] = right * 2.0;
                    }
                    processed += block.block_size;
                    Ok(delay as u32)
                })?;
                assert_eq!(input, b"");
                assert_eq!(processed, frames + delay);
                assert_eq!(output, expected);
                assert!(queue.iter().flatten().all(|&x| x == 0.0));
            }
        }
        Ok(())
    }

    #[test]
    fn rejects_bad_samples_short_reads_and_unstable_latency() {
        let silent = [0; FRAME_BYTES];
        let mut output = Vec::new();
        let bad = f32::NAN.to_le_bytes().repeat(2);
        assert!(stream(&mut bad.as_slice(), &mut output, 1, |_| Ok(0)).is_err());
        assert!(stream(&mut silent.as_slice(), &mut output, 2, |_| Ok(0)).is_err());
        assert!(
            stream(&mut silent.as_slice(), &mut output, 1, |block| {
                block.outputs[1][0] = f32::INFINITY;
                Ok(0)
            })
            .is_err()
        );
        assert!(stream(&mut silent.as_slice(), &mut output, 1, |_| Ok(u32::MAX)).is_err());
        let mut latency = 0;
        assert!(
            stream(&mut silent.as_slice(), &mut output, 1, |_| {
                latency += 1;
                Ok(latency)
            })
            .is_err()
        );
        assert_eq!(output.as_slice(), b"");
    }

    #[test]
    fn refuses_aliases_and_wrong_lengths_without_truncating() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let input = temp.path().join("input");
        let output = temp.path().join("output");
        let input = input.to_str().expect("UTF-8 input");
        let output = output.to_str().expect("UTF-8 output");
        std::fs::write(input, [1; FRAME_BYTES])?;
        File::create(output)?;
        assert!(Audio::open(input, output, 1).is_ok());
        assert!(Audio::open(input, input, 1).is_err());
        for frames in [0, 2, u64::MAX] {
            assert!(Audio::open(input, output, frames).is_err());
        }
        assert_eq!(std::fs::read(input)?, [1; FRAME_BYTES]);
        Ok(())
    }
}
