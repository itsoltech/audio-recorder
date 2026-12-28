use std::fs;

use ar_graph::{BlockKind, Connection, RecordFormat, RecorderParams, Session, VolumeParams};
use ar_library::{export_session, import_session};

#[test]
fn session_round_trip_preserves_configuration_but_not_identity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mix.json");
    let mut source = Session::new("Rozmowa 🎙");
    let input = source.add_block(BlockKind::SystemAudio, [-21.5, 37.0]);
    let volume = source.add_block(
        BlockKind::Volume(VolumeParams {
            gain_db: -2.5,
            muted: true,
        }),
        [120., 60.],
    );
    let recorder = source.add_block(
        BlockKind::Recorder(RecorderParams {
            folder: Some(dir.path().join("custom")),
            name_template: "{session} {time}".into(),
            format: RecordFormat::Opus { bitrate_kbps: 80 },
            ..RecorderParams::default()
        }),
        [290., 10.],
    );
    source.blocks[1].name = Some("Ścieżka".into());
    source.blocks[1].enabled = false;
    source.blocks[1].expanded = true;
    source.connect(input, volume).unwrap();
    source.connect(volume, recorder).unwrap();
    export_session(&source, &path).unwrap();
    assert_eq!(Session::from_json(&fs::read_to_string(&path).unwrap()).unwrap(), source);
    let imported = import_session(&path).unwrap();
    assert_ne!(source.id, imported.id);
    assert_ne!(imported.id, import_session(&path).unwrap().id);
    assert_eq!(source.name, imported.name);
    assert_eq!(source.blocks.len(), imported.blocks.len());
    for (before, after) in source.blocks.iter().zip(&imported.blocks) {
        assert!(source.block(after.id).is_none());
        let mut expected = before.clone();
        expected.id = after.id;
        assert_eq!(&expected, after);
    }
    assert_eq!(imported.connections.len(), 2);
    assert_eq!(imported.inputs_of(imported.blocks[1].id), [imported.blocks[0].id]);
    assert_eq!(imported.inputs_of(imported.blocks[2].id), [imported.blocks[1].id]);
    assert!(!dir.path().join("custom").exists());
}

#[test]
fn invalid_graphs_cannot_reach_id_remapping() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.json");
    let mut session = Session::new("Test");
    let a = session.add_block(BlockKind::Meter, [0., 0.]);
    let b = session.add_block(BlockKind::Meter, [0., 0.]);
    session.connect(a, b).unwrap();
    let reject = |session: &Session| {
        fs::write(&path, session.to_json().unwrap()).unwrap();
        assert!(import_session(&path).is_err());
    };
    for (from, to) in [(a, b), (a, a), (b, a), (a, uuid::Uuid::new_v4())] {
        session.connections.push(Connection { from, to });
        reject(&session);
        session.connections.pop();
    }
    session.blocks[1].kind = BlockKind::SystemAudio;
    reject(&session);
    session.blocks[1].kind = BlockKind::Volume(VolumeParams {
        gain_db: 100.,
        muted: false,
    });
    reject(&session);
    session.blocks[1].kind = BlockKind::Recorder(RecorderParams {
        folder: Some("../relative".into()),
        ..RecorderParams::default()
    });
    reject(&session);
    session.blocks[1].kind = BlockKind::Meter;
    session.blocks[1].id = a;
    reject(&session);
}

#[test]
fn rejects_unknown_malformed_and_oversized_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unknown.json");
    for data in ["", "not JSON", "{}", r#"{"schema_version":9999}"#] {
        fs::write(&path, data).unwrap();
        assert!(import_session(&path).is_err());
    }
    let mut session = Session::new("Test");
    session.schema_version = 0;
    fs::write(&path, session.to_json().unwrap()).unwrap();
    assert!(import_session(&path).is_err());
    fs::File::create(&path).unwrap().set_len(10_000_000).unwrap();
    assert!(import_session(&path).is_err());
}

#[test]
fn export_never_clobbers_a_sibling_or_replaces_a_file_on_validation_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mix.json");
    let sibling = dir.path().join("mix.tmp");
    fs::write(&sibling, "unrelated").unwrap();
    let mut session = Session::new("Empty");
    export_session(&session, &path).unwrap();
    assert_eq!(fs::read_to_string(sibling).unwrap(), "unrelated");
    session.add_block(
        BlockKind::Recorder(RecorderParams {
            format: RecordFormat::Flac { bits: 0 },
            ..RecorderParams::default()
        }),
        [0., 0.],
    );
    assert!(export_session(&session, &path).is_err());
    assert_eq!(import_session(&path).unwrap().blocks, [] as [ar_graph::Block; 0]);
}
