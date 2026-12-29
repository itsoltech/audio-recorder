use std::fs;

use ar_graph::{CompressorParams, Eq5Params, LimiterParams, RecordChannels, RecordFormat, VolumeParams};
use ar_library::edits::{Edit, Effect};

use super::*;
use crate::{edit_audio, player};

fn source(audio: &[[f32; 2]]) -> NamedTempFile {
    let mut file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
    let mut writer = hound::WavWriter::new(BufWriter::new(&mut file), WAV).unwrap();
    for &sample in audio.as_flattened() {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    file
}

fn read(path: &Path) -> Vec<f32> {
    let mut decoder = player::open_decoder(path).unwrap();
    let mut pcm = Vec::new();
    while decoder.next(&mut pcm) {}
    assert!(!decoder.failed());
    pcm
}

fn effect(kind: EffectKind, range: Option<Range<u64>>) -> Effect {
    Effect {
        enabled: true,
        range,
        kind,
    }
}

fn limiter() -> EffectKind {
    EffectKind::Block(BlockKind::Limiter(LimiterParams {
        ceiling_db: 0.0,
        ..LimiterParams::default()
    }))
}

fn plugin() -> EffectKind {
    EffectKind::Vst3(VstPlugin {
        path: "test.vst3".into(),
        state: "YQ==".into(),
    })
}

#[test]
fn gain_after_limiting_preserves_above_full_scale_audio() {
    let file = source(&[[0.75, -0.375]; 241]);
    let mut timeline = Timeline::new(241);
    timeline.effects = vec![effect(EffectKind::Gain(4.0), None), effect(limiter(), None)];
    let cancel = AtomicBool::new(false);
    let limited = render(file.path(), &timeline, &cancel).unwrap();
    for sample in read(limited.file.path()).as_chunks::<2>().0 {
        assert!((sample[0] - 1.0).abs() < 1e-5 && (sample[1] + 0.5).abs() < 1e-5);
    }
    timeline.effects.reverse();
    let loud = render(file.path(), &timeline, &cancel).unwrap();
    assert_eq!(loud.file.path().extension().unwrap(), "wav");
    assert_eq!(hound::WavReader::open(loud.file.path()).unwrap().spec(), WAV);
    assert_eq!(loud.peaks, vec![(-1.5, 3.0); 241]);
    assert_eq!(read(loud.file.path()), [3.0, -1.5].repeat(241));
}

#[test]
fn ranges_follow_cuts_and_fades_and_do_not_touch_adjacent_samples() {
    let mut audio = vec![[0.625, -0.375]; 7000];
    audio[0] = [f32::from_bits(1), -0.0];
    audio[6999] = [-1.25, 2.5];
    let file = source(&audio);
    let mut timeline = Timeline::new(7000);
    timeline.apply(5..24, Edit::Cut).unwrap();
    timeline.apply(3..5000, Edit::FadeIn).unwrap();
    let mut decoder = player::open_edited(file.path(), &timeline).unwrap();
    let mut expected = Vec::new();
    while decoder.next(&mut expected) {}
    let volume = BlockKind::Volume(VolumeParams {
        gain_db: -6.0,
        muted: false,
    });
    timeline.effects = vec![
        effect(EffectKind::Block(volume), Some(7..4503)),
        effect(EffectKind::Gain(2.0), Some(4211..5003)),
    ];
    for sample in &mut expected[7 * 2..4503 * 2] {
        *sample *= ar_dsp::db_to_lin(-6.0);
    }
    for sample in &mut expected[4211 * 2..5003 * 2] {
        *sample *= 2.0;
    }
    let rendered = render(file.path(), &timeline, &AtomicBool::new(false)).unwrap();
    let actual = read(rendered.file.path());
    assert_eq!(actual.len(), expected.len());
    for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(a.to_bits(), b.to_bits(), "sample {i}");
    }
}

#[test]
fn lookahead_stops_at_selection_and_flushes_even_a_single_frame() {
    for len in [1, 70, 71, 72, 168, 169, 170, 239, 240, 241, 479, 480, 481, 2719] {
        let mut audio = vec![[8.0, -2.0]; len + 90];
        for (i, pair) in audio[17..17 + len].iter_mut().enumerate() {
            *pair = [(i + 1) as f32 / 4096.0, -0.25];
        }
        let file = source(&audio);
        let mut timeline = Timeline::new(audio.len() as u64);
        timeline.effects = vec![effect(limiter(), Some(17..17 + len as u64))];
        let result = render(file.path(), &timeline, &AtomicBool::new(false)).unwrap();
        assert_eq!(read(result.file.path()), audio.as_flattened(), "length {len}");
    }
}

#[test]
fn denoiser_aligns_wet_and_dry_transients_up_to_the_last_selected_frame() {
    let mut audio = vec![[0.0, 0.0]; 1100];
    audio[12] = [1.0, -1.0];
    audio[13][1] = -0.25;
    audio[1022][0] = 0.5;
    audio[1023] = [-1.0, 1.0];
    let file = source(&audio);
    let run = |strength| {
        let mut timeline = Timeline::new(1100);
        let block = BlockKind::SpeechDenoise(DenoiseParams { strength });
        timeline
            .effects
            .push(effect(EffectKind::Block(block), Some(13..1023)));
        let result = render(file.path(), &timeline, &AtomicBool::new(false)).unwrap();
        read(result.file.path())
    };
    let dry = run(0.0);
    assert_eq!(dry, audio.as_flattened());
    let wet = run(1.0);
    assert_eq!(wet.len(), dry.len());
    assert_eq!(&wet[..26], &dry[..26]);
    assert_eq!(&wet[2046..], &dry[2046..]);
    for (channel, expected) in [(0, 1022), (1, 13)] {
        let peak = (13..1023)
            .max_by(|a, b| {
                wet[a * 2 + channel]
                    .abs()
                    .total_cmp(&wet[b * 2 + channel].abs())
            })
            .unwrap();
        assert_eq!(peak, expected);
        assert!(wet[peak * 2 + channel].abs() > 0.0);
    }
    let mixed = run(0.25);
    for ((a, b), m) in dry.iter().zip(wet).zip(mixed) {
        assert!((0.75 * a + 0.25 * b - m).abs() < 1e-7);
    }
}

#[test]
fn seeked_export_and_compacted_peaks_match_stateful_render() {
    let audio: Vec<_> = (0..131_075)
        .map(|i| [(i as f32 * 0.1).sin() * 0.4, -0.125])
        .collect();
    let file = source(&audio);
    let mut timeline = Timeline::new(audio.len() as u64);
    let mut eq = Eq5Params::default();
    eq.bands[2].gain_db = 4.0;
    timeline.effects = vec![
        effect(EffectKind::Block(BlockKind::Eq5(eq)), None),
        effect(EffectKind::Block(BlockKind::Compressor(CompressorParams::default())), None),
        effect(limiter(), None),
    ];
    let result = render(file.path(), &timeline, &AtomicBool::new(false)).unwrap();
    let analysis = edit_audio::analyze(result.file.path(), None).unwrap();
    assert_eq!(analysis.frames, timeline.frames());
    assert_eq!(analysis.peaks, result.peaks);
    let full = read(result.file.path());
    assert_ne!(full, audio.as_flattened());
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("clip.wav");
    edit_audio::export(
        result.file.path(),
        &Timeline::new(analysis.frames),
        129_037..analysis.frames,
        &clip,
        RecordFormat::Wav { bits: 24 },
        RecordChannels::Stereo,
    )
    .unwrap();
    let exported = read(&clip);
    let expected = &full[129_037 * 2..];
    assert_eq!(exported.len(), expected.len());
    for (a, b) in expected.iter().zip(exported) {
        assert!((a - b).abs() < 3e-7);
    }
}

#[test]
fn vst_receives_only_its_range_and_distinct_private_files() {
    let file = source(&[[0.25, -0.5]; 5]);
    let mut timeline = Timeline::new(5);
    let mut disabled = effect(plugin(), None);
    disabled.enabled = false;
    timeline.effects = vec![
        disabled,
        effect(plugin(), None),
        effect(EffectKind::Gain(4.0), Some(1..4)),
        effect(plugin(), Some(1..4)),
    ];
    let mut calls = Vec::new();
    let mut paths = Vec::new();
    let result = render_chain(file.path(), &timeline, &AtomicBool::new(false), |vst, input, output, frames, _| {
        assert_ne!(input, file.path());
        assert_ne!(output, file.path());
        assert_ne!(output, input);
        assert_eq!(vst.state, "YQ==");
        assert_eq!(output.metadata().unwrap().len(), 0);
        paths.extend([input.to_owned(), output.to_owned()]);
        calls.push(frames);
        let bytes = fs::read(input).unwrap();
        let data = samples(&bytes).collect::<Vec<_>>();
        let expected = if frames == 5 { [0.25, -0.5] } else { [2.0, -4.0] };
        assert_eq!(data, expected.repeat(frames as usize));
        fs::write(
            output,
            data.iter()
                .flat_map(|x| (x * 2.0).to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(calls, [5, 3]);
    assert!(paths.iter().all(|p| !p.exists()));
    assert_eq!(read(result.file.path()), [0.5, -1., 4., -8., 4., -8., 4., -8., 0.5, -1.]);
}

#[test]
fn failures_cancel_and_drop_preserve_source_and_clean_up_scratch_files() {
    let file = source(&[[2.0, -0.5]; 5]);
    let original = fs::read(file.path()).unwrap();
    let mut timeline = Timeline::new(5);
    let cancel = AtomicBool::new(true);
    assert!(render(file.path(), &timeline, &cancel).is_err());
    cancel.store(false, Ordering::Release);
    let result = render(file.path(), &timeline, &cancel).unwrap();
    let wav_path = result.file.path().to_owned();
    drop(result);
    assert!(!wav_path.exists());
    for n in [MAX_FRAMES + 1, u64::MAX] {
        assert!(
            render(file.path(), &Timeline::new(n), &cancel)
                .unwrap_err()
                .contains("WAV")
        );
    }
    assert!(render(file.path(), &Timeline::new(6), &cancel).is_err());
    timeline.effects = vec![effect(EffectKind::Gain(f32::MAX), None)];
    assert!(render(file.path(), &timeline, &cancel).is_err());
    let invalid = source(&[[0.0, f32::NAN]; 5]);
    assert!(render(invalid.path(), &Timeline::new(5), &cancel).is_err());
    timeline.effects = vec![effect(plugin(), Some(1..4))];
    for (bytes, stop) in [
        (vec![0; 23], false),
        (vec![0; 25], false),
        (f32::INFINITY.to_le_bytes().repeat(6), false),
        (vec![0; 24], true),
    ] {
        let mut paths = Vec::new();
        let result = render_chain(file.path(), &timeline, &cancel, |_, input, output, _, flag| {
            paths.extend([input.to_owned(), output.to_owned()]);
            fs::write(output, &bytes).unwrap();
            flag.store(stop, Ordering::Release);
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(paths.len(), 2);
        assert!(paths.iter().all(|p| !p.exists()));
    }
    assert_eq!(fs::read(file.path()).unwrap(), original);
}
