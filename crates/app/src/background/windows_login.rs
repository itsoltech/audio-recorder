//! Per-user launch at sign-in. Only an explicit toggle changes the Run value.
//! Explorer owns `StartupApproved`, including overrides made in Task Manager.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE, WIN32_ERROR,
};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows_sys::core::PCWSTR;
use windows_sys::w;

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const APPROVED: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const NAME: PCWSTR = w!("dev.audio-recorder.app");
// Windows limits Run command lines to 260 UTF-16 units, plus the REG_SZ terminator.
const CAPACITY: usize = 260 + 1;

fn command(exe: &Path) -> Option<Vec<u16>> {
    let mut line = vec![u16::from(b'"')];
    line.extend(exe.as_os_str().encode_wide());
    line.extend("\" --ar-login\0".encode_utf16());
    (line.len() <= CAPACITY).then_some(line)
}

fn current_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("Could not locate Audio Recorder. {e}"))
}

fn matches_command(exe: &Path, line: &[u16], bytes: u32) -> bool {
    let Some(expected) = command(exe) else { return false };
    bytes as usize == size_of_val(&expected[..]) && line.starts_with(&expected)
}

fn registry_error(code: WIN32_ERROR) -> String {
    format!("Could not access Windows startup settings. {}", io::Error::from_raw_os_error(code as i32))
}

fn found(code: WIN32_ERROR) -> Result<bool, String> {
    match code {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_MORE_DATA | ERROR_UNSUPPORTED_TYPE => Ok(false),
        _ => Err(registry_error(code)),
    }
}

fn disabled(approval: &[u32]) -> bool {
    // The binary format is undocumented. Recognize only known disabled states.
    matches!(approval.first(), Some(3 | 7))
}

fn disabled_by_windows() -> Result<bool, String> {
    let mut approval = [0_u32; 3];
    let mut bytes = size_of_val(&approval) as u32;
    // SAFETY: the names are static wide strings and bytes bounds the writable buffer.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            APPROVED,
            NAME,
            RRF_RT_REG_BINARY,
            null_mut(),
            approval.as_mut_ptr().cast(),
            &raw mut bytes,
        )
    };
    Ok(found(code)? && disabled(&approval[..bytes as usize / size_of::<u32>()]))
}

pub(super) fn status() -> Result<bool, String> {
    let mut line = [0_u16; CAPACITY];
    let mut bytes = size_of_val(&line) as u32;
    // SAFETY: the names are static wide strings and bytes bounds the writable buffer.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ | RRF_NOEXPAND,
            null_mut(),
            line.as_mut_ptr().cast(),
            &raw mut bytes,
        )
    };
    if !found(code)? {
        return Ok(false);
    }
    // A portable installation can move. Only an explicit enable repairs a stale path.
    Ok(matches_command(&current_exe()?, &line, bytes) && !disabled_by_windows()?)
}

pub(super) fn set_enabled(enabled: bool) -> Result<(), String> {
    if !enabled {
        // SAFETY: both names are static wide strings. Delete only our own value.
        return match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) } {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
            code => Err(registry_error(code)),
        };
    }

    let line = command(&current_exe()?).ok_or("Move Audio Recorder to a shorter path to launch it at sign-in.")?;
    // SAFETY: the names and REG_SZ are NUL-terminated. The byte count includes the terminator.
    let code = unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ, line.as_ptr().cast(), size_of_val(&line[..]) as u32)
    };
    if code != ERROR_SUCCESS {
        return Err(registry_error(code));
    }
    // Leave the current command registered so Settings can list and enable it.
    if disabled_by_windows()? {
        return Err("Turn on Audio Recorder in Windows Settings → Apps → Startup.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_the_current_executable_and_keeps_the_flag_outside_the_quotes() {
        let exe = Path::new(r"C:\Żółć & 🎙\Audio Recorder.exe");
        let line = command(exe).unwrap();
        assert_eq!(String::from_utf16(&line).unwrap(), "\"C:\\Żółć & 🎙\\Audio Recorder.exe\" --ar-login\0");
    }

    #[test]
    fn a_moved_executable_or_trailing_data_is_not_the_current_registration() {
        let exe = Path::new(r"C:\Audio Recorder.exe");
        let mut line = command(exe).unwrap();
        let bytes = size_of_val(&line[..]) as u32;
        line.resize(CAPACITY, 0);
        assert!(matches_command(exe, &line, bytes));
        assert!(!matches_command(Path::new(r"D:\Audio Recorder.exe"), &line, bytes));
        assert!(!matches_command(exe, &line, bytes + 2));
        assert!(!matches_command(exe, &line, bytes - 1));
    }

    #[test]
    fn run_limit_counts_utf16_units_including_quotes_and_arguments() {
        let extra = 260 - "\"C:\\🎙.exe\" --ar-login".encode_utf16().count();
        let path = |n| format!(r"C:\{}🎙.exe", "a".repeat(n));
        assert!(command(Path::new(&path(extra))).is_some());
        assert!(command(Path::new(&path(extra + 1))).is_none());
    }

    #[test]
    fn only_known_disabled_states_block_startup() {
        assert!(disabled(&[3, 123, 456]));
        assert!(disabled(&[7, 0, 0]));
        assert!(!disabled(&[2, 0, 0]));
        assert!(!disabled(&[6, 0, 0]));
        assert!(!disabled(&[99, 0, 0]));
        assert!(!disabled(&[]));
    }
}
