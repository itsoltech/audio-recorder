//! The isolated take editor mounts one native editor on its GPUI thread.
//! Only its viewport changes. The plug-in keeps the same child HWND until
//! Mounted detaches the view, even if GPUI destroys its window first.
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::rc::{Rc, Weak};

use gpui_kit::{Bounds, Pixels, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use vst3_host::WindowHandle;
use windows_sys::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BLACK_BRUSH, GetMonitorInfoW, GetStockObject, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Controls::SetScrollInfo;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

const POPUP: u32 = WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_CLIPCHILDREN;
const CHILD: u32 = WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN;
const POSITION: u32 = SWP_NOZORDER | SWP_NOACTIVATE;

#[derive(Default, Clone, Copy)]
pub struct Signals {
    pub redock: bool,
    pub toggle: bool,
}

pub struct Dock(Rc<Surface>);

#[derive(Default)]
struct Surface {
    host: Cell<HWND>,
    inline: HWND,
    popup: HWND,
    parent: HWND,
    hook: HHOOK,
    added_clip: bool,
    floating: Cell<bool>,
    size: Cell<(i32, i32)>,
    frame: Cell<[i32; 4]>,
    positioning: Cell<bool>,
    space_down: Cell<bool>,
    signals: Cell<Signals>,
}

// Native calls can reenter both GPUI and plug-in code. Upgrade for the
// duration of each callback, keeping Rust pointers out of window data.
thread_local! {
    static MOUNTED: RefCell<Weak<Surface>> = const { RefCell::new(Weak::new()) };
}

fn mounted() -> Option<Rc<Surface>> {
    MOUNTED.try_with(|slot| slot.borrow().upgrade()).ok().flatten()
}

impl Dock {
    pub fn new(window: &Window, bounds: Bounds<Pixels>, title: &str, size: (i32, i32)) -> Result<Self, String> {
        let handle = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
        let RawWindowHandle::Win32(raw) = handle.as_raw() else {
            return Err("The editor requires a Win32 window.".into());
        };
        let host = raw.hwnd.get() as HWND;
        if size.0 <= 0 || size.1 <= 0 || mounted().is_some() {
            return Err("Cannot attach the plug-in editor.".into());
        }
        let mut surface = Surface::default();
        surface.size.set(size);
        let title: Vec<_> = title.encode_utf16().chain([0]).collect();
        // SAFETY: GPUI lends the host on its owning thread. The class uses
        // process-lifetime resources. CreateWindowExW copies its title.
        unsafe {
            let thread = GetCurrentThreadId();
            if GetWindowThreadProcessId(host, null_mut()) != thread {
                return Err("Plug-in editors require the window thread.".into());
            }
            surface.host.set(host);
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: GetWindowLongPtrW(host, GWLP_HINSTANCE) as _,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: GetStockObject(BLACK_BRUSH),
                lpszClassName: w!("AudioRecorder.VstDock"),
                ..WNDCLASSW::default()
            };
            if RegisterClassW(&raw const class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let create = |owner, style, text| {
                let hwnd = CreateWindowExW(
                    0,
                    class.lpszClassName,
                    text,
                    style,
                    0,
                    0,
                    0,
                    0,
                    owner,
                    null_mut(),
                    class.hInstance,
                    null(),
                );
                if hwnd.is_null() { Err(std::io::Error::last_os_error().to_string()) } else { Ok(hwnd) }
            };
            // Leave the popup unowned so it can also shelter the plug-in
            // during destruction of the GPUI host.
            surface.popup = create(null_mut(), POPUP, title.as_ptr())?;
            surface.inline = create(host, CHILD, null())?;
            surface.parent = create(surface.inline, CHILD | WS_VISIBLE, null())?;
            surface.hook = SetWindowsHookExW(WH_GETMESSAGE, Some(key_hook), null_mut(), thread);
            if surface.hook.is_null() || SetWindowSubclass(host, Some(host_proc), 1, 0) == 0 {
                return Err("Cannot monitor the plug-in editor window.".into());
            }
            let style = GetWindowLongW(host, GWL_STYLE) as u32;
            if style & WS_CLIPCHILDREN == 0 {
                SetWindowLongW(host, GWL_STYLE, (style | WS_CLIPCHILDREN) as i32);
                surface.added_clip = true;
            }
        }
        let dock = Self(Rc::new(surface));
        MOUNTED.with(|slot| slot.replace(Rc::downgrade(&dock.0)));
        dock.layout(bounds);
        dock.0.position();
        Ok(dock)
    }

    pub fn parent(&self) -> WindowHandle {
        // SAFETY: Mounted closes the editor before dropping its parent.
        unsafe { WindowHandle::from_hwnd(self.0.parent) }
    }

    pub fn scale_factor(&self) -> f32 {
        dpi(self.0.viewport()) as f32 / USER_DEFAULT_SCREEN_DPI as f32
    }

    pub fn resize(&self, size: (i32, i32)) {
        if size.0 <= 0 || size.1 <= 0 || self.0.size.replace(size) == size {
            return;
        }
        if self.0.floating.get() {
            self.0.fit_popup(false);
        }
        self.0.position();
    }

    pub fn layout(&self, bounds: Bounds<Pixels>) {
        let surface = &self.0;
        let host = surface.host.get();
        if host.is_null() {
            return;
        }
        // GPUI reports logical client coordinates. VST3 on Windows already
        // reports physical pixels, so only convert the placeholder.
        let bounds = bounds.to_device_pixels(dpi(host) as f32 / USER_DEFAULT_SCREEN_DPI as f32);
        let (x, y) = (bounds.origin.x.0, bounds.origin.y.0);
        let (width, height) = client_size(host);
        let left = x.max(0);
        let top = y.max(0);
        let w = x.saturating_add(bounds.size.width.0).clamp(0, width) - left;
        let h = y.saturating_add(bounds.size.height.0).clamp(0, height) - top;
        let frame = [left, top, w, h];
        if surface.frame.replace(frame) != frame && !surface.floating.get() {
            surface.apply_frame();
        }
    }

    pub fn floating(&self, enable: bool) {
        let surface = &self.0;
        if surface.host.get().is_null() || surface.floating.get() == enable {
            return;
        }
        surface.release_focus();
        let target = if enable { surface.popup } else { surface.inline };
        // SAFETY: Both viewports and the stable VST parent belong to this
        // thread. Moving a child between them preserves the child style.
        unsafe {
            if enable {
                surface.fit_popup(true);
            }
            ShowWindow(surface.parent, SW_HIDE);
            if SetParent(surface.parent, target).is_null() {
                ShowWindow(surface.parent, SW_SHOWNA);
                surface.set_redock(enable);
                return;
            }
            surface.floating.set(enable);
            surface.set_redock(false);
            ShowWindow(if enable { surface.inline } else { surface.popup }, SW_HIDE);
            surface.position();
            ShowWindow(surface.parent, SW_SHOWNA);
            if enable {
                ShowWindow(surface.popup, SW_SHOW);
            } else {
                surface.apply_frame();
                SetActiveWindow(surface.host.get());
                SetFocus(surface.host.get());
            }
        }
    }

    pub fn signals(&self) -> Signals {
        self.0.signals.take()
    }
}

fn dpi(window: HWND) -> u32 {
    // SAFETY: This queries the OS without taking ownership of the window.
    match unsafe { GetDpiForWindow(window) } {
        0 => USER_DEFAULT_SCREEN_DPI,
        dpi => dpi,
    }
}

fn client_size(window: HWND) -> (i32, i32) {
    let mut rect = RECT::default();
    // SAFETY: The output rectangle is valid until the call returns.
    unsafe { GetClientRect(window, &raw mut rect) };
    (rect.right, rect.bottom)
}

impl Surface {
    fn apply_frame(&self) {
        let [left, top, width, height] = self.frame.get();
        // SAFETY: The host subclass clears host before its children go away.
        unsafe {
            if width <= 0 || height <= 0 {
                self.release_focus();
                ShowWindow(self.inline, SW_HIDE);
            } else {
                SetWindowPos(self.inline, null_mut(), left, top, width, height, POSITION | SWP_SHOWWINDOW);
            }
        }
    }

    fn viewport(&self) -> HWND {
        if self.floating.get() { self.popup } else { self.inline }
    }

    fn set_redock(&self, redock: bool) {
        self.signals.set(Signals {
            redock,
            ..self.signals.get()
        });
    }

    fn contains(&self, window: HWND) -> bool {
        let view = self.viewport();
        // SAFETY: Queries only the current thread's native window hierarchy.
        unsafe { IsWindowVisible(view) != 0 && (view == window || IsChild(view, window) != 0) }
    }

    fn release_focus(&self) {
        self.space_down.set(false);
        // SAFETY: These calls affect only focus in the current UI thread.
        unsafe {
            if self.contains(GetFocus()) {
                SetFocus(self.host.get());
            }
        }
    }

    fn fit_popup(&self, opening: bool) {
        let anchor = if opening { self.host.get() } else { self.popup };
        let (width, height) = self.size.get();
        let mut rect = RECT::default();
        let mut origin = RECT::default();
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..MONITORINFO::default()
        };
        // SAFETY: All buffers are stack owned, the anchor and popup are live.
        unsafe {
            if GetWindowRect(anchor, &raw mut origin) == 0
                || GetMonitorInfoW(MonitorFromWindow(anchor, MONITOR_DEFAULTTONEAREST), &raw mut monitor) == 0
                || AdjustWindowRectExForDpi(&raw mut rect, POPUP, 0, 0, dpi(anchor)) == 0
            {
                return;
            }
            let area = monitor.rcWork;
            let w = width
                .saturating_add(rect.right - rect.left)
                .min(area.right - area.left);
            let h = height
                .saturating_add(rect.bottom - rect.top)
                .min(area.bottom - area.top);
            let mut x = origin.left;
            let mut y = origin.top;
            if opening {
                x += (origin.right - origin.left - w) / 2;
                y += (origin.bottom - origin.top - h) / 2;
            }
            x = x.clamp(area.left, area.right - w);
            y = y.clamp(area.top, area.bottom - h);
            SetWindowPos(self.popup, null_mut(), x, y, w, h, POSITION);
        }
    }

    // Native bars stay draggable even when plug-ins consume wheel input.
    // SetScrollInfo may synchronously send WM_SIZE when a bar appears.
    fn position(&self) {
        if self.positioning.replace(true) {
            return;
        }
        let view = self.viewport();
        let (width, height) = self.size.get();
        let (mut w, mut h) = client_size(view);
        // SAFETY: The active viewport and editor parent belong to this dock.
        unsafe {
            let dpi = dpi(view);
            let vertical = GetSystemMetricsForDpi(SM_CXVSCROLL, dpi);
            let horizontal = GetSystemMetricsForDpi(SM_CYHSCROLL, dpi);
            let style = GetWindowLongW(view, GWL_STYLE) as u32;
            if style & WS_VSCROLL != 0 {
                w += vertical;
            }
            if style & WS_HSCROLL != 0 {
                h += horizontal;
            }
            // Either bar can force the other to appear.
            if height > h || (width > w && height > h - horizontal) {
                w -= vertical;
            }
            if width > w {
                h -= horizontal;
            }
            for (bar, length, page) in [(SB_HORZ, width, w), (SB_VERT, height, h)] {
                let info = SCROLLINFO {
                    cbSize: size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_PAGE | SIF_RANGE,
                    nMax: length - 1,
                    nPage: page.max(1) as u32,
                    ..SCROLLINFO::default()
                };
                SetScrollInfo(view, bar, &raw const info, 1);
            }
            let (w, h) = client_size(view);
            let x = if w > width { (w - width) / 2 } else { -GetScrollPos(view, SB_HORZ) };
            let y = if h > height { (h - height) / 2 } else { -GetScrollPos(view, SB_VERT) };
            SetWindowPos(self.parent, null_mut(), x, y, width, height, POSITION);
        }
        self.positioning.set(false);
    }

    fn scroll(&self, message: u32, key: WPARAM) -> bool {
        let view = self.viewport();
        // SAFETY: Only standard scroll bars of our own viewport are queried.
        unsafe {
            let bar = match message {
                WM_HSCROLL | WM_MOUSEHWHEEL => SB_HORZ,
                WM_MOUSEWHEEL if GetKeyState(i32::from(VK_SHIFT)) < 0 => SB_HORZ,
                _ => SB_VERT,
            };
            let mut info = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_ALL,
                ..SCROLLINFO::default()
            };
            if GetScrollInfo(view, bar, &raw mut info) == 0 || info.nMax < info.nPage as i32 {
                return false;
            }
            let line = (16. * dpi(view) as f32 / USER_DEFAULT_SCREEN_DPI as f32).round() as i32;
            let delta = if matches!(message, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
                let wheel = i32::from((key >> 16) as i16) * line * 3 / WHEEL_DELTA as i32;
                if message == WM_MOUSEWHEEL { -wheel } else { wheel }
            } else {
                match i32::from(key as u16) {
                    SB_LINEUP => -line,
                    SB_LINEDOWN => line,
                    SB_PAGEUP => -(info.nPage as i32),
                    SB_PAGEDOWN => info.nPage as i32,
                    SB_TOP => -info.nPos,
                    SB_BOTTOM => info.nMax - info.nPos,
                    SB_THUMBTRACK | SB_THUMBPOSITION => info.nTrackPos - info.nPos,
                    _ => return false,
                }
            };
            info.fMask = SIF_POS;
            info.nPos = info.nPos.saturating_add(delta);
            SetScrollInfo(view, bar, &raw const info, 1);
            self.position();
        }
        true
    }
}

unsafe extern "system" fn host_proc(
    hwnd: HWND,
    message: u32,
    key: WPARAM,
    data: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    // SAFETY: Win32 dispatches the subclass on the host's UI thread. Move
    // the child before Windows recursively destroys the host's children.
    unsafe {
        if let Some(surface) = mounted().filter(|s| s.host.get() == hwnd) {
            match message {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => surface.release_focus(),
                WM_DESTROY => {
                    RemoveWindowSubclass(hwnd, Some(host_proc), id);
                    surface.host.set(null_mut());
                    ShowWindow(surface.popup, SW_HIDE);
                    if !surface.floating.replace(true) {
                        SetParent(surface.parent, surface.popup);
                    }
                }
                _ => {}
            }
        }
        DefSubclassProc(hwnd, message, key, data)
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, key: WPARAM, data: LPARAM) -> LRESULT {
    // SAFETY: This class is registered only for the dock. WM_DPICHANGED
    // lends a suggested outer rectangle for the duration of this message.
    unsafe {
        if let Some(surface) = mounted() {
            match message {
                WM_CLOSE => {
                    if hwnd == surface.popup {
                        surface.set_redock(true);
                    }
                    return 0;
                }
                WM_DPICHANGED if hwnd == surface.popup && surface.floating.get() && data != 0 => {
                    let rect = *(data as *const RECT);
                    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
                    SetWindowPos(hwnd, null_mut(), rect.left, rect.top, w, h, POSITION);
                    return 0;
                }
                WM_SIZE | WM_DPICHANGED_AFTERPARENT if hwnd == surface.viewport() => surface.position(),
                WM_VSCROLL | WM_HSCROLL | WM_MOUSEWHEEL | WM_MOUSEHWHEEL
                    if hwnd == surface.viewport() && surface.scroll(message, key) =>
                {
                    return 0;
                }
                KEY_FIRST..=KEY_LAST if hwnd == surface.viewport() => {
                    let target = key as HWND;
                    if target == GetFocus() && surface.contains(target) {
                        let code = message - KEY_FIRST;
                        let msg = MSG {
                            hwnd: target,
                            message: if code < 256 { WM_KEYDOWN } else { WM_SYSKEYDOWN },
                            wParam: (code & 255) as usize,
                            lParam: data,
                            time: GetMessageTime() as u32,
                            ..MSG::default()
                        };
                        TranslateMessage(&raw const msg);
                        return DispatchMessageW(&raw const msg);
                    }
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, message, key, data)
    }
}

// gpui-pre-windows prefilters every key-down with WM_USER + 8. Native
// controls normally return zero, swallowing even text input. Route their
// key-downs through our viewport for normal translation and dispatch.
const KEY_FIRST: u32 = WM_APP + 1;
const KEY_LAST: u32 = KEY_FIRST + 511;

unsafe extern "system" fn key_hook(code: i32, action: WPARAM, data: LPARAM) -> LRESULT {
    // SAFETY: WH_GETMESSAGE supplies a writable MSG on HC_ACTION. Rewrite
    // removed messages once, leaving peeks and unrelated windows alone.
    unsafe {
        let result = CallNextHookEx(null_mut(), code, action, data);
        if code == HC_ACTION as i32 && action == PM_REMOVE as usize && data != 0 {
            let msg = &mut *(data as *mut MSG);
            let mut gui = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..GUITHREADINFO::default()
            };
            if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP)
                && let Some(surface) = mounted()
                && surface.contains(msg.hwnd)
                && GetGUIThreadInfo(GetCurrentThreadId(), &raw mut gui) != 0
                && gui.hwndFocus == msg.hwnd
                && gui.flags & (GUI_INMENUMODE | GUI_INMOVESIZE) == 0
            {
                if msg.wParam == usize::from(VK_SPACE) && surface.handle_space(msg, !gui.hwndCaret.is_null()) {
                    msg.message = WM_NULL;
                } else if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) && msg.wParam < 256 {
                    let base = if msg.message == WM_KEYDOWN { KEY_FIRST } else { KEY_FIRST + 256 };
                    msg.message = base + msg.wParam as u32;
                    msg.wParam = msg.hwnd as usize;
                    msg.hwnd = surface.viewport();
                }
            }
        }
        result
    }
}

impl Surface {
    fn handle_space(&self, msg: &MSG, caret: bool) -> bool {
        if matches!(msg.message, WM_KEYUP | WM_SYSKEYUP) {
            return self.space_down.replace(false);
        }
        if msg.lParam & (1 << 30) != 0 {
            return self.space_down.get();
        }
        self.space_down.set(false);
        let mut name = [0; 128];
        // SAFETY: Focus is on this UI thread. The class name buffer is local.
        unsafe {
            if caret
                || msg.message != WM_KEYDOWN
                || [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
                    .iter()
                    .any(|&vk| GetKeyState(i32::from(vk)) < 0)
            {
                return false;
            }
            let len = GetClassNameW(msg.hwnd, name.as_mut_ptr(), name.len() as i32);
            let class = String::from_utf16_lossy(&name[..len as usize]).to_ascii_lowercase();
            if class == "edit" || class.contains("richedit") || class.contains("textbox") || class.contains(".edit.") {
                return false;
            }
        }
        self.space_down.set(true);
        let mut signals = self.signals.get();
        signals.toggle = !signals.toggle;
        self.signals.set(signals);
        true
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: The final Rc drops on the creating thread. No callback can
        // upgrade its weak reference now, including during DestroyWindow.
        unsafe {
            if !self.hook.is_null() {
                UnhookWindowsHookEx(self.hook);
            }
            let host = self.host.get();
            if !host.is_null() {
                RemoveWindowSubclass(host, Some(host_proc), 1);
                if self.added_clip {
                    let style = GetWindowLongW(host, GWL_STYLE) as u32;
                    SetWindowLongW(host, GWL_STYLE, (style & !WS_CLIPCHILDREN) as i32);
                }
                if !self.inline.is_null() {
                    DestroyWindow(self.inline);
                }
            }
            if !self.popup.is_null() {
                DestroyWindow(self.popup);
            }
        }
    }
}
