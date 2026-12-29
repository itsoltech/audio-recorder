use std::io::BufWriter;
use std::sync::Mutex;

use ar_graph::{CompressorParams, Eq5Params, LimiterParams, VolumeParams};
use ar_library::edits::{Edit, Effect, MAX_EFFECTS, VstPlugin};
use tempfile::NamedTempFile;

use super::*;
use crate::effects;

fn signal(frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| [(i as f32 * 0.1).sin() * 0.4, (i % 201) as f32 / -500.0])
        .collect()
}

fn source(audio: &[f32]) -> NamedTempFile {
    let mut file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::new(BufWriter::new(&mut file), spec).unwrap();
    for &sample in audio {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    file
}

fn render(file: &NamedTempFile, timeline: &Timeline) -> Vec<f32> {
    let reference = effects::render(file.path(), timeline, &AtomicBool::new(false)).unwrap();
    hound::WavReader::open(reference.file.path())
        .unwrap()
        .samples()
        .map(Result::unwrap)
        .collect()
}

fn effect(kind: EffectKind, range: Option<Range<u64>>) -> Effect {
    Effect {
        enabled: true,
        range,
        kind,
    }
}

fn plugin(range: Option<Range<u64>>) -> Effect {
    effect(
        EffectKind::Vst3(VstPlugin {
            path: "test.vst3".into(),
            state: String::new(),
        }),
        range,
    )
}

fn read(decoder: &mut dyn Decoder) -> Vec<f32> {
    let mut out = vec![2.0, -3.0];
    for _ in 0..10_000 {
        let before = out.len();
        if !decoder.next(&mut out) {
            assert!(!decoder.failed(), "{:?}", decoder.error());
            assert_eq!(out.len(), before);
            assert_eq!(out[..2], [2.0, -3.0]);
            return out.split_off(2);
        }
        assert!(out.len() - before <= 2 * 512 && out.len().is_multiple_of(2));
    }
    panic!("preview did not reach EOF");
}

#[derive(Default)]
struct State {
    starts: Vec<u64>,
    pauses: usize,
    input: Vec<f32>,
    gain: f32,
    bias: f32,
    latency: u32,
    changes: VecDeque<u32>,
    delay: VecDeque<f32>,
    stop: Option<Arc<AtomicBool>>,
}

struct Sim(Mutex<State>);

impl Sim {
    fn new(gain: f32, bias: f32, latency: u32) -> Arc<Self> {
        Arc::new(Self(Mutex::new(State {
            gain,
            bias,
            latency,
            ..State::default()
        })))
    }
}

impl Plugin for Sim {
    fn reset(&self, frame: u64) -> Result<(), String> {
        let mut state = self.0.lock().unwrap();
        state.starts.push(frame);
        state.delay.clear();
        Ok(())
    }

    fn process(&self, pcm: &mut [f32]) -> Result<(), String> {
        assert!(!pcm.is_empty() && pcm.len().is_multiple_of(2) && pcm.len() <= 2 * 512);
        let mut state = self.0.lock().unwrap();
        state.input.extend_from_slice(pcm);
        if let Some(next) = state.changes.pop_front() {
            state.latency = next;
        }
        let latency = state.latency;
        if latency <= MAX_LATENCY {
            state.delay.resize(2 * latency as usize, 0.0);
            for sample in pcm {
                let processed = *sample * state.gain + state.bias;
                state.delay.push_back(processed);
                *sample = state.delay.pop_front().unwrap();
            }
        }
        if let Some(stop) = &state.stop {
            stop.store(true, Ordering::Release);
        }
        Ok(())
    }

    fn latency(&self) -> u32 {
        self.0.lock().unwrap().latency
    }

    fn pause(&self) -> Result<(), String> {
        self.0.lock().unwrap().pauses += 1;
        Ok(())
    }
}

#[test]
fn live_chain_matches_offline_builtins_across_packets_cuts_and_overlapping_ranges() {
    let file = source(&signal(13_203));
    let mut timeline = Timeline::new(13_203);
    timeline.apply(5..51, Edit::Cut).unwrap();
    timeline.apply(7..3023, Edit::FadeIn).unwrap();
    let mut eq = Eq5Params::default();
    eq.bands[2].gain_db = 6.0;
    let volume = VolumeParams {
        gain_db: -3.0,
        muted: false,
    };
    let block = |kind, range| effect(EffectKind::Block(kind), range);
    timeline.effects = vec![
        block(BlockKind::Eq5(eq), None),
        effect(EffectKind::Gain(4.0), Some(9..12_003)),
        block(BlockKind::Limiter(LimiterParams::default()), Some(11..11_921)),
        block(BlockKind::Compressor(CompressorParams::default()), None),
        block(BlockKind::SpeechDenoise(DenoiseParams { strength: 0.25 }), Some(107..6000)),
        block(BlockKind::Volume(volume), Some(5412..10_091)),
        effect(EffectKind::Gain(0.5), None),
        block(BlockKind::SpeechDenoise(DenoiseParams { strength: 0.0 }), None),
    ];
    let expected = render(&file, &timeline);
    timeline.effects[1] = plugin(Some(9..12_003));
    timeline.effects[6] = plugin(None);
    let mut stream =
        Audition::new(open_edited(file.path(), &timeline).unwrap(), &timeline, timeline.frames(), |i| match i {
            1 => Some(Sim::new(4.0, 0.0, 503)),
            6 => Some(Sim::new(0.5, 0.0, 33)),
            _ => panic!("unrequested host {i}"),
        })
        .unwrap();
    assert_eq!(read(&mut stream), expected);
    assert!(stream.seek(0));
    assert_eq!(read(&mut stream), expected);
}

#[test]
fn mid_packet_seeks_reset_dsp_and_discard_all_lookahead_outside_the_selection() {
    let file = source(&signal(7019));
    let mut timeline = Timeline::new(7019);
    timeline.apply(2115..2500, Edit::Cut).unwrap();
    timeline.apply(19..3000, Edit::FadeOut).unwrap();
    timeline.effects = vec![
        effect(EffectKind::Block(BlockKind::Compressor(CompressorParams::default())), None),
        effect(EffectKind::Gain(8.0), Some(505..6000)),
        effect(EffectKind::Block(BlockKind::Limiter(LimiterParams::default())), None),
        effect(EffectKind::Block(BlockKind::SpeechDenoise(DenoiseParams { strength: 0.5 })), None),
    ];
    let mut trimmed = timeline.clone();
    trimmed.apply(915..3007, Edit::Trim).unwrap();
    let expected = render(&file, &trimmed);
    timeline.effects[1] = plugin(Some(505..6000));
    let host = Sim::new(8.0, 0.0, 673);
    let mut stream =
        Audition::new(open_edited(file.path(), &timeline).unwrap(), &timeline, 3007, |_| Some(host.clone())).unwrap();
    let mut packet = Vec::new();
    assert!(stream.next(&mut packet));
    assert!(stream.seek(915));
    assert_eq!(read(&mut stream), expected);
    assert_eq!(host.0.lock().unwrap().starts, [505, 915]);
}

#[test]
fn loop_seek_and_end_use_absolute_frames_and_fresh_host_settings() {
    let audio = signal(3019);
    let file = source(&audio);
    let mut timeline = Timeline::new(3019);
    let mut disabled = plugin(None);
    disabled.enabled = false;
    timeline.effects = vec![
        disabled,
        plugin(Some(11..1193)),
        effect(EffectKind::Gain(2.0), Some(54..992)),
        plugin(Some(301..2800)),
    ];
    let first = Sim::new(1.0, 0.25, 979);
    let second = Sim::new(2.0, -0.5, 111);
    let build = || {
        Audition::new(open_edited(file.path(), &timeline).unwrap(), &timeline, 1501, |index| match index {
            1 => Some(first.clone()),
            3 => Some(second.clone()),
            _ => panic!("disabled or non-plug-in effect"),
        })
        .unwrap()
    };
    drop(build());
    assert_eq!(first.0.lock().unwrap().starts, [] as [u64; 0]);
    assert_eq!(second.0.lock().unwrap().pauses, 0);
    let mut stream = build();
    assert!(stream.interactive());
    for (start, bias) in [(23, 0.25), (23, -0.125), (1192, 0.0), (1500, 0.0)] {
        first.0.lock().unwrap().bias = bias;
        assert!(stream.seek(start));
        let mut expected = audio.clone();
        for value in &mut expected[11 * 2..1193 * 2] {
            *value += bias;
        }
        for value in &mut expected[54 * 2..992 * 2] {
            *value *= 2.0;
        }
        for value in &mut expected[301 * 2..1501 * 2] {
            *value = *value * 2.0 - 0.5;
        }
        assert_eq!(read(&mut stream), expected[start as usize * 2..1501 * 2]);
    }
    drop(stream);
    let state = first.0.lock().unwrap();
    assert_eq!(state.starts, [23, 23, 1192]);
    assert_eq!(&state.input[..1170 * 2], &audio[23 * 2..1193 * 2]);
    assert_eq!(&state.input[1170 * 2..(1170 + 979) * 2], vec![0.0; 979 * 2]);
    assert_eq!(state.pauses, 3);
    let state = second.0.lock().unwrap();
    assert_eq!(state.starts, [301, 301, 1192, 1500]);
    assert_eq!(state.pauses, 2);
    assert_eq!(state.input.len(), ((1200 + 111) * 2 + 309 + 111 + 1 + 111) * 2);
}

#[test]
fn changed_latency_replays_only_uncommitted_frames_even_during_flush() {
    let audio = signal(917);
    let file = source(&audio);
    let mut timeline = Timeline::new(917);
    timeline.effects.push(plugin(None));
    for (changes, replay) in [([7, 29], 473), ([29, 0], 451), ([600, 0], 0)] {
        let host = Sim::new(1.0, 0.0, 0);
        host.0.lock().unwrap().changes = changes.into();
        let mut stream =
            Audition::new(open_edited(file.path(), &timeline).unwrap(), &timeline, 917, |_| Some(host.clone()))
                .unwrap();
        assert_eq!(read(&mut stream), audio);
        let state = host.0.lock().unwrap();
        assert_eq!(state.starts, [0, replay]);
    }
}

#[test]
fn cascading_small_delays_do_not_prefetch_a_packet_per_effect() {
    let audio = signal(3403);
    let file = source(&audio);
    let mut timeline = Timeline::new(3403);
    timeline.effects = vec![plugin(None); MAX_EFFECTS];
    let first = Sim::new(1.0, 0.0, 1);
    let mut stream = Audition::new(open_edited(file.path(), &timeline).unwrap(), &timeline, 3403, |i| {
        Some(if i == 0 { first.clone() } else { Sim::new(1.0, 0.0, 1) })
    })
    .unwrap();
    let mut out = Vec::new();
    assert!(stream.next(&mut out));
    assert_eq!(out.len(), (BLOCK - MAX_EFFECTS) * 2);
    assert_eq!(first.0.lock().unwrap().input.len(), BLOCK * 2);
    out.extend(read(&mut stream));
    assert_eq!(out, audio);
}

#[test]
fn delay_and_stop_are_bounded_between_host_calls() {
    let file = source(&signal(1));
    let mut timeline = Timeline::new(1);
    timeline.effects = vec![plugin(None), plugin(None)];
    let upstream = Sim::new(1.0, 0.0, 40_000);
    let downstream = Sim::new(1.0, 0.0, 0);
    let mut stream = Audition::new(open_edited(file.path(), &timeline).unwrap(), &timeline, 1, |i| {
        if i == 0 { Some(upstream.clone()) } else { Some(downstream.clone()) }
    })
    .unwrap();
    let mut out = Vec::new();
    assert!(stream.next(&mut out) && out.is_empty());
    assert_eq!(read(&mut stream), signal(1));
    let stop = Arc::<AtomicBool>::default();
    stream.set_stop(stop.clone());
    upstream.0.lock().unwrap().stop = Some(stop);
    assert!(stream.seek(0));
    assert!(!stream.next(&mut out));
    assert!(out.is_empty() && !stream.failed());
    assert_eq!(upstream.0.lock().unwrap().input.len(), (40_001 + 1) * 2);
    assert_eq!(downstream.0.lock().unwrap().input.len(), 2);
}

#[test]
fn failures_never_publish_the_bad_block_or_fall_back_to_dry_audio() {
    let file = source(&signal(500));
    let mut timeline = Timeline::new(500);
    timeline.effects.push(plugin(None));
    assert!(decoder(file.path(), &timeline, vec![None], 500).is_err());
    for (gain, changes) in [
        (f32::INFINITY, vec![0]),
        (1.0, vec![u32::MAX]),
        (1.0, vec![500, 501, 502, 503]),
    ] {
        let host = Sim::new(gain, 0.0, 0);
        host.0.lock().unwrap().changes = changes.into();
        let mut stream =
            Audition::new(open_edited(file.path(), &timeline).unwrap(), &timeline, 500, |_| Some(host.clone()))
                .unwrap();
        let mut out = vec![1.0, -1.0];
        assert!(!stream.next(&mut out));
        assert!(stream.failed() && stream.error().is_some());
        assert_eq!(out, [1.0, -1.0]);
    }
    let mut stream = decoder(file.path(), &Timeline::new(600), vec![], 600).unwrap();
    let mut out = Vec::new();
    assert!(stream.next(&mut out));
    assert_eq!(out.len(), BLOCK * 2);
    while stream.next(&mut out) {}
    assert!(stream.failed());
    assert!(decoder(file.path(), &Timeline::new(500), vec![], 501).is_err());
    let mut stream = decoder(file.path(), &Timeline::new(500), vec![], 100).unwrap();
    assert!(stream.seek(100));
    assert!(!stream.next(&mut out) && !stream.failed());
    assert!(!stream.seek(101) && stream.failed());
}
