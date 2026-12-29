//! Recording thread: drains a stereo 48 kHz feed from the engine and
//! encodes it to WAV, FLAC or Ogg Opus. Files stay playable while being
//! written (headers are refreshed every second) and a `.arpart` journal next
//! to the file marks recordings that did not finish.

mod flac;
mod naming;
mod opus_ogg;
mod recover;
mod wav;

use std::fs::File;
use std::io::{self, BufWriter, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ar_engine::{BlockState, BlockTelemetry, SAMPLE_RATE};
use ar_graph::{RecordChannels, RecordFormat};
use rtrb::Consumer;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

pub use naming::{render_name, unique_path};
pub use recover::{Recovered, recover_all, recover_file};

/// One file being written: header refresh, write, finish.
pub(crate) trait Encoder: Send {
    fn write(&mut self, samples: &[f32]) -> io::Result<()>;
    /// Makes the file on disk consistent with the samples written so far.
    fn checkpoint(&mut self) -> io::Result<()>;
    fn finish(self: Box<Self>) -> io::Result<()>;
}

pub(crate) fn downmix(input: &[f32], channels: RecordChannels, out: &mut Vec<f32>) {
    out.clear();
    match channels {
        RecordChannels::Stereo => out.extend_from_slice(input),
        RecordChannels::Mono => out.extend(
            input
                .as_chunks::<2>()
                .0
                .iter()
                .map(|f| f32::midpoint(f[0], f[1])),
        ),
    }
}

/// Written next to a recording while it is in progress.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Journal {
    pub id: Uuid,
    pub session_id: Uuid,
    pub session_name: String,
    #[serde(default)]
    pub applications: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    pub format: RecordFormat,
    pub channels: RecordChannels,
}

pub fn journal_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".arpart");
    PathBuf::from(p)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinishedRecording {
    #[serde(default)]
    pub session_name: String,
    #[serde(default)]
    pub applications: Vec<String>,
    pub id: Uuid,
    pub session_id: Uuid,
    pub path: PathBuf,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    pub duration_ms: u64,
    pub format: RecordFormat,
    pub channels: RecordChannels,
    /// Min/max pairs per 100 ms of the mono mix.
    pub peaks: Vec<(f32, f32)>,
    pub error: Option<String>,
}

pub struct RecorderConfig {
    pub id: Uuid,
    pub session_id: Uuid,
    pub session_name: String,
    pub applications: Vec<String>,
    pub path: PathBuf,
    pub format: RecordFormat,
    pub channels: RecordChannels,
}

pub struct RecorderHandle {
    join: Option<JoinHandle<Option<FinishedRecording>>>,
}

impl RecorderHandle {
    /// Waits for the thread; call after the engine (and its feed) stopped.
    pub fn finish(mut self) -> Option<FinishedRecording> {
        self.join.take().and_then(|j| j.join().ok().flatten())
    }
}

fn open_encoder(file: File, format: RecordFormat, channels: RecordChannels) -> io::Result<Box<dyn Encoder>> {
    let ch = channels.count();
    let w = BufWriter::with_capacity(1 << 16, file);
    Ok(match format {
        RecordFormat::Wav { bits } => Box::new(wav::WavEncoder::new(w, ch, bits)?),
        RecordFormat::Flac { bits } => Box::new(flac::FlacEncoder::new(w, ch, bits)?),
        RecordFormat::Opus { bitrate_kbps } => Box::new(opus_ogg::OpusEncoder::new(w, ch, bitrate_kbps)?),
    })
}

/// Offline encoding to a fresh file. The caller publishes it only after
/// `finish` has checked the exact length and synced the completed file.
pub struct ExportWriter {
    encoder: Box<dyn Encoder>,
    channels: RecordChannels,
    mixed: Vec<f32>,
    remaining: u64,
}

impl ExportWriter {
    pub fn new(file: File, format: RecordFormat, channels: RecordChannels, frames: u64) -> io::Result<Self> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        if frames == 0 {
            return Err(invalid("Select some audio to export."));
        }
        match format {
            RecordFormat::Wav { bits } | RecordFormat::Flac { bits } if !matches!(bits, 16 | 24) => {
                return Err(invalid("Choose 16-bit or 24-bit audio."));
            }
            RecordFormat::Wav { bits } => {
                let bytes_per_frame = u64::from(channels.count()) * u64::from(bits / 8);
                if frames > u64::from(u32::MAX - 36) / bytes_per_frame {
                    return Err(invalid("The selection exceeds the 4 GB WAV limit. Choose FLAC or Opus."));
                }
            }
            RecordFormat::Flac { .. } if frames >= 1 << 36 => {
                return Err(invalid("The selection exceeds the FLAC sample count limit."));
            }
            RecordFormat::Opus { bitrate_kbps } if !(16..=256).contains(&bitrate_kbps) => {
                return Err(invalid("Choose an Opus bitrate between 16 and 256 kbps."));
            }
            _ => {}
        }
        Ok(Self {
            encoder: open_encoder(file, format, channels)?,
            channels,
            mixed: Vec::new(),
            remaining: frames,
        })
    }

    /// Accepts interleaved stereo at 48 kHz, including for a mono export.
    pub fn write(&mut self, stereo: &[f32]) -> io::Result<()> {
        let frames = stereo.len() as u64 / 2;
        if !stereo.len().is_multiple_of(2) || frames > self.remaining {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid export frame count."));
        }
        match self.channels {
            RecordChannels::Stereo => self.encoder.write(stereo)?,
            RecordChannels::Mono => {
                downmix(stereo, self.channels, &mut self.mixed);
                self.encoder.write(&self.mixed)?;
            }
        }
        self.remaining -= frames;
        Ok(())
    }

    pub fn finish(self) -> io::Result<()> {
        if self.remaining != 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Incomplete audio export."));
        }
        self.encoder.finish()
    }
}

fn format_time(frames: u64) -> String {
    let s = frames / u64::from(SAMPLE_RATE);
    format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

fn is_disk_full(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::StorageFull || e.raw_os_error() == Some(28)
}

/// Starts the recorder thread. The file is created immediately; the thread
/// ends when the engine drops the feed's producer.
pub fn start(
    cfg: RecorderConfig,
    mut feed: Consumer<f32>,
    telemetry: Arc<BlockTelemetry>,
) -> io::Result<RecorderHandle> {
    if let Some(parent) = cfg.path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::options().write(true).create_new(true).open(&cfg.path)?;
    let journal = Journal {
        id: cfg.id,
        session_id: cfg.session_id,
        session_name: cfg.session_name.clone(),
        applications: cfg.applications.clone(),
        started_at: OffsetDateTime::now_utc(),
        format: cfg.format,
        channels: cfg.channels,
    };
    std::fs::write(journal_path(&cfg.path), serde_json::to_vec_pretty(&journal).unwrap_or_default())?;
    let mut encoder = open_encoder(file, cfg.format, cfg.channels)?;
    telemetry.set_state(BlockState::Running, None);
    let join = std::thread::Builder::new()
        .name("ar-recorder".into())
        .spawn(move || {
            let mut frames: u64 = 0;
            let mut buf = vec![0.0f32; 4800 * 2];
            let mut mixed = Vec::with_capacity(4800 * 2);
            let mut peaks: Vec<(f32, f32)> = Vec::new();
            let mut peak_acc = (f32::MAX, f32::MIN, 0usize);
            let mut last_checkpoint = Instant::now();
            let mut error: Option<String> = None;
            let mut failed = false;
            loop {
                let available = feed.slots();
                if available == 0 {
                    if feed.is_abandoned() && feed.slots() == 0 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                let n = available.min(buf.len()) & !1;
                if n == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                let Ok(chunk) = feed.read_chunk(n) else {
                    continue;
                };
                let (a, b) = chunk.as_slices();
                buf[..a.len()].copy_from_slice(a);
                buf[a.len()..a.len() + b.len()].copy_from_slice(b);
                chunk.commit_all();
                if failed {
                    continue;
                }
                let data = &buf[..n];
                for f in data.as_chunks::<2>().0 {
                    let m = f32::midpoint(f[0], f[1]);
                    peak_acc.0 = peak_acc.0.min(m);
                    peak_acc.1 = peak_acc.1.max(m);
                    peak_acc.2 += 1;
                    if peak_acc.2 == 4800 {
                        peaks.push((peak_acc.0, peak_acc.1));
                        peak_acc = (f32::MAX, f32::MIN, 0);
                    }
                }
                downmix(data, cfg.channels, &mut mixed);
                let res = encoder.write(&mixed).and_then(|()| {
                    if last_checkpoint.elapsed() >= Duration::from_secs(1) {
                        last_checkpoint = Instant::now();
                        encoder.checkpoint()
                    } else {
                        Ok(())
                    }
                });
                match res {
                    Ok(()) => frames += (n / 2) as u64,
                    Err(e) => {
                        let msg = if is_disk_full(&e) {
                            format!("Disk full. Recording stopped at {}", format_time(frames))
                        } else {
                            format!("Write error: {e}. Recording stopped at {}", format_time(frames))
                        };
                        tracing::error!("{msg}");
                        telemetry.set_state(BlockState::Error, Some(msg.clone()));
                        error = Some(msg);
                        failed = true;
                        let _ = encoder.checkpoint();
                    }
                }
            }
            if peak_acc.2 > 0 {
                peaks.push((peak_acc.0, peak_acc.1));
            }
            if let Err(e) = encoder.finish() {
                tracing::error!("finishing {}: {e}", cfg.path.display());
                error.get_or_insert_with(|| format!("Could not finish file: {e}"));
            }
            let _ = std::fs::remove_file(journal_path(&cfg.path));
            if error.is_none() {
                telemetry.set_state(BlockState::Idle, None);
            }
            Some(FinishedRecording {
                applications: journal.applications,
                session_name: journal.session_name,
                id: cfg.id,
                session_id: cfg.session_id,
                path: cfg.path.clone(),
                started_at: journal.started_at,
                duration_ms: frames * 1000 / u64::from(SAMPLE_RATE),
                format: cfg.format,
                channels: cfg.channels,
                peaks,
                error,
            })
        })?;
    Ok(RecorderHandle { join: Some(join) })
}

/// Seeks to `pos`, writes `bytes` and returns to the end of the file.
pub(crate) fn patch<W: Write + Seek>(w: &mut W, pos: u64, bytes: &[u8]) -> io::Result<()> {
    let end = w.stream_position()?;
    w.seek(io::SeekFrom::Start(pos))?;
    w.write_all(bytes)?;
    w.seek(io::SeekFrom::Start(end))?;
    Ok(())
}
