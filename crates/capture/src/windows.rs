//! WASAPI process loopback first shipped in Windows build 20348.
//! Excluding our own process tree prevents the monitor and preview from
//! feeding the system mix back into the recorder.
mod catalog;
mod stream;

use std::sync::Arc;

use ar_engine::SourceShared;
use ar_graph::AppRef;

use crate::{AppInfo, Capabilities, CaptureError, CaptureStream, Result};

fn supported() -> bool {
    windows_version::OsVersion::current().build >= 20348
}

pub(super) fn capabilities() -> Capabilities {
    let enabled = supported();
    Capabilities {
        app_capture: enabled,
        system_capture: enabled,
        reason: (!enabled).then(|| CaptureError::OsTooOld.to_string()),
    }
}

pub(super) fn list_apps() -> Vec<AppInfo> {
    if supported() { catalog::list_apps() } else { Vec::new() }
}

pub(super) fn open_app(app: &AppRef, shared: &Arc<SourceShared>) -> Result<Box<dyn CaptureStream>> {
    if !supported() {
        return Err(CaptureError::OsTooOld);
    }
    stream::open(catalog::resolve(app)?, true, shared)
}

pub(super) fn open_system(shared: &Arc<SourceShared>) -> Result<Box<dyn CaptureStream>> {
    if !supported() {
        return Err(CaptureError::OsTooOld);
    }
    stream::open(std::process::id(), false, shared)
}
