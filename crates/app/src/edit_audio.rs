//! Offline work for the recording editor. All three operations read the
//! same 48 kHz stereo stream as playback, one decoder packet at a time.

use std::ops::Range;
use std::path::Path;

use ar_graph::{RecordChannels, RecordFormat};
use ar_library::edits::Timeline;
use ar_recorder::ExportWriter;
use tempfile::NamedTempFile;

use crate::player::{open_decoder, open_edited};

#[derive(Debug)]
pub struct Analysis {
    pub frames: u64,
    /// Minimum and maximum across both channels in equal-width buckets.
    /// The final bucket may be shorter.
    pub peaks: Vec<(f32, f32)>,
}

/// The original has no known length until a clean EOF. For edits, seek in
/// output frames and require every frame in the half-open selection.
fn stream(
    path: &Path,
    selection: Option<(&Timeline, Range<u64>)>,
    mut consume: impl FnMut(&[f32]) -> Result<(), String>,
) -> Result<u64, String> {
    let (mut decoder, expected) = if let Some((timeline, range)) = selection {
        if range.is_empty() || range.end > timeline.frames() {
            return Err("Select a nonempty range within the recording.".into());
        }
        let mut decoder = open_edited(path, timeline)?;
        if range.start != 0 && !decoder.seek(range.start) {
            return Err("Could not seek to the selection.".into());
        }
        (decoder, Some(range.end - range.start))
    } else {
        (open_decoder(path)?, None)
    };

    let limit = expected.unwrap_or(u64::MAX);
    let mut frames = 0;
    let mut pcm = Vec::new();
    while frames < limit {
        pcm.clear();
        if !decoder.next(&mut pcm) || decoder.failed() {
            break;
        }
        // A seek can produce empty preroll packets. The final packet can
        // extend beyond the selection and must be sliced before processing.
        if pcm.is_empty() {
            continue;
        }
        let count = (pcm.len() as u64 / 2).min(limit - frames);
        let samples = &pcm[..count as usize * 2];
        if !pcm.len().is_multiple_of(2) || samples.iter().any(|x| !x.is_finite()) {
            return Err("The recording contains invalid audio samples.".into());
        }
        consume(samples)?;
        frames += count;
    }
    if decoder.failed() || expected.is_some_and(|n| n != frames) {
        return Err("Could not decode the recording. The file may be damaged or incomplete.".into());
    }
    if frames == 0 {
        return Err("The recording contains no audio.".into());
    }
    Ok(frames)
}

const MAX_PEAKS: usize = 131_072; // At most 1 MiB per waveform.

pub fn analyze(path: &Path, timeline: Option<&Timeline>) -> Result<Analysis, String> {
    let mut peaks: Vec<(f32, f32)> = Vec::new();
    let mut width = 2; // Interleaved samples per bucket, starting at one frame.
    let mut remaining = 0;
    let selection = timeline.map(|t| (t, 0..t.frames()));
    let frames = stream(path, selection, |mut pcm| {
        while !pcm.is_empty() {
            if remaining == 0 {
                // Compact only complete pairs. This keeps the time scale
                // uniform without a duration estimate or a second pass.
                if peaks.len() == MAX_PEAKS {
                    for i in 0..MAX_PEAKS / 2 {
                        let (a, b) = (peaks[2 * i], peaks[2 * i + 1]);
                        peaks[i] = (a.0.min(b.0), a.1.max(b.1));
                    }
                    peaks.truncate(MAX_PEAKS / 2);
                    width *= 2;
                }
                peaks.push((f32::MAX, f32::MIN));
                remaining = width;
            }
            let (chunk, rest) = pcm.split_at(remaining.min(pcm.len()));
            let (low, high) = peaks.last_mut().expect("current bucket");
            for &sample in chunk {
                *low = low.min(sample);
                *high = high.max(sample);
            }
            remaining -= chunk.len();
            pcm = rest;
        }
        Ok(())
    })?;
    Ok(Analysis { frames, peaks })
}

/// Absolute sample peak for normalization. Opposite-polarity channels
/// must not cancel, and gain above full scale must remain measurable.
pub fn peak(path: &Path, timeline: &Timeline, range: Range<u64>) -> Result<f32, String> {
    let mut maximum = 0.0_f32;
    stream(path, Some((timeline, range)), |pcm| {
        for &sample in pcm {
            maximum = maximum.max(sample.abs());
        }
        Ok(())
    })?;
    Ok(maximum)
}

pub fn export(
    path: &Path,
    timeline: &Timeline,
    range: Range<u64>,
    destination: &Path,
    format: RecordFormat,
    channels: RecordChannels,
) -> Result<(), String> {
    let parent = destination.parent().ok_or("Choose a destination file.")?;
    // Fail fast even for a dangling symlink. The atomic operation below
    // also protects a file created while encoding is underway.
    if destination.symlink_metadata().is_ok() {
        return Err("A file already exists at the destination. Choose a new name.".into());
    }
    let (file, pending) = NamedTempFile::new_in(parent)
        .map_err(|e| e.to_string())?
        .into_parts();
    let frames = range.end.saturating_sub(range.start);
    let mut writer = ExportWriter::new(file, format, channels, frames).map_err(|e| e.to_string())?;
    stream(path, Some((timeline, range)), |pcm| writer.write(pcm).map_err(|e| e.to_string()))?;
    writer.finish().map_err(|e| e.to_string())?;
    pending
        .persist_noclobber(destination)
        .map_err(|e| e.error.to_string())
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::path::PathBuf;
    use std::sync::Arc;

    use ar_graph::RecordChannels::{Mono, Stereo};
    use ar_library::edits::Edit;

    use super::*;

    const WAV: RecordFormat = RecordFormat::Wav { bits: 24 };
    const FLAC: RecordFormat = RecordFormat::Flac { bits: 16 };
    const OPUS: RecordFormat = RecordFormat::Opus { bitrate_kbps: 96 };

    fn source(dir: &Path, samples: &[[f32; 2]]) -> PathBuf {
        let path = dir.join("original.wav");
        let file = File::create_new(&path).unwrap();
        let mut writer = ExportWriter::new(file, WAV, Stereo, samples.len() as u64).unwrap();
        writer.write(samples.as_flattened()).unwrap();
        writer.finish().unwrap();
        path
    }

    #[test]
    fn waveform_compaction_keeps_even_buckets_and_the_short_tail() {
        let dir = tempfile::tempdir().unwrap();
        let mut samples = vec![[0.0; 2]; MAX_PEAKS * 2 + 3];
        samples[3][0] = -0.5;
        samples[4][1] = 0.25;
        samples.last_mut().unwrap()[0] = 0.125;
        let path = source(dir.path(), &samples);
        let analysis = analyze(&path, None).unwrap();
        assert_eq!(analysis.frames, samples.len() as u64);
        assert_eq!(analysis.peaks.len(), samples.len().div_ceil(4));
        assert_eq!(analysis.peaks[0], (-0.5, 0.0));
        assert_eq!(analysis.peaks[1], (0.0, 0.25));
        assert_eq!(analysis.peaks.last(), Some(&(0.0, 0.125)));
    }

    #[test]
    fn normalization_and_export_use_the_same_edited_selection() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(
            dir.path(),
            &[
                [1.0, -1.0],
                [0.125, -0.25],
                [1.0, 1.0],
                [-1.0, 1.0],
                [0.5, -0.5],
                [0.25, 0.125],
                [1.0, -1.0],
            ],
        );
        let original = fs::read(&path).unwrap();
        let mut timeline = Timeline::new(7);
        timeline.apply(3..4, Edit::Cut).unwrap();
        timeline.apply(2..3, Edit::Mute).unwrap();
        timeline.apply(1..5, Edit::Gain(4.0)).unwrap();
        let maximum = peak(&path, &timeline, 1..5).unwrap();
        assert!((maximum - 2.0).abs() < 1e-6);
        assert_eq!(peak(&path, &timeline, 2..3).unwrap(), 0.0);
        timeline.apply(1..5, Edit::Gain(0.5 / maximum)).unwrap();
        assert!((peak(&path, &timeline, 1..5).unwrap() - 0.5).abs() < 1e-6);
        let edited = analyze(&path, Some(&timeline)).unwrap();
        assert_eq!(edited.frames, 6);
        assert_eq!(edited.peaks[3], (-0.5, 0.5));

        let stereo = dir.path().join("selection.wav");
        export(&path, &timeline, 1..5, &stereo, WAV, Stereo).unwrap();
        assert_eq!(analyze(&stereo, None).unwrap().peaks, edited.peaks[1..5]);
        let mono = dir.path().join("mono.wav");
        export(&path, &timeline, 1..5, &mono, WAV, Mono).unwrap();
        let mut pcm = Vec::new();
        let mut decoder = open_decoder(&mono).unwrap();
        while decoder.next(&mut pcm) {}
        assert_eq!(pcm, [-0.0625, -0.0625, 0.0, 0.0, 0.0, 0.0, 0.1875, 0.1875]);
        assert_eq!(fs::read(path).unwrap(), original);
    }

    #[test]
    fn codec_roundtrips_preserve_exact_selection_lengths() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), &vec![[0.25, -0.125]; 49_000]);
        let timeline = Timeline::new(49_000);
        // Include tails shorter than flacenc's minimum allocation and both
        // sides of the Opus packet boundary after lookahead (960 - 312).
        for (format, lengths) in [
            (WAV, &[1, 347][..]),
            (FLAC, &[1, 15, 4096, 4097, 4127]),
            (OPUS, &[1, 647, 648, 649, 959, 960, 961, 48_959]),
        ] {
            for channels in [Mono, Stereo] {
                for &frames in lengths {
                    let name = format!("{channels:?}-{frames}.{}", format.extension());
                    let output = dir.path().join(&name);
                    export(&path, &timeline, 17..17 + frames, &output, format, channels).unwrap();
                    let analysis = analyze(&output, None).unwrap_or_else(|error| panic!("{name}: {error}"));
                    assert_eq!(analysis.frames, frames, "{name}");
                }
            }
        }
    }

    #[test]
    fn live_recording_also_keeps_short_flac_tails_and_flushes_opus_delay() {
        let dir = tempfile::tempdir().unwrap();
        for (format, frames) in [(FLAC, 4097), (OPUS, 48_959)] {
            let path = dir.path().join("live").with_extension(format.extension());
            let (mut tx, rx) = rtrb::RingBuffer::new(frames * 2);
            for i in 0..frames {
                let sample = (i as f32 * 0.1).sin() * 0.5;
                tx.push(sample).unwrap();
                tx.push(sample).unwrap();
            }
            drop(tx);
            let config = ar_recorder::RecorderConfig {
                id: uuid::Uuid::new_v4(),
                session_id: uuid::Uuid::new_v4(),
                session_name: "Test".into(),
                applications: Vec::new(),
                path: path.clone(),
                format,
                channels: Mono,
            };
            let recorder = ar_recorder::start(config, rx, Arc::default()).unwrap();
            assert_eq!(recorder.finish().unwrap().error, None);
            assert_eq!(analyze(&path, None).unwrap().frames, frames as u64);

            if format == OPUS {
                let mut packets = ogg::PacketReader::new(File::open(path).unwrap());
                let header = packets.read_packet_expected().unwrap();
                let skip = u16::from_le_bytes([header.data[10], header.data[11]]);
                packets.read_packet_expected().unwrap(); // OpusTags
                let mut pages = Vec::new();
                while let Some(packet) = packets.read_packet().unwrap() {
                    if packet.last_in_page() {
                        pages.push((packet.absgp_page(), packet.last_in_stream()));
                    }
                }
                assert_eq!(pages, [(48_000, false), (frames as u64 + u64::from(skip), true)]);
            }
        }
    }

    #[test]
    fn incomplete_audio_invalid_ranges_and_oversized_wav_leave_no_output() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), &vec![[0.125, -0.5]; 8000]);
        let output = dir.path().join("export.wav");
        let timeline = Timeline::new(8000);
        for range in [0..0, 8000..8001, 0..8001] {
            assert!(peak(&path, &timeline, range.clone()).is_err());
            assert!(export(&path, &timeline, range, &output, WAV, Stereo).is_err());
        }
        let frames = u64::from(u32::MAX - 36) / 6 + 1;
        let error = export(&path, &Timeline::new(frames), 0..frames, &output, WAV, Stereo).unwrap_err();
        assert!(error.contains("WAV"));
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(24_044)
            .unwrap();
        assert!(analyze(&path, None).is_err());
        assert!(analyze(&path, Some(&timeline)).is_err());
        assert!(peak(&path, &timeline, 0..8000).is_err());
        assert!(export(&path, &timeline, 0..8000, &output, WAV, Stereo).is_err());
        assert!(!output.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn export_never_replaces_the_original_an_existing_file_or_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), &[[0.25; 2]; 100]);
        let original = fs::read(&path).unwrap();
        let write = |destination: &Path| export(&path, &Timeline::new(100), 0..50, destination, WAV, Mono);
        assert!(write(&path).is_err());
        let output = dir.path().join("export.wav");
        fs::write(&output, b"existing").unwrap();
        assert!(write(&output).is_err());
        #[cfg(unix)]
        for (i, target) in [&path, &dir.path().join("missing.wav")].into_iter().enumerate() {
            let link = dir.path().join(format!("link{i}.wav"));
            std::os::unix::fs::symlink(target, &link).unwrap();
            assert!(write(&link).is_err());
            assert_eq!(link.read_link().unwrap(), *target);
        }
        assert!(!dir.path().join("missing.wav").exists());
        assert_eq!(fs::read(path).unwrap(), original);
        assert_eq!(fs::read(output).unwrap(), b"existing");
    }
}
