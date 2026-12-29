use std::path::{Path, PathBuf};

use time::OffsetDateTime;
use time::macros::format_description;

/// Expands `{session}`, `{date}` (YYYYMMDD) and `{time}` (HHMM) and removes
/// characters that are not allowed in file names on any supported system.
pub fn render_name(template: &str, session: &str, at: OffsetDateTime) -> String {
    let date = at
        .format(format_description!("[year][month][day]"))
        .unwrap_or_default();
    let time = at
        .format(format_description!("[hour][minute]"))
        .unwrap_or_default();
    let raw = template
        .replace("{session}", session)
        .replace("{date}", &date)
        .replace("{time}", &time);
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let trimmed = cleaned
        .trim_start()
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string();
    // DOS devices remain reserved even with an extension, e.g. NUL.wav.
    if cfg!(windows) && reserved_device(&trimmed) {
        return format!("_{trimmed}");
    }
    if trimmed.is_empty() { "Recording".to_string() } else { trimmed }
}

fn reserved_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|digit| matches!(digit, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
}

#[test]
fn windows_device_names_are_not_recording_files() {
    for name in ["NUL", "aUx", "com1", "LPT³", "Con .demo", "nul.mix"] {
        assert!(reserved_device(name));
        if cfg!(windows) {
            assert_eq!(render_name("{session}", name, OffsetDateTime::UNIX_EPOCH), format!("_{name}"));
        }
    }
    for name in ["Notes", "Conference", "Com10", "LPT_mix", "Sample.nul"] {
        assert!(!reserved_device(name));
    }
}

/// First free path among `name.ext`, `name (2).ext`, `name (3).ext`, …
#[expect(
    clippy::maybe_infinite_iter,
    reason = "a folder holds finitely many files, so a free name turns up"
)]
pub fn unique_path(folder: &Path, name: &str, ext: &str) -> PathBuf {
    let candidate = folder.join(format!("{name}.{ext}"));
    if !candidate.exists() {
        return candidate;
    }
    (2..)
        .map(|n| folder.join(format!("{name} ({n}).{ext}")))
        .find(|p| !p.exists())
        .expect("some free name")
}
