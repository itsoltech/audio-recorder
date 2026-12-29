use std::fs;
use std::path::Path;

use ar_library::{Library, LibraryError, Marker, Paths, RecordingMetadata};
use serde_json::json;
use uuid::Uuid;

fn legacy_index(dir: &Path) -> (Paths, Uuid) {
    let paths = Paths {
        data: dir.to_owned(),
        sessions: dir.join("sessions"),
        peaks: dir.join("peaks"),
        logs: dir.join("logs"),
        default_recordings: dir.join("music"),
    };
    let id = Uuid::new_v4();
    let index = json!({
        "schema_version": 1,
        "items": [{
            "id": id,
            "session_id": Uuid::new_v4(),
            "path": dir.join("take.flac"),
            "started_at": "2026-03-01T10:00:00Z",
            "duration_ms": 1500,
            "format": {"codec": "flac", "bits": 24},
            "channels": "stereo",
            "status": "recovered",
            "error": "Interrupted"
        }]
    });
    fs::write(dir.join("recordings.json"), index.to_string()).expect("write 0.2.0 index");
    (paths, id)
}

fn marker(at_ms: u64, note: &str) -> Marker {
    Marker {
        at_ms,
        note: note.into(),
    }
}

#[test]
fn legacy_recording_keeps_its_fields_when_metadata_is_added() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, id) = legacy_index(dir.path());
    let mut library = Library::load(&paths);
    let mut expected = library.get(id).unwrap().clone();
    assert_eq!(expected.metadata, RecordingMetadata::default());
    assert_eq!(expected.error.as_deref(), Some("Interrupted"));

    library
        .update_metadata(id, |metadata| {
            metadata.favorite = true;
            metadata.tags = [" Żółty ", "  ", "Mix", "żółty", "Mix "]
                .map(String::from)
                .into();
            metadata.markers = vec![marker(2000, "End"), marker(100, "Intro"), marker(1500, "Outro")];
            metadata.session_name = "Interview".into();
            metadata.applications = vec!["Zoom".into(), "Music".into()];
        })
        .unwrap();
    expected.metadata = RecordingMetadata {
        favorite: true,
        tags: vec!["Żółty".into(), "Mix".into()],
        markers: vec![marker(100, "Intro"), marker(1500, "End"), marker(1500, "Outro")],
        session_name: "Interview".into(),
        applications: vec!["Zoom".into(), "Music".into()],
        edits: None,
    };
    assert_eq!(library.items, [expected.clone()]);
    assert_eq!(Library::load(&paths).items, [expected]);
}

#[test]
fn markers_are_clamped_when_duration_becomes_known() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, id) = legacy_index(dir.path());
    let mut library = Library::load(&paths);
    library.items[0].duration_ms = None;
    library
        .update_metadata(id, |metadata| metadata.markers.push(marker(2000, "End")))
        .unwrap();
    assert_eq!(Library::load(&paths).items[0].metadata.markers, [marker(2000, "End")]);
    library.set_duration(id, 1200);
    assert_eq!(Library::load(&paths).items[0].metadata.markers, [marker(1200, "End")]);
}

#[test]
fn failed_edit_restores_existing_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, id) = legacy_index(dir.path());
    let mut library = Library::load(&paths);
    library.update_metadata(id, |m| m.favorite = true).unwrap();
    let previous = library.items.clone();
    assert!(matches!(
        library.update_metadata(Uuid::new_v4(), |_| panic!("unexpected edit")),
        Err(LibraryError::Missing)
    ));

    // A directory at the destination prevents the final atomic rename.
    let file = paths.data.join("recordings.json");
    let backup = paths.data.join("previous.json");
    fs::rename(&file, &backup).unwrap();
    fs::create_dir(&file).unwrap();
    assert!(matches!(library.update_metadata(id, |m| m.favorite = false), Err(LibraryError::Io(_))));
    assert_eq!(library.items, previous);
    fs::remove_dir(&file).unwrap();
    fs::rename(backup, file).unwrap();
    assert_eq!(Library::load(&paths).items, previous);
}

#[test]
fn metadata_follows_a_rename_and_is_removed_with_the_recording() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, id) = legacy_index(dir.path());
    let mut library = Library::load(&paths);
    fs::write(&library.get(id).unwrap().path, b"audio").unwrap();
    fs::create_dir(&paths.peaks).unwrap();
    library.save_peaks(id, &[(-1.0, 1.0)]);
    let mut other = library.get(id).unwrap().clone();
    other.id = Uuid::new_v4();
    other.path = paths.data.join("other.flac");
    other.metadata.favorite = true;
    library.add(other.clone(), &[]);
    library
        .update_metadata(id, |m| m.markers.push(marker(42, "Cue")))
        .unwrap();
    library.rename(id, "Interview").unwrap();
    let mut library = Library::load(&paths);
    let entry = library.get(id).unwrap();
    assert_eq!(entry.title(), "Interview");
    assert_eq!(entry.metadata.markers, [marker(42, "Cue")]);
    assert!(library.peaks(id).is_some());

    // Simulate external deletion so the test never touches the user's Trash.
    fs::remove_file(&entry.path).unwrap();
    library.trash(id).unwrap();
    let library = Library::load(&paths);
    assert_eq!(library.items, [other]);
    assert!(library.peaks(id).is_none());
}

#[test]
fn deleting_a_session_keeps_takes_and_peaks_searchable() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, id) = legacy_index(dir.path());
    let mut library = Library::load(&paths);
    let entry = library.get(id).unwrap().clone();
    fs::create_dir(&paths.peaks).unwrap();
    fs::write(&entry.path, b"audio").unwrap();
    library.save_peaks(id, &[(-0.2, 0.3)]);
    library
        .retain_session_takes(entry.session_id, "Interview")
        .unwrap();
    let library = Library::load(&paths);
    assert_eq!(library.get(id).unwrap().metadata.session_name, "Interview");
    assert_eq!(library.peaks(id).unwrap(), [(-0.2, 0.3)]);
    assert_eq!(fs::read(entry.path).unwrap(), b"audio");
}
