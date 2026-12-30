//! A hidden top-level window on GPUI's message loop survives the last
//! Sessions window and receives Explorer's `TaskbarCreated` broadcast.

use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::rc::{Rc, Weak};

use async_channel::Sender;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_NAME_NATIVE, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETFOCUS, NIM_SETVERSION,
    NIN_SELECT, NINF_KEY, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{PCWSTR, w};

const CLASS: PCWSTR = w!("AudioRecorder.Tray.v1");
const ICON: u32 = 1;
const NOTIFY: u32 = WM_APP + 1;
const ACTIVATE: u32 = WM_APP + 2;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

pub(super) enum Event {
    Open,
    Library,
    Quit,
    Lost,
}

pub(super) struct Tray(Rc<Window>);

struct Window {
    hwnd: Cell<HWND>,
    icon: HICON,
    taskbar_created: u32,
    sender: Sender<Event>,
    counts: Cell<(usize, usize, usize)>,
    update_available: Cell<bool>,
}

// TrackPopupMenu pumps nested messages. Hold an Rc for each callback,
// never a borrow of the slot or a pointer into GPUI's globals.
thread_local! {
    static ACTIVE: RefCell<Weak<Window>> = const { RefCell::new(Weak::new()) };
}

fn active() -> Option<Rc<Window>> {
    ACTIVE.try_with(|slot| slot.borrow().upgrade()).ok().flatten()
}

pub(super) fn install(sender: Sender<Event>) -> Result<Tray, String> {
    if active().is_some() {
        return Err("The tray icon is already installed.".into());
    }
    // SAFETY: the class, callback and shared icon resource belong to
    // the executable. No parent, window data or visible style is needed.
    unsafe {
        let instance = GetModuleHandleW(null());
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        if instance.is_null() || taskbar_created == 0 {
            return Err("Could not initialize the system tray.".into());
        }
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(window_proc),
            ..WNDCLASSW::default()
        };
        if RegisterClassW(&raw const class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let icon = LoadImageW(
            instance,
            ICON as PCWSTR,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        );
        if icon.is_null() {
            return Err("Could not load the Audio Recorder icon.".into());
        }
        let none = null_mut();
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, null(), WS_POPUP, 0, 0, 0, 0, none, none, instance, null());
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let window = Rc::new(Window {
            hwnd: Cell::new(hwnd),
            icon,
            taskbar_created,
            sender,
            counts: Cell::default(),
            update_available: Cell::default(),
        });
        if !window.notify(NIM_ADD) {
            return Err("Could not add Audio Recorder to the system tray.".into());
        }
        ACTIVE.with(|slot| slot.replace(Rc::downgrade(&window)));
        Ok(Tray(window))
    }
}

fn status((running, paused, saving): (usize, usize, usize)) -> String {
    let active = running.saturating_sub(paused);
    let mut parts = Vec::new();
    // A session can be monitoring audio without writing a recording.
    for (count, label) in [(active, "Running"), (paused, "Paused"), (saving, "Saving")] {
        if count > 0 {
            parts.push(format!("{label} ({count})"));
        }
    }
    if parts.is_empty() { "No active sessions".into() } else { parts.join(" · ") }
}

impl Tray {
    pub(super) fn update(&self, running: usize, paused: usize, saving: usize, available: bool) {
        let counts = (running, paused, saving);
        let changed = self.0.update_available.replace(available) != available;
        if self.0.counts.replace(counts) != counts || changed {
            self.0.refresh();
        }
    }
}

impl Window {
    fn notify(&self, action: u32) -> bool {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd.get(),
            uID: ICON,
            ..NOTIFYICONDATAW::default()
        };
        if matches!(action, NIM_ADD | NIM_MODIFY) {
            data.uFlags = NIF_TIP | NIF_SHOWTIP;
            if action == NIM_ADD {
                data.uFlags |= NIF_ICON | NIF_MESSAGE;
                data.hIcon = self.icon;
                data.uCallbackMessage = NOTIFY;
            }
            let suffix = if self.update_available.get() { " · Update available" } else { "" };
            let tip = format!("Audio Recorder — {}{suffix}", status(self.counts.get()));
            let mut buffer = [0; 128];
            for (slot, unit) in buffer[..127].iter_mut().zip(tip.encode_utf16()) {
                *slot = unit;
            }
            data.szTip = buffer;
        }
        // SAFETY: the Shell copies this initialized structure, including
        // the null-terminated tooltip. Set the version on every fresh add.
        unsafe {
            if Shell_NotifyIconW(action, &raw const data) == 0 {
                return false;
            }
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            action != NIM_ADD || Shell_NotifyIconW(NIM_SETVERSION, &raw const data) != 0
        }
    }

    fn refresh(&self) {
        // Explorer can broadcast TaskbarCreated with an existing icon,
        // or disappear between a status update and its next broadcast.
        if !self.notify(NIM_MODIFY) && !self.notify(NIM_ADD) {
            let _ = self.sender.try_send(Event::Lost);
        }
    }

    fn menu(&self, position: WPARAM) -> Option<Event> {
        let hwnd = self.hwnd.get();
        let mut point = POINT {
            x: i32::from(position as i16),
            y: i32::from((position >> 16) as i16),
        };
        let label: Vec<_> = status(self.counts.get()).encode_utf16().chain([0]).collect();
        // SAFETY: the menu belongs to this callback. The strings and
        // owner live until tracking returns, including nested dispatch.
        let command = unsafe {
            if point.x == -1 && point.y == -1 {
                GetCursorPos(&raw mut point);
            }
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return Some(Event::Lost);
            }
            let open = if self.update_available.get() {
                w!("Show Sessions — Update available")
            } else {
                w!("Show Sessions")
            };
            let items = [
                (MF_GRAYED, 0, label.as_ptr()),
                (MF_SEPARATOR, 0, null()),
                (MF_STRING, 1, open),
                (MF_STRING, 2, w!("Recordings")),
                (MF_SEPARATOR, 0, null()),
                (MF_STRING, 3, w!("Quit")),
            ];
            for (flags, id, text) in items {
                if AppendMenuW(menu, flags, id, text) == 0 {
                    DestroyMenu(menu);
                    return Some(Event::Lost);
                }
            }
            SetForegroundWindow(hwnd);
            let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
            let choice = TrackPopupMenu(menu, flags, point.x, point.y, 0, hwnd, null());
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            choice
        };
        match command {
            1 => Some(Event::Open),
            2 => Some(Event::Library),
            3 => Some(Event::Quit),
            _ => {
                self.notify(NIM_SETFOCUS);
                None
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if !self.hwnd.get().is_null() {
            self.notify(NIM_DELETE);
            // SAFETY: the last Rc drops on the creating thread. Its
            // weak reference cannot upgrade during DestroyWindow.
            unsafe { DestroyWindow(self.hwnd.get()) };
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, key: WPARAM, data: LPARAM) -> LRESULT {
    if let Some(window) = active().filter(|window| window.hwnd.get() == hwnd) {
        match message {
            ACTIVATE => return isize::from(window.sender.try_send(Event::Open).is_ok()),
            NOTIFY if (data as u32 >> 16) == ICON => {
                // Version 4 sends a selection in addition to raw mouse events.
                let event = match data as u32 & 0xffff {
                    NIN_SELECT | NIN_KEYSELECT => Some(Event::Open),
                    WM_CONTEXTMENU => window.menu(key),
                    _ => None,
                };
                if let Some(event) = event {
                    let _ = window.sender.try_send(event);
                }
                return 0;
            }
            m if m == window.taskbar_created => {
                window.refresh();
                return 0;
            }
            WM_CLOSE => return 0,
            WM_DESTROY => {
                window.notify(NIM_DELETE);
                window.hwnd.set(null_mut());
                let _ = window.sender.try_send(Event::Lost);
            }
            _ => {}
        }
    }
    // SAFETY: forward the original message, including during creation.
    unsafe { DefWindowProcW(hwnd, message, key, data) }
}

fn image(process: HANDLE) -> Option<Vec<u16>> {
    let mut path = vec![0; 32768];
    let mut len = path.len() as u32;
    // SAFETY: the process has query access and len is the capacity in WCHARs.
    if unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_NATIVE, path.as_mut_ptr(), &raw mut len) } == 0 {
        return None;
    }
    path.truncate(len as usize);
    Some(path)
}

/// Only forward to the same executable and wait for confirmation that
/// the existing recorder actually accepted the request.
pub(super) fn activate_existing() -> bool {
    // SAFETY: query only the window owner, close our process handle,
    // and send a bounded, pointer-free request to the matching class.
    unsafe {
        let Some(ours) = image(GetCurrentProcess()) else { return false };
        let mut hwnd = null_mut();
        loop {
            hwnd = FindWindowExW(null_mut(), hwnd, CLASS, null());
            if hwnd.is_null() {
                return false;
            }
            let mut pid = 0;
            if GetWindowThreadProcessId(hwnd, &raw mut pid) == 0 || pid == std::process::id() {
                continue;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                continue;
            }
            let matches = image(process).as_ref() == Some(&ours);
            CloseHandle(process);
            if matches {
                AllowSetForegroundWindow(pid);
                let mut accepted = 0;
                let flags = SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT;
                return SendMessageTimeoutW(hwnd, ACTIVATE, 0, 0, flags, 1500, &raw mut accepted) != 0 && accepted == 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_counts_paused_sessions_only_once() {
        assert_eq!(status((0, 0, 0)), "No active sessions");
        assert_eq!(status((1, 0, 0)), "Running (1)");
        assert_eq!(status((2, 2, 0)), "Paused (2)");
        assert_eq!(status((0, 0, 1)), "Saving (1)");
        assert_eq!(status((5, 2, 1)), "Running (3) · Paused (2) · Saving (1)");
    }
}
