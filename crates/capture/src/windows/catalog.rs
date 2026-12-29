//! WASAPI loopback follows a process tree. Save the executable name in the
//! session and choose a live root each time capture opens.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use ar_graph::AppRef;
use wasapi::{DeviceEnumerator, Direction, SessionState};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, RPC_E_CHANGED_MODE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetShellWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowThreadProcessId,
    IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, Owned};

use crate::{AppInfo, CaptureError, Result};

#[derive(Default, Clone, Copy)]
struct Activity {
    playing: bool,
    using_mic: bool,
}

impl Activity {
    fn include(&mut self, other: Self) {
        self.playing |= other.playing;
        self.using_mic |= other.using_mic;
    }
}

#[derive(Default)]
struct Process {
    parent: u32,
    exe: String,
    visible: bool,
    activity: Activity,
}

type Processes = HashMap<u32, Process>;

struct Target {
    pid: u32,
    activity: Activity,
}

// The shell launches unrelated apps. Never treat it as their audio root.
// Exclude the recorder itself and other instances such as editor windows.
fn exclude_hosts(processes: &mut Processes, own: u32, shell: u32) {
    processes.remove(&shell);
    if let Some(own) = processes.remove(&own) {
        let exe = own.exe.to_lowercase();
        processes.retain(|_, p| p.exe.to_lowercase() != exe);
    }
}

/// A hidden audio helper can have a different executable (e.g. `WebView2`).
/// Stop at the first windowed app, but follow same-executable parents to
/// include sibling processes and any helpers spawned after capture starts.
fn root(processes: &Processes, mut pid: u32, started: impl Fn(u32) -> Option<u64>) -> u32 {
    let mut root = pid;
    let mut windowed = processes[&pid].visible;
    for _ in 0..16 {
        let parent = processes[&pid].parent;
        let Some(p) = processes.get(&parent) else { break };
        let same_exe = p.exe.to_lowercase() == processes[&root].exe.to_lowercase();
        if windowed && !same_exe {
            break;
        }
        // Toolhelp keeps the creator's PID even after it exits. A recycled
        // PID could otherwise attach capture to a completely unrelated app.
        if !matches!((started(parent), started(pid)), (Some(a), Some(b)) if a <= b) {
            break;
        }
        if p.visible || same_exe {
            root = parent;
            windowed |= p.visible;
        }
        pid = parent;
    }
    root
}

fn targets(processes: &Processes, started: impl Fn(u32) -> Option<u64>) -> BTreeMap<String, Target> {
    let mut roots = HashMap::<u32, Activity>::new();
    for (&pid, p) in processes {
        if p.visible || p.activity.playing || p.activity.using_mic {
            let pid = root(processes, pid, &started);
            roots.entry(pid).or_default().include(p.activity);
        }
    }

    // Independent instances share one picker entry. Capture the one playing
    // audio first, then a mic user, then a windowed one. Break ties stably.
    let rank = |pid| {
        let activity = roots[&pid];
        (activity.playing, activity.using_mic, processes[&pid].visible, Reverse(pid))
    };
    let mut apps = BTreeMap::new();
    for (&pid, &activity) in &roots {
        let key = processes[&pid].exe.to_lowercase();
        let target = apps.entry(key).or_insert(Target { pid, activity });
        if rank(pid) > rank(target.pid) {
            target.pid = pid;
        }
        target.activity.include(activity);
    }
    apps
}

pub(super) fn list_apps() -> Vec<AppInfo> {
    let Ok(processes) = snapshot() else { return Vec::new() };
    let mut apps = Vec::new();
    for (key, target) in targets(&processes, started_at) {
        let exe = &processes[&target.pid].exe;
        let name = std::path::Path::new(exe)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(exe);
        apps.push(AppInfo {
            app: AppRef {
                display_name: name.to_owned(),
                bundle_id: None,
                executable: Some(key),
            },
            icon_png: None,
            playing: target.activity.playing,
            using_mic: target.activity.using_mic,
        });
    }
    apps.sort_by_key(|app| !app.playing);
    apps
}

pub(super) fn resolve(app: &AppRef) -> Result<u32> {
    let missing = || CaptureError::NotRunning(app.display_name.clone());
    let key = app.executable.as_ref().ok_or_else(missing)?.to_lowercase();
    targets(&snapshot()?, started_at)
        .get(&key)
        .map(|target| target.pid)
        .ok_or_else(missing)
}

fn started_at(pid: u32) -> Option<u64> {
    let mut created = FILETIME::default();
    // SAFETY: OpenProcess returns an owned handle. All four outputs point
    // to separate writable FILETIMEs for the duration of GetProcessTimes.
    unsafe {
        let process = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        GetProcessTimes(
            *process,
            &raw mut created,
            &mut FILETIME::default(),
            &mut FILETIME::default(),
            &mut FILETIME::default(),
        )
        .ok()?;
    }
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn snapshot() -> Result<Processes> {
    let _op = crate::watch::op("listing Windows applications");
    let mut processes = Processes::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: The snapshot is owned here and entry is correctly sized and
    // writable for each call. The Win32 iterator ends with ERROR_NO_MORE_FILES.
    unsafe {
        let handle = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(|e| CaptureError::Other(e.to_string()))?;
        let handle = Owned::new(handle);
        let mut next = Process32FirstW(*handle, &raw mut entry);
        while next.is_ok() {
            let name = entry.szExeFile.split(|&c| c == 0).next().unwrap_or_default();
            if entry.th32ProcessID != 0 && !name.is_empty() {
                processes.insert(
                    entry.th32ProcessID,
                    Process {
                        parent: entry.th32ParentProcessID,
                        exe: String::from_utf16_lossy(name),
                        ..Process::default()
                    },
                );
            }
            next = Process32NextW(*handle, &raw mut entry);
        }
    }
    let mut shell = 0;
    // SAFETY: The shell HWND is borrowed and the PID output is writable.
    unsafe { GetWindowThreadProcessId(GetShellWindow(), Some(&raw mut shell)) };
    exclude_hosts(&mut processes, std::process::id(), shell);
    // SAFETY: EnumWindows calls mark_window synchronously. The map is alive
    // and exclusively available to the callback until enumeration returns.
    unsafe {
        let _ = EnumWindows(Some(mark_window), LPARAM((&raw mut processes) as isize));
    }
    let com = wasapi::initialize_mta();
    if com.is_ok() || com == RPC_E_CHANGED_MODE {
        mark_sessions(&mut processes);
    }
    if com.is_ok() {
        wasapi::deinitialize();
    }
    Ok(processes)
}

unsafe extern "system" fn mark_window(hwnd: HWND, data: LPARAM) -> BOOL {
    let mut pid = 0;
    // SAFETY: EnumWindows supplies the HWND and the pointer to the map from
    // snapshot. Skip our own windows before querying their captions, which
    // could otherwise send a synchronous message to the UI thread.
    unsafe {
        let processes = &mut *(data.0 as *mut Processes);
        GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
        if let Some(p) = processes.get_mut(&pid)
            && IsWindowVisible(hwnd).as_bool()
            && GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
            && GetWindowTextLengthW(hwnd) > 0
        {
            p.visible = true;
        }
    }
    BOOL(1)
}

/// Calls and media can use different endpoints. A disappearing endpoint or
/// session shouldn't keep the remaining applications out of the picker.
fn mark_sessions(processes: &mut Processes) {
    let Ok(enumerator) = DeviceEnumerator::new() else { return };
    for direction in [Direction::Render, Direction::Capture] {
        let Ok(devices) = enumerator.get_device_collection(&direction) else { continue };
        for i in 0..devices.get_nbr_devices().unwrap_or_default() {
            let Ok(sessions) = devices
                .get_device_at_index(i)
                .and_then(|d| d.get_iaudiosessionmanager())
                .and_then(|m| m.get_audiosessionenumerator())
            else {
                continue;
            };
            for j in 0..sessions.get_count().unwrap_or_default() {
                let Ok(session) = sessions.get_session(j) else { continue };
                if matches!(session.get_state(), Ok(SessionState::Active))
                    && let Ok(pid) = session.get_process_id()
                    && let Some(p) = processes.get_mut(&pid)
                {
                    match direction {
                        Direction::Render => p.activity.playing = true,
                        Direction::Capture => p.activity.using_mic = true,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(parent: u32, exe: &str, visible: bool) -> Process {
        Process {
            parent,
            exe: exe.into(),
            visible,
            ..Process::default()
        }
    }

    #[test]
    fn helpers_share_the_windowed_app_root_without_selecting_its_launcher() {
        let mut processes = Processes::from([
            (1, process(0, "Launcher.exe", true)),
            (2, process(1, "Meeting.exe", true)),
            (3, process(2, "WebView.exe", false)),
            (4, process(3, "WebView.exe", false)),
            (5, process(2, "MicHelper.exe", false)),
            (6, process(0, "Background.exe", false)),
        ]);
        processes.get_mut(&4).unwrap().activity.playing = true;
        processes.get_mut(&5).unwrap().activity.using_mic = true;

        let apps = targets(&processes, |pid| Some(u64::from(pid)));
        assert_eq!(apps.len(), 2);
        assert_eq!(apps["meeting.exe"].pid, 2);
        assert!(apps["meeting.exe"].activity.playing);
        assert!(apps["meeting.exe"].activity.using_mic);
        assert!(!apps["launcher.exe"].activity.playing);
    }

    #[test]
    fn active_tree_beats_another_instance_of_the_same_executable() {
        let mut processes = Processes::from([
            (1, process(0, "Browser.EXE", true)),
            (2, process(0, "browser.exe", false)),
            (3, process(2, "BROWSER.exe", false)),
        ]);
        processes.get_mut(&1).unwrap().activity.using_mic = true;
        processes.get_mut(&3).unwrap().activity.playing = true;

        let apps = targets(&processes, |pid| Some(u64::from(pid)));
        assert_eq!(apps.len(), 1);
        assert_eq!(apps["browser.exe"].pid, 2);
        assert!(apps["browser.exe"].activity.playing);
        assert!(apps["browser.exe"].activity.using_mic);
    }

    #[test]
    fn a_reused_parent_pid_cannot_claim_an_older_audio_session() {
        let mut processes = Processes::from([
            (1, process(2, "Player.exe", false)),
            (2, process(0, "Unrelated.exe", true)),
        ]);
        processes.get_mut(&1).unwrap().activity.playing = true;

        let apps = targets(&processes, |pid| Some(u64::from(pid)));
        assert_eq!(apps["player.exe"].pid, 1);
        assert!(!apps["unrelated.exe"].activity.playing);
    }

    #[test]
    fn exclude_shell_and_recorder_even_when_playing() {
        let mut processes = Processes::from([
            (1, process(0, "Explorer.exe", true)),
            (2, process(1, "Recorder.exe", true)),
            (3, process(2, "RECORDER.EXE", true)),
            (4, process(1, "Radio.exe", false)),
        ]);
        for p in processes.values_mut() {
            p.activity.playing = true;
        }
        exclude_hosts(&mut processes, 2, 1);
        let apps = targets(&processes, |pid| Some(u64::from(pid)));
        assert_eq!(apps.len(), 1);
        assert_eq!(apps["radio.exe"].pid, 4);
    }
}
