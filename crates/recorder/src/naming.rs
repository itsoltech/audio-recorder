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
    let trimmed = cleaned.trim().trim_end_matches('.').to_string();
    if trimmed.is_empty() {
        "Recording".to_string()
    } else {
        trimmed
    }
}

/// First free path among `name.ext`, `name (2).ext`, `name (3).ext`, …
#[expect(clippy::maybe_infinite_iter, reason = "a folder holds finitely many files, so a free name turns up")]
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
