//! Persistent state: application paths, settings, session files and the
//! recordings index.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use ar_graph::{RecordChannels, RecordFormat, Session, SessionId};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

pub mod edits;
mod updates;
pub use updates::{UpdateChecks, UpdateInterval};

pub const APP_NAME: &str = "Audio Recorder";
/// Keep existing data, instance locks and recordings accessible across renames.
const STORAGE_NAME: &str = "audio-recorder";

#[derive(Debug, Clone)]
pub struct Paths {
    pub data: PathBuf,
    pub sessions: PathBuf,
    pub peaks: PathBuf,
    pub logs: PathBuf,
    pub default_recordings: PathBuf,
}

impl Paths {
    pub fn detect() -> Self {
        let dirs = directories::ProjectDirs::from("dev", STORAGE_NAME, STORAGE_NAME);
        let data = dirs
            .as_ref()
            .map_or_else(|| std::env::temp_dir().join(STORAGE_NAME), |d| d.data_dir().to_path_buf());
        let music = directories::UserDirs::new()
            .and_then(|u| {
                u.audio_dir()
                    .map(Path::to_path_buf)
                    .or_else(|| Some(u.home_dir().join("Music")))
            })
            .unwrap_or_else(|| data.join("recordings"));
        let p = Self {
            sessions: data.join("sessions"),
            peaks: data.join("peaks"),
            logs: data.join("logs"),
            default_recordings: music.join(STORAGE_NAME),
            data,
        };
        for d in [&p.data, &p.sessions, &p.peaks, &p.logs] {
            let _ = std::fs::create_dir_all(d);
        }
        p
    }
}

/// Exclusive lock held by the first running instance. Only that instance
/// may repair interrupted recordings, because a second instance would see
/// the first one's recordings in progress as interrupted.
pub fn acquire_instance_lock(paths: &Paths) -> Option<std::fs::File> {
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.data.join("instance.lock"))
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// Writes through a temporary file and a rename, so a crash never leaves a
/// half-written file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // Export destinations may already have an unrelated file named *.tmp.
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or_else(|| Path::new(".")))?;
    tmp.write_all(bytes)?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

// ---------------------------------------------------------------- settings

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}

/// Shape of the connections in the graph editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireStyle {
    /// S-shaped curve.
    #[default]
    Curved,
    /// Right angles with rounded corners.
    Rounded,
    /// Right angles.
    Angled,
    /// A straight line.
    Straight,
}

impl WireStyle {
    pub const ALL: [WireStyle; 4] = [Self::Curved, Self::Rounded, Self::Angled, Self::Straight];

    pub fn label(self) -> &'static str {
        match self {
            Self::Curved => "Curved",
            Self::Rounded => "Rounded",
            Self::Angled => "Angled",
            Self::Straight => "Straight",
        }
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Each switch is an independent user preference"
)]
pub struct Settings {
    pub recordings_folder: PathBuf,
    pub default_format: RecordFormat,
    pub theme: ThemePref,
    /// Modules move in steps of the canvas grid.
    #[serde(default = "yes")]
    pub snap_to_grid: bool,
    #[serde(default)]
    pub wire_style: WireStyle,
    /// Offer to start a session when an app it records starts a call.
    #[serde(default = "yes")]
    pub suggest_recording: bool,
    /// Local preferences are never part of a shared session.
    #[serde(default)]
    pub favorites: BTreeSet<SessionId>,
    #[serde(default)]
    pub quick_sessions: BTreeSet<SessionId>,
    #[serde(default)]
    pub quick_shortcut: bool,
    /// Closing the last window leaves only a menu bar or tray icon.
    /// Login registration itself belongs to the OS, not the settings file.
    #[serde(default)]
    pub run_in_background: bool,
    #[serde(default, deserialize_with = "updates::read")]
    pub update_checks: UpdateChecks,
}

impl Settings {
    fn file(paths: &Paths) -> PathBuf {
        paths.data.join("settings.json")
    }

    pub fn load(paths: &Paths) -> Self {
        std::fs::read(Self::file(paths))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| Settings {
                recordings_folder: paths.default_recordings.clone(),
                default_format: RecordFormat::default(),
                theme: ThemePref::System,
                snap_to_grid: true,
                wire_style: WireStyle::default(),
                suggest_recording: true,
                favorites: BTreeSet::new(),
                quick_sessions: BTreeSet::new(),
                quick_shortcut: false,
                run_in_background: false,
                update_checks: UpdateChecks::default(),
            })
    }

    pub fn save(&self, paths: &Paths) -> io::Result<()> {
        write_atomic(&Self::file(paths), &serde_json::to_vec_pretty(self).map_err(io::Error::other)?)
    }
}

// ---------------------------------------------------------------- sessions

// File pickers can also select audio files. Bound the read before parsing JSON.
const MAX_SESSION_BYTES: u64 = 4 * 1024 * 1024;

fn check_session_size(bytes: u64) -> io::Result<()> {
    if bytes > MAX_SESSION_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Session files must be 4 MiB or smaller"));
    }
    Ok(())
}

fn check_session(session: &Session) -> io::Result<()> {
    if session.schema_version != ar_graph::SCHEMA_VERSION {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Unsupported session format"));
    }
    session
        .validate_for_transfer()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Save the current in-memory graph, even if its automatic save is still pending.
pub fn export_session(session: &Session, path: &Path) -> io::Result<()> {
    check_session(session)?;
    let json = session.to_json().map_err(io::Error::other)?;
    check_session_size(json.len() as u64)?;
    write_atomic(path, json.as_bytes())
}

/// Imported graphs must never reuse the IDs of local sessions or their takes.
pub fn import_session(path: &Path) -> io::Result<Session> {
    let file = std::fs::File::open(path)?;
    check_session_size(file.metadata()?.len())?;
    let mut json = String::new();
    file.take(MAX_SESSION_BYTES + 1).read_to_string(&mut json)?;
    check_session_size(json.len() as u64)?;
    let session = Session::from_json(&json).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    check_session(&session)?;
    let name = session.name.trim();
    Ok(session.duplicate(if name.is_empty() { "Imported session" } else { name }))
}

pub struct SessionStore {
    dir: PathBuf,
}

pub struct LoadedSession {
    pub path: PathBuf,
    pub result: Result<Session, String>,
}

impl SessionStore {
    pub fn new(paths: &Paths) -> Self {
        Self {
            dir: paths.sessions.clone(),
        }
    }

    fn file(&self, id: SessionId) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn load_all(&self) -> Vec<LoadedSession> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return out;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().is_none_or(|x| x != "json") {
                continue;
            }
            let result = std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|s| Session::from_json(&s).map_err(|e| e.to_string()));
            out.push(LoadedSession { path, result });
        }
        out.sort_by(|a, b| match (&a.result, &b.result) {
            (Ok(x), Ok(y)) => x.created_at.cmp(&y.created_at),
            _ => a.path.cmp(&b.path),
        });
        out
    }

    pub fn save(&self, session: &Session) -> io::Result<()> {
        let json = session.to_json().map_err(io::Error::other)?;
        write_atomic(&self.file(session.id), json.as_bytes())
    }

    pub fn delete(&self, id: SessionId) -> io::Result<()> {
        match std::fs::remove_file(self.file(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

// -------------------------------------------------------------- recordings

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingStatus {
    Complete,
    Recovered,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub at_ms: u64,
    pub note: String,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingMetadata {
    pub favorite: bool,
    pub tags: Vec<String>,
    pub markers: Vec<Marker>,
    pub session_name: String,
    pub applications: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "edits::load_optional"
    )]
    pub edits: Option<edits::Timeline>,
}

impl RecordingMetadata {
    fn normalize(&mut self, duration_ms: Option<u64>) {
        // Keep the first spelling and the order in which the user added tags.
        let mut seen = BTreeSet::new();
        self.tags.retain_mut(|tag| {
            let trimmed = tag.trim();
            if trimmed.is_empty() || !seen.insert(trimmed.to_lowercase()) {
                return false;
            }
            if trimmed.len() != tag.len() {
                *tag = trimmed.to_owned();
            }
            true
        });
        if let Some(duration) = duration_ms {
            for marker in &mut self.markers {
                marker.at_ms = marker.at_ms.min(duration);
            }
        }
        self.markers.sort_by_key(|marker| marker.at_ms);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordingEntry {
    pub id: Uuid,
    pub session_id: SessionId,
    pub path: PathBuf,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    pub duration_ms: Option<u64>,
    pub format: RecordFormat,
    pub channels: RecordChannels,
    pub status: RecordingStatus,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub metadata: RecordingMetadata,
}

impl RecordingEntry {
    pub fn title(&self) -> String {
        self.path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    pub fn is_missing(&self) -> bool {
        !self.path.exists()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct IndexFile<'a> {
    schema_version: u32,
    items: Cow<'a, [RecordingEntry]>,
}

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("A file with this name already exists")]
    NameTaken,
    #[error("The file is missing")]
    Missing,
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("Could not move to Trash: {0}")]
    Trash(String),
}

pub struct Library {
    file: PathBuf,
    peaks_dir: PathBuf,
    pub items: Vec<RecordingEntry>,
}

impl Library {
    pub fn load(paths: &Paths) -> Self {
        let file = paths.data.join("recordings.json");
        let items = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<IndexFile>(&b).ok())
            .map(|f| f.items.into_owned())
            .unwrap_or_default();
        Self {
            file,
            peaks_dir: paths.peaks.clone(),
            items,
        }
    }

    pub fn save(&self) {
        if let Err(e) = self.try_save() {
            tracing::error!("saving recordings index: {e}");
        }
    }

    fn try_save(&self) -> io::Result<()> {
        let index = IndexFile {
            schema_version: 1,
            items: Cow::Borrowed(&self.items),
        };
        write_atomic(&self.file, &serde_json::to_vec_pretty(&index).map_err(io::Error::other)?)
    }

    /// Commit an edit to the index atomically, restoring the previous metadata on failure.
    pub fn update_metadata(&mut self, id: Uuid, edit: impl FnOnce(&mut RecordingMetadata)) -> Result<(), LibraryError> {
        let i = self
            .items
            .iter()
            .position(|r| r.id == id)
            .ok_or(LibraryError::Missing)?;
        let entry = &mut self.items[i];
        let mut metadata = entry.metadata.clone();
        edit(&mut metadata);
        if let Some(timeline) = &metadata.edits {
            timeline
                .validate()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        }
        metadata.normalize(entry.duration_ms);
        let previous = std::mem::replace(&mut entry.metadata, metadata);
        if let Err(e) = self.try_save() {
            self.items[i].metadata = previous;
            return Err(e.into());
        }
        Ok(())
    }

    pub fn get(&self, id: Uuid) -> Option<&RecordingEntry> {
        self.items.iter().find(|r| r.id == id)
    }

    fn get_mut(&mut self, id: Uuid) -> Option<&mut RecordingEntry> {
        self.items.iter_mut().find(|r| r.id == id)
    }

    pub fn for_session(&self, id: SessionId) -> Vec<RecordingEntry> {
        let mut v: Vec<RecordingEntry> = self
            .items
            .iter()
            .filter(|r| r.session_id == id)
            .cloned()
            .collect();
        v.sort_by_key(|r| std::cmp::Reverse(r.started_at));
        v
    }

    pub fn add(&mut self, mut entry: RecordingEntry, peaks: &[(f32, f32)]) {
        entry.metadata.normalize(entry.duration_ms);
        if !peaks.is_empty() {
            self.save_peaks(entry.id, peaks);
        }
        self.items.retain(|r| r.id != entry.id);
        self.items.push(entry);
        self.save();
    }

    fn peaks_file(&self, id: Uuid) -> PathBuf {
        self.peaks_dir.join(format!("{id}.bin"))
    }

    pub fn save_peaks(&self, id: Uuid, peaks: &[(f32, f32)]) {
        let mut bytes = Vec::with_capacity(peaks.len() * 8);
        for (lo, hi) in peaks {
            bytes.extend_from_slice(&lo.to_le_bytes());
            bytes.extend_from_slice(&hi.to_le_bytes());
        }
        if let Err(e) = write_atomic(&self.peaks_file(id), &bytes) {
            tracing::warn!("saving peaks: {e}");
        }
    }

    pub fn peaks(&self, id: Uuid) -> Option<Vec<(f32, f32)>> {
        let bytes = std::fs::read(self.peaks_file(id)).ok()?;
        Some(
            bytes
                .as_chunks::<8>()
                .0
                .iter()
                .map(|c| {
                    (
                        f32::from_le_bytes(c[0..4].try_into().expect("4 bytes")),
                        f32::from_le_bytes(c[4..8].try_into().expect("4 bytes")),
                    )
                })
                .collect(),
        )
    }

    pub fn set_duration(&mut self, id: Uuid, duration_ms: u64) {
        if let Some(r) = self.get_mut(id) {
            r.duration_ms = Some(duration_ms);
            r.metadata.normalize(r.duration_ms);
            self.save();
        }
    }

    /// Renames the file on disk (keeping the extension) and the entry.
    pub fn rename(&mut self, id: Uuid, new_title: &str) -> Result<(), LibraryError> {
        let entry = self.get_mut(id).ok_or(LibraryError::Missing)?;
        if !entry.path.exists() {
            return Err(LibraryError::Missing);
        }
        let name = ar_recorder::render_name(new_title, "", OffsetDateTime::now_utc());
        let ext = entry
            .path
            .extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_default();
        let target = entry.path.with_file_name(format!("{name}.{ext}"));
        if target == entry.path {
            return Ok(());
        }
        if target.exists() {
            return Err(LibraryError::NameTaken);
        }
        std::fs::rename(&entry.path, &target)?;
        entry.path = target;
        self.save();
        Ok(())
    }

    /// Moves the file to the system Trash and removes the entry.
    pub fn trash(&mut self, id: Uuid) -> Result<(), LibraryError> {
        if let Some(entry) = self.get(id)
            && entry.path.exists()
        {
            trash::delete(&entry.path).map_err(|e| LibraryError::Trash(e.to_string()))?;
        }
        let _ = std::fs::remove_file(self.peaks_file(id));
        self.items.retain(|r| r.id != id);
        self.save();
        Ok(())
    }

    /// Keep a searchable name for each take when its session is deleted,
    /// including recordings from indexes predating the library window.
    pub fn retain_session_takes(&mut self, session: SessionId, name: &str) -> io::Result<()> {
        let mut previous = Vec::new();
        for (i, entry) in self.items.iter_mut().enumerate() {
            if entry.session_id == session && entry.metadata.session_name != name {
                previous.push((i, std::mem::replace(&mut entry.metadata.session_name, name.to_owned())));
            }
        }
        if !previous.is_empty()
            && let Err(error) = self.try_save()
        {
            for (i, old) in previous {
                self.items[i].metadata.session_name = old;
            }
            return Err(error);
        }
        Ok(())
    }

    /// Folders that may contain recordings, for crash recovery.
    pub fn folders(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = self
            .items
            .iter()
            .filter_map(|r| r.path.parent().map(Path::to_path_buf))
            .collect();
        v.sort();
        v.dedup();
        v
    }
}
