//! Main-thread owner of the native plug-in surface. The editor must be
//! closed before dropping the dock, including when the GPUI window closes.
use std::ffi::c_void;
use std::ptr::NonNull;

use gpui_kit::{Bounds, Pixels, Window};
use objc2::MainThreadMarker;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use vst3_host::WindowHandle;

#[repr(C)]
pub struct Signals {
    pub redock: bool,
    pub toggle: bool,
}

unsafe extern "C" {
    fn ARDockCreate(
        host: *mut c_void,
        bounds: NSRect,
        title: *const u8,
        len: usize,
        width: i32,
        height: i32,
    ) -> *mut c_void;
    fn ARDockParent(dock: *mut c_void) -> *mut c_void;
    fn ARDockResize(dock: *mut c_void, width: i32, height: i32);
    fn ARDockLayout(dock: *mut c_void, bounds: NSRect);
    fn ARDockFloat(dock: *mut c_void, enable: bool);
    fn ARDockSignals(dock: *mut c_void) -> Signals;
    fn ARDockDestroy(dock: *mut c_void);
}

fn rect(bounds: Bounds<Pixels>) -> NSRect {
    NSRect::new(
        NSPoint::new(bounds.origin.x.into(), bounds.origin.y.into()),
        NSSize::new(bounds.size.width.into(), bounds.size.height.into()),
    )
}

// NonNull keeps ownership and all AppKit calls on the creating thread.
pub struct Dock(NonNull<c_void>);

impl Dock {
    pub fn new(window: &Window, bounds: Bounds<Pixels>, title: &str, size: (i32, i32)) -> Result<Self, String> {
        MainThreadMarker::new().ok_or("Plug-in editors require the main thread.")?;
        let handle = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
        let RawWindowHandle::AppKit(host) = handle.as_raw() else {
            return Err("The editor requires an AppKit window.".into());
        };
        // SAFETY: GPUI lends a live NSView on the main thread. AppKit only
        // keeps a weak reference to that view and copies the UTF-8 title.
        let dock =
            unsafe { ARDockCreate(host.ns_view.as_ptr(), rect(bounds), title.as_ptr(), title.len(), size.0, size.1) };
        NonNull::new(dock)
            .map(Self)
            .ok_or_else(|| "Cannot attach the plug-in editor.".into())
    }

    pub fn parent(&self) -> WindowHandle {
        // SAFETY: The dock retains this NSView across window changes until
        // Drop. The caller closes the editor before releasing the dock.
        unsafe { WindowHandle::from_nsview(ARDockParent(self.0.as_ptr())) }
    }

    pub fn resize(&self, size: (i32, i32)) {
        // SAFETY: self owns a live, main-thread-only dock.
        unsafe { ARDockResize(self.0.as_ptr(), size.0, size.1) }
    }

    /// An empty rectangle hides the inline surface, e.g. for a GPUI overlay.
    pub fn layout(&self, bounds: Bounds<Pixels>) {
        // SAFETY: self owns a live, main-thread-only dock.
        unsafe { ARDockLayout(self.0.as_ptr(), rect(bounds)) }
    }

    pub fn floating(&self, enable: bool) {
        // SAFETY: self owns a live, main-thread-only dock.
        unsafe { ARDockFloat(self.0.as_ptr(), enable) }
    }

    pub fn signals(&self) -> Signals {
        // SAFETY: self owns a live, main-thread-only dock.
        unsafe { ARDockSignals(self.0.as_ptr()) }
    }
}

impl Drop for Dock {
    fn drop(&mut self) {
        // SAFETY: Consume the sole retained reference from ARDockCreate.
        unsafe { ARDockDestroy(self.0.as_ptr()) }
    }
}
