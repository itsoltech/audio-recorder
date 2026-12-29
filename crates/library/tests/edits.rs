use std::fs;
use std::ops::Range;
use std::path::Path;

use ar_graph::{BlockKind, CompressorParams, DenoiseParams, Eq5Params, LimiterParams, VolumeParams};
use ar_library::edits::{Edit, Effect, EffectKind, Timeline, VstPlugin};
use ar_library::{Library, Paths};
use serde_json::{Value, json};
use uuid::Uuid;

fn rendered(timeline: &Timeline) -> Vec<(u64, f32)> {
    timeline
        .segments()
        .iter()
        .flat_map(|s| (0..s.len).map(|i| (s.source_start + i, s.gain_at(i))))
        .collect()
}

fn effect(kind: EffectKind, range: Option<Range<u64>>) -> Effect {
    Effect {
        enabled: true,
        range,
        kind,
    }
}

fn plugin(path: &str, state: &str) -> EffectKind {
    EffectKind::Vst3(VstPlugin {
        path: path.into(),
        state: state.into(),
    })
}

#[test]
fn effect_ranges_follow_the_surviving_output_frames_in_chain_order() {
    let mut timeline = Timeline::new(26);
    timeline.apply(6..12, Edit::Cut).unwrap();
    let gain = |factor, range| effect(EffectKind::Gain(factor), Some(range));
    let global = effect(EffectKind::Gain(0.5), None);
    let bypassed = |range| Effect {
        enabled: false,
        ..effect(plugin("Offline.vst3", "AA=="), Some(range))
    };
    timeline.effects = vec![
        gain(1.0, 0..5),
        gain(2.0, 3..7),
        gain(3.0, 5..10),
        global.clone(),
        gain(4.0, 7..12),
        gain(5.0, 10..20),
        bypassed(3..14),
        gain(6.0, 0..3),
        gain(7.0, 17..20),
    ];
    let original = timeline.effects.clone();
    for op in [Edit::FadeIn, Edit::FadeOut, Edit::Gain(0.5), Edit::Mute] {
        timeline.apply(3..15, op).unwrap();
        assert_eq!(timeline.effects, original);
    }

    timeline.apply(5..10, Edit::Cut).unwrap();
    assert_eq!(
        timeline.effects,
        [
            gain(1.0, 0..5),
            gain(2.0, 3..5),
            global.clone(),
            gain(4.0, 5..7),
            gain(5.0, 5..15),
            bypassed(3..9),
            gain(6.0, 0..3),
            gain(7.0, 12..15),
        ]
    );
    timeline.apply(3..12, Edit::Trim).unwrap();
    assert_eq!(
        timeline.effects,
        [
            gain(1.0, 0..2),
            gain(2.0, 0..2),
            global,
            gain(4.0, 2..4),
            gain(5.0, 2..9),
            bypassed(0..6),
        ]
    );
    timeline.validate().unwrap();
}

#[test]
fn validate_checks_chain_length_output_ranges_and_normalization_gain() {
    let mut timeline = Timeline::new(12);
    timeline.apply(2..6, Edit::Cut).unwrap();
    timeline.effects = vec![effect(EffectKind::Gain(0.0), Some(0..8)); 32];
    timeline.validate().unwrap();
    timeline.effects.push(effect(EffectKind::Gain(1.0), None));
    assert!(timeline.validate().is_err());
    for range in [4..4, Range { start: 5, end: 4 }, 0..9, 1..u64::MAX] {
        timeline.effects = vec![effect(EffectKind::Gain(1.0), Some(range))];
        assert!(timeline.validate().is_err());
        let original = timeline.clone();
        assert!(timeline.apply(0..2, Edit::Trim).is_err());
        assert_eq!(timeline, original);
    }
    for gain in [f32::NAN, f32::INFINITY, -0.5] {
        timeline.effects = vec![effect(EffectKind::Gain(gain), None)];
        assert!(timeline.validate().is_err());
    }
}

#[test]
fn only_supported_processors_with_valid_parameters_are_allowed_even_when_bypassed() {
    let mut timeline = Timeline::new(10);
    for block in BlockKind::library() {
        let allowed = matches!(
            block,
            BlockKind::Volume(_)
                | BlockKind::Limiter(_)
                | BlockKind::Compressor(_)
                | BlockKind::Eq5(_)
                | BlockKind::SpeechDenoise(_)
        );
        timeline.effects = vec![effect(EffectKind::Block(block), None)];
        assert_eq!(timeline.validate().is_ok(), allowed, "{:?}", timeline.effects);
    }
    let mut eq = Eq5Params::default();
    eq.bands[4].q = f32::NAN;
    for invalid in [
        BlockKind::Volume(VolumeParams {
            gain_db: 24.1,
            muted: true,
        }),
        BlockKind::Compressor(CompressorParams {
            ratio: 0.9,
            ..Default::default()
        }),
        BlockKind::Limiter(LimiterParams {
            release_ms: 0.0,
            ..Default::default()
        }),
        BlockKind::Eq5(eq),
        BlockKind::SpeechDenoise(DenoiseParams { strength: 1.1 }),
    ] {
        timeline.effects = vec![Effect {
            enabled: false,
            ..effect(EffectKind::Block(invalid), None)
        }];
        assert!(timeline.validate().is_err(), "{:?}", timeline.effects);
    }
}

#[test]
fn vst_state_is_bounded_and_validated_without_requiring_an_installed_plugin() {
    let mut timeline = Timeline::new(10);
    for (path, state) in [
        ("", ""),
        (".vst3", ""),
        ("Old.vst", ""),
        ("Fake.vst3/other.txt", ""),
        ("Bad\0Name.vst3", ""),
        ("Broken.vst3", "!!!!"),
        ("Truncated.vst3", "QQ="),
    ] {
        timeline.effects = vec![effect(plugin(path, state), None)];
        assert!(timeline.validate().is_err(), "{path:?} {state:?}");
    }
    let limit = 8 * 1024 * 1024;
    for (len, valid) in [(0, true), (limit, true), (limit + 4, false)] {
        timeline.effects = vec![effect(plugin("Missing.VST3", &"A".repeat(len)), None)];
        assert_eq!(timeline.validate().is_ok(), valid);
    }
}

#[test]
fn nested_edits_use_output_frames_and_preserve_every_surviving_gain() {
    let mut timeline = Timeline::new(24);
    timeline.apply(1..22, Edit::FadeIn).unwrap();
    timeline.apply(4..20, Edit::FadeOut).unwrap();
    timeline.apply(6..18, Edit::Gain(2.0)).unwrap();
    timeline.apply(9..16, Edit::Gain(0.25)).unwrap();
    timeline.apply(12..14, Edit::Mute).unwrap();
    let mut expected = rendered(&timeline);
    for (i, &(source, gain)) in expected.iter().enumerate() {
        assert_eq!(source, i as u64);
        let fade_in = if (1..22).contains(&i) { (i - 1) as f32 / 20.0 } else { 1.0 };
        let fade_out = if (4..20).contains(&i) { (19 - i) as f32 / 15.0 } else { 1.0 };
        let level = match i {
            12..14 => 0.0,
            9..16 => 0.5,
            6..18 => 2.0,
            _ => 1.0,
        };
        assert!((gain - level * fade_in * fade_out).abs() <= f32::EPSILON);
    }

    timeline.apply(3..7, Edit::Cut).unwrap();
    expected.drain(3..7);
    timeline.apply(2..16, Edit::Trim).unwrap();
    expected = expected[2..16].to_vec();
    timeline.apply(4..6, Edit::Cut).unwrap();
    expected.drain(4..6);
    assert_eq!(timeline.source_frames(), 24);
    assert_eq!(timeline.frames(), 12);
    assert_eq!(rendered(&timeline), expected);

    // One new ramp spans several old effects and two source gaps.
    timeline.apply(0..12, Edit::FadeOut).unwrap();
    for (i, (_, gain)) in expected.iter_mut().enumerate() {
        *gain *= (11 - i) as f32 / 11.0;
    }
    for ((source, gain), (original, level)) in rendered(&timeline).into_iter().zip(expected) {
        assert_eq!(source, original);
        assert!((gain - level).abs() <= f32::EPSILON);
    }
    let json = serde_json::to_string(&timeline).unwrap();
    assert_eq!(serde_json::from_str::<Timeline>(&json).unwrap(), timeline);
}

#[test]
fn removing_a_gain_change_rejoins_only_continuous_source_and_fades() {
    let mut timeline = Timeline::new(16);
    timeline.apply(5..8, Edit::Cut).unwrap();
    timeline.apply(0..5, Edit::FadeIn).unwrap();
    timeline.apply(5..10, Edit::FadeIn).unwrap();
    let original = timeline.clone();
    timeline.apply(1..12, Edit::Gain(2.0)).unwrap();
    timeline.apply(1..12, Edit::Gain(0.5)).unwrap();
    assert_eq!(timeline, original);
    timeline.apply(0..6, Edit::Mute).unwrap();
    timeline.apply(6..13, Edit::Mute).unwrap();
    assert_eq!(timeline.segments().len(), 2);
    assert_eq!(timeline.segments()[1].source_start, 8);
}

#[test]
fn large_frame_offsets_preserve_the_last_samples_of_a_fade() {
    let mut timeline = Timeline::new(u64::MAX);
    timeline
        .effects
        .push(effect(EffectKind::Gain(1.0), Some(u64::MAX - 2..u64::MAX)));
    timeline.apply(0..u64::MAX, Edit::FadeOut).unwrap();
    timeline.apply(u64::MAX - 3..u64::MAX, Edit::Trim).unwrap();
    assert_eq!(timeline.effects[0].range, Some(1..3));
    let frames = rendered(&timeline);
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0].0, u64::MAX - 3);
    assert!(frames[0].1 > frames[1].1 && frames[1].1 > 0.0);
    assert_eq!(frames[2], (u64::MAX - 1, 0.0));
}

#[test]
fn invalid_or_ineffective_edits_leave_even_segment_boundaries_unchanged() {
    let mut empty = Timeline::new(0);
    assert!(empty.validate().is_err());
    assert!(empty.apply(0..1, Edit::Trim).is_err());

    let mut timeline = Timeline::new(12);
    timeline.apply(0..2, Edit::FadeIn).unwrap();
    timeline.apply(3..7, Edit::Mute).unwrap();
    timeline.apply(8..11, Edit::Gain(2.0)).unwrap();
    let original = timeline.clone();
    for (range, op) in [
        (0..12, Edit::Trim),
        (0..12, Edit::Cut),
        (2..2, Edit::Mute),
        (Range { start: 5, end: 4 }, Edit::Trim),
        (1..13, Edit::Cut),
        (0..1, Edit::FadeIn),
        (0..2, Edit::FadeIn),
        (0..1, Edit::Mute),
        (4..6, Edit::Mute),
        (3..6, Edit::FadeOut),
        (4..7, Edit::Gain(2.0)),
        (2..10, Edit::Gain(1.0)),
        (2..10, Edit::Gain(-1.0)),
        (2..10, Edit::Gain(f32::NAN)),
        (2..10, Edit::Gain(f32::INFINITY)),
        // The last piece overflows after earlier pieces have been changed.
        (1..10, Edit::Gain(f32::MAX)),
    ] {
        assert!(timeline.apply(range.clone(), op).is_err(), "{range:?} {op:?}");
        assert_eq!(timeline, original);
    }
}

#[test]
fn deserialization_rejects_bad_source_ranges_gains_and_ramp_positions() {
    let mut timeline = Timeline::new(8);
    timeline.apply(0..8, Edit::FadeIn).unwrap();
    timeline.apply(2..4, Edit::Cut).unwrap();
    let valid = serde_json::to_value(timeline).unwrap();
    for (field, invalid) in [
        ("/source_frames", json!(0)),
        ("/segments", json!([])),
        ("/segments/0/len", json!(0)),
        ("/segments/1/source_start", json!(1)),
        ("/segments/1/source_start", json!(u64::MAX)),
        ("/segments/1/len", json!(5)),
        ("/segments/0/gain", json!(-0.2)),
        ("/segments/0/gain", json!(1.0e100)),
        ("/segments/0/fades/0/len", json!(1)),
        ("/segments/0/fades/0/len", json!(9)),
        ("/segments/1/fades/0/offset", json!(u64::MAX)),
        ("/segments/1/fades/0/len", json!(7)),
    ] {
        let mut malformed = valid.clone();
        *malformed.pointer_mut(field).unwrap() = invalid;
        assert!(serde_json::from_value::<Timeline>(malformed).is_err(), "{field}");
    }
}

fn index(dir: &Path, metadata: Vec<Value>) -> Paths {
    let items = metadata
        .into_iter()
        .map(|metadata| {
            json!({
                "id": Uuid::new_v4(),
                "session_id": Uuid::new_v4(),
                "path": dir.join("take.flac"),
                "started_at": "2026-03-01T10:00:00Z",
                "duration_ms": 1000,
                "format": {"codec": "flac", "bits": 24},
                "channels": "stereo",
                "status": "complete",
                "metadata": metadata
            })
        })
        .collect::<Vec<_>>();
    let data = json!({"schema_version": 1, "items": items});
    fs::write(dir.join("recordings.json"), data.to_string()).expect("write sample recordings index");
    Paths {
        data: dir.to_owned(),
        sessions: dir.join("sessions"),
        peaks: dir.join("peaks"),
        logs: dir.join("logs"),
        default_recordings: dir.join("music"),
    }
}

#[test]
fn a_bad_edits_field_does_not_hide_other_recordings_or_metadata() {
    let mut timeline = Timeline::new(48_000);
    timeline.apply(0..12_000, Edit::Cut).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let paths = index(
        dir.path(),
        vec![
            json!({"edits": timeline}),
            json!({"edits": "broken", "tags": ["keep"]}),
            json!({"edits": {"source_frames": 48_000, "segments": []}, "favorite": true}),
        ],
    );
    let library = Library::load(&paths);
    assert_eq!(library.items.len(), 3);
    assert_eq!(library.items[0].metadata.edits, Some(timeline));
    assert!(library.items[1].metadata.edits.is_none());
    assert_eq!(library.items[1].metadata.tags, ["keep"]);
    assert!(library.items[2].metadata.edits.is_none());
    assert!(library.items[2].metadata.favorite);
}

#[test]
fn legacy_and_malformed_chains_keep_the_structural_edits_without_applying_partial_effects() {
    let mut timeline = Timeline::new(48_000);
    timeline.apply(0..36_000, Edit::FadeIn).unwrap();
    timeline.apply(12_000..24_000, Edit::Cut).unwrap();
    let legacy = json!({"edits": timeline, "favorite": true});
    assert!(legacy["edits"].get("effects").is_none());
    let mut metadata = vec![legacy.clone()];
    let gain = effect(EffectKind::Gain(2.0), None);
    for malformed in [
        Value::Null,
        json!("invalid"),
        json!([gain, {"enabled": true, "kind": {"unknown": {}}}]),
        json!([gain, effect(EffectKind::Gain(1.0), Some(0..48_000))]),
        json!([gain, effect(plugin("Missing.vst3", "?"), None)]),
        json!([gain, effect(EffectKind::Block(BlockKind::Meter), None)]),
        json!(vec![gain.clone(); 33]),
    ] {
        let mut item = legacy.clone();
        item["edits"]["effects"] = malformed;
        metadata.push(item);
    }
    let dir = tempfile::tempdir().unwrap();
    let count = metadata.len();
    let library = Library::load(&index(dir.path(), metadata));
    assert_eq!(library.items.len(), count);
    for item in library.items {
        assert!(item.metadata.favorite);
        assert_eq!(item.metadata.edits.as_ref(), Some(&timeline));
    }
}

#[test]
fn edits_round_trip_on_a_legacy_entry_and_failed_updates_roll_back() {
    let dir = tempfile::tempdir().unwrap();
    let paths = index(dir.path(), vec![json!({"favorite": true})]);
    let mut library = Library::load(&paths);
    let entry = &library.items[0];
    assert!(entry.metadata.edits.is_none());
    assert!(
        serde_json::to_value(&entry.metadata)
            .unwrap()
            .get("edits")
            .is_none()
    );
    let id = entry.id;
    let source = entry.path.clone();
    fs::write(&source, b"original").unwrap();

    let mut timeline = Timeline::new(48_000);
    timeline.apply(0..36_000, Edit::FadeIn).unwrap();
    timeline.apply(12_000..24_000, Edit::Cut).unwrap();
    timeline.effects = vec![
        effect(EffectKind::Block(BlockKind::Eq5(Eq5Params::default())), None),
        effect(plugin("Unavailable.vst3", "AAH+/w=="), Some(1..36_000)),
        Effect {
            enabled: false,
            ..effect(EffectKind::Gain(0.25), None)
        },
    ];
    library
        .update_metadata(id, |m| m.edits = Some(timeline.clone()))
        .unwrap();
    let saved = library.items.clone();
    assert!(saved[0].metadata.favorite);
    assert_eq!(saved[0].duration_ms, Some(1000));
    assert_eq!(saved[0].metadata.edits, Some(timeline));
    assert_eq!(Library::load(&paths).items, saved);

    assert!(
        library
            .update_metadata(id, |m| {
                m.edits
                    .as_mut()
                    .unwrap()
                    .effects
                    .push(effect(EffectKind::Gain(-1.0), None));
            })
            .is_err()
    );
    assert_eq!(library.items, saved);
    assert_eq!(Library::load(&paths).items, saved);
    assert!(
        library
            .update_metadata(id, |m| m.edits = Some(Timeline::new(0)))
            .is_err()
    );
    assert_eq!(library.items, saved);
    let file = dir.path().join("recordings.json");
    let backup = dir.path().join("saved.json");
    fs::rename(&file, &backup).unwrap();
    fs::create_dir(&file).unwrap();
    assert!(library.update_metadata(id, |m| m.edits = None).is_err());
    assert_eq!(library.items, saved);
    fs::remove_dir(&file).unwrap();
    fs::rename(backup, file).unwrap();
    assert_eq!(Library::load(&paths).items, saved);
    assert_eq!(fs::read(source).unwrap(), b"original");
}
