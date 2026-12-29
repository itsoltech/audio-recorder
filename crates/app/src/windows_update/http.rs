//! Synchronous `WinHTTP` requests run on the background executor. The OS
//! handles TLS, system proxy settings and HTTPS release asset redirects.
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::core::w;

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, String> {
        if raw.is_null() { Err(error()) } else { Ok(Self(raw)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: each successful WinHTTP open has one owner.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn error() -> String {
    format!("Could not download the update from GitHub. {}", std::io::Error::last_os_error())
}

pub(super) fn get(asset: &str, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let path: Vec<u16> = format!("/nixuuu/audio-recorder-releases/releases/{asset}\0")
        .encode_utf16()
        .collect();
    let start = Instant::now();
    // SAFETY: all handles are synchronous, checked for null, kept alive and
    // closed in reverse order. Strings are NUL-terminated. Optional buffers
    // are null with zero length. Output buffers match the supplied sizes.
    unsafe {
        let session =
            Handle::new(WinHttpOpen(w!("Audio Recorder"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0))?;
        if WinHttpSetTimeouts(session.0, 10000, 15000, 15000, 30000) == 0 {
            return Err(error());
        }
        let connection = Handle::new(WinHttpConnect(session.0, w!("github.com"), 443, 0))?;
        let req = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        if WinHttpSendRequest(req.0, null(), 0, null(), 0, 0, 0) == 0 || WinHttpReceiveResponse(req.0, null_mut()) == 0
        {
            return Err(error());
        }
        let mut status = 0u32;
        let mut size = size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast(),
            &raw mut size,
            null_mut(),
        ) == 0
        {
            return Err(error());
        }
        match status {
            200 => {}
            404 => return Ok(None),
            _ => return Err(format!("GitHub returned HTTP {status}. Try again later.")),
        }
        let mut bytes = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut count = 0;
            if start.elapsed() > Duration::from_secs(300) {
                return Err("Update download timed out.".into());
            }
            if WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &raw mut count) == 0 {
                return Err(error());
            }
            if count == 0 {
                return Ok(Some(bytes));
            }
            if bytes.len() + count as usize > limit {
                return Err("The update download exceeded its expected size.".into());
            }
            bytes.extend_from_slice(&buf[..count as usize]);
        }
    }
}
