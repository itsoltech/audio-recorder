use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use ar_graph::RecordFormat;

use crate::{Journal, journal_path};

#[derive(Debug, Clone)]
pub struct Recovered {
    pub journal: Journal,
    pub path: PathBuf,
    /// Known when the container stores it (WAV, Ogg); FLAC needs decoding.
    pub duration_ms: Option<u64>,
}

/// Repairs every interrupted recording (`*.arpart`) in `folders`.
pub fn recover_all(folders: &[PathBuf]) -> Vec<Recovered> {
    let mut out = Vec::new();
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().is_some_and(|e| e == "arpart") {
                let audio = p.with_extension("");
                match recover_file(&audio) {
                    Ok(Some(r)) => out.push(r),
                    Ok(None) => {}
                    Err(e) => tracing::warn!("recovering {}: {e}", audio.display()),
                }
            }
        }
    }
    out
}

/// Repairs one recording if its journal exists. Removes the journal.
pub fn recover_file(path: &Path) -> io::Result<Option<Recovered>> {
    let jpath = journal_path(path);
    let Ok(bytes) = std::fs::read(&jpath) else {
        return Ok(None);
    };
    let journal: Journal = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if !path.exists() {
        std::fs::remove_file(&jpath)?;
        return Ok(None);
    }
    let duration_ms = match journal.format {
        RecordFormat::Wav { bits } => Some(repair_wav(path, journal.channels.count(), bits)?),
        RecordFormat::Flac { .. } => None,
        RecordFormat::Opus { .. } => repair_ogg(path)?,
    };
    std::fs::remove_file(&jpath)?;
    Ok(Some(Recovered {
        journal,
        path: path.to_path_buf(),
        duration_ms,
    }))
}

fn repair_wav(path: &Path, channels: u16, bits: u16) -> io::Result<u64> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    let len = f.metadata()?.len();
    let block = u64::from(channels) * if bits == 16 { 2 } else { 3 };
    let data = (len.saturating_sub(44) / block) * block;
    let data32 = data.min(u64::from(u32::MAX) - 36) as u32;
    f.set_len(44 + data)?;
    f.seek(SeekFrom::Start(4))?;
    f.write_all(&(36 + data32).to_le_bytes())?;
    f.seek(SeekFrom::Start(40))?;
    f.write_all(&data32.to_le_bytes())?;
    f.sync_all()?;
    Ok(data / block * 1000 / 48_000)
}

/// Truncates to the last complete Ogg page and returns the duration from
/// its granule position.
fn repair_ogg(path: &Path) -> io::Result<Option<u64>> {
    let mut bytes = Vec::new();
    File::open(path)?.read_to_end(&mut bytes)?;
    let mut pos = 0usize;
    let mut valid_end = 0usize;
    let mut last_granule = 0u64;
    let mut pre_skip = 0u64;
    let mut first = true;
    while pos + 27 <= bytes.len() && &bytes[pos..pos + 4] == b"OggS" {
        let nseg = bytes[pos + 26] as usize;
        if pos + 27 + nseg > bytes.len() {
            break;
        }
        let body: usize = bytes[pos + 27..pos + 27 + nseg]
            .iter()
            .map(|b| *b as usize)
            .sum();
        let end = pos + 27 + nseg + body;
        if end > bytes.len() {
            break;
        }
        let granule = u64::from_le_bytes(bytes[pos + 6..pos + 14].try_into().expect("8 bytes"));
        if first {
            let payload = &bytes[pos + 27 + nseg..end];
            if payload.len() >= 12 && &payload[..8] == b"OpusHead" {
                pre_skip = u64::from(u16::from_le_bytes([payload[10], payload[11]]));
            }
            first = false;
        }
        if granule != u64::MAX {
            last_granule = granule;
        }
        valid_end = end;
        pos = end;
    }
    let f = OpenOptions::new().write(true).open(path)?;
    f.set_len(valid_end as u64)?;
    f.sync_all()?;
    Ok(Some(last_granule.saturating_sub(pre_skip) * 1000 / 48_000))
}
