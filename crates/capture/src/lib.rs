//! Audio capture: input/output devices through cpal on every platform, and
//! application/system capture through the native API of each OS.

mod devices;
#[cfg(target_os = "macos")]
mod macos;
mod watch;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
use windows as platform;

use std::sync::Arc;

use ar_engine::SourceShared;
use ar_graph::AppRef;

pub use devices::{DeviceInfo, list_inputs, list_outputs, open_input, open_output};

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("Not available on this system yet")]
    Unsupported,
    #[cfg_attr(target_os = "windows", error("Requires Windows build 20348 or later"))]
    #[cfg_attr(not(target_os = "windows"), error("Requires macOS 14.2 or later"))]
    OsTooOld,
    #[error("{0} is not running")]
    NotRunning(String),
    /// The application runs but has not opened an audio stream yet.
    #[error("{0} has not played audio yet")]
    NoAudio(String),
    #[error("Device disconnected")]
    DeviceMissing,
    #[error("Microphone access is turned off")]
    MicrophoneDenied,
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, CaptureError>;

#[derive(Debug, Clone)]
pub struct Capabilities {
    pub app_capture: bool,
    pub system_capture: bool,
    /// Why capture is unavailable, shown on disabled blocks.
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AppInfo {
    pub app: AppRef,
    /// PNG icon, when the system provides one.
    pub icon_png: Option<Arc<Vec<u8>>>,
    /// True when one of the app's processes is currently playing audio.
    pub playing: bool,
    /// True when one of the app's processes is recording from an input,
    /// e.g. during a call.
    pub using_mic: bool,
}

/// A running capture. Dropping it stops the capture.
pub trait CaptureStream {
    /// False once the stream stopped by itself (app quit, device gone).
    fn is_alive(&self) -> bool;
    /// True when the stream should be recreated, e.g. because the captured
    /// application started a new audio process.
    fn needs_restart(&self) -> bool {
        false
    }
    /// True while no audio has arrived although the source is playing,
    /// which on macOS means the recording permission was denied.
    fn looks_denied(&self) -> bool {
        false
    }
}

pub fn capabilities() -> Capabilities {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        platform::capabilities()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Capabilities {
            app_capture: false,
            system_capture: false,
            reason: Some("Not available on this system yet".into()),
        }
    }
}

/// Running applications that can be captured, playing ones first.
pub fn list_apps() -> Vec<AppInfo> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        platform::list_apps()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Vec::new()
    }
}

/// Installed applications, so that one can be chosen before it runs.
pub fn list_installed_apps() -> Vec<AppInfo> {
    #[cfg(target_os = "macos")]
    {
        macos::list_installed_apps()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

pub fn open_app(app: &AppRef, shared: &Arc<SourceShared>) -> Result<Box<dyn CaptureStream>> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        platform::open_app(app, shared)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, shared);
        Err(CaptureError::Unsupported)
    }
}

pub fn open_system(shared: &Arc<SourceShared>) -> Result<Box<dyn CaptureStream>> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        platform::open_system(shared)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = shared;
        Err(CaptureError::Unsupported)
    }
}

/// Microphone permission state on platforms that have one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicPermission {
    Granted,
    Denied,
    NotDetermined,
}

pub fn microphone_permission() -> MicPermission {
    #[cfg(target_os = "macos")]
    {
        macos::microphone_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        MicPermission::Granted
    }
}

/// System audio recording permission (macOS); granted elsewhere.
pub fn audio_capture_permission() -> MicPermission {
    #[cfg(target_os = "macos")]
    {
        macos::audio_capture_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        MicPermission::Granted
    }
}

/// Asks for microphone access (macOS shows the system prompt).
pub fn request_microphone() {
    #[cfg(target_os = "macos")]
    macos::request_microphone();
}

/// System settings page for audio recording permissions.
pub fn privacy_settings_url(microphone: bool) -> &'static str {
    if cfg!(target_os = "macos") {
        if microphone {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
        } else {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_AudioCapture"
        }
    } else if cfg!(target_os = "windows") {
        "ms-settings:privacy-microphone"
    } else {
        ""
    }
}
