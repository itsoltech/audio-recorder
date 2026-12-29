//! Browse bundles without executing them in the recorder. The isolated take
//! editor reads the source recording and hosts the native controls. The
//! offline render helper gets only plug-in state and private scratch audio.
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::process::{Child, Stdio};
use std::sync::atomic::AtomicBool;

#[cfg(any(target_os = "macos", target_os = "windows"))]
use ar_library::edits::MAX_VST_STATE_LEN;
use ar_library::edits::VstPlugin;

#[cfg(any(target_os = "macos", target_os = "windows"))]
use crate::vst_paths;

#[cfg(target_os = "macos")]
pub(crate) mod dock;
#[cfg(target_os = "windows")]
#[path = "vst/dock_windows.rs"]
pub(crate) mod dock;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) mod embedded;
#[cfg(target_os = "macos")]
mod live;
#[cfg(target_os = "windows")]
pub(crate) mod render_windows;
#[cfg(target_os = "macos")]
pub use live::LiveHost;

#[derive(Debug)]
pub struct Events {
    pub open: bool,
    pub state: Option<String>,
    pub toggle: bool,
    pub has_editor: bool,
}

pub fn discover() -> Vec<PathBuf> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let mut paths = Vec::new();
        for root in vst_paths::roots() {
            visit(&root, 0, &mut paths);
        }
        paths.sort_by_cached_key(|p| name(p).to_lowercase());
        paths
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Vec::new()
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn visit(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(items) = dir.read_dir() else { return };
    for item in items.flatten() {
        let Ok(kind) = item.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        let path = item.path();
        if path.extension().is_some_and(|s| s.eq_ignore_ascii_case("vst3")) {
            #[cfg(target_os = "windows")]
            if !vst_paths::is_plugin(&path) {
                continue;
            }
            #[cfg(target_os = "macos")]
            if !kind.is_dir() {
                continue;
            }
            out.push(path);
        } else if kind.is_dir() && depth < 6 {
            visit(&path, depth + 1, out);
        }
    }
}

pub fn name(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .replace('_', " ")
}

#[cfg(not(target_os = "macos"))]
const UNSUPPORTED: &str = "VST3 playback requires an isolated Windows or macOS editor.";

#[cfg(not(target_os = "macos"))]
pub enum LiveHost {}

#[cfg(not(target_os = "macos"))]
impl LiveHost {
    pub fn launch(_: &VstPlugin, _: &AtomicBool) -> Result<Self, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn open(&self) -> Result<(), String> {
        match *self {}
    }

    pub fn close(&self) -> Result<(), String> {
        match *self {}
    }

    pub fn poll(&self) -> Result<Events, String> {
        match *self {}
    }

    pub fn reset(&self, _: u64) -> Result<(), String> {
        match *self {}
    }

    pub fn pause(&self) -> Result<(), String> {
        match *self {}
    }

    pub fn process(&self, _: &mut [f32]) -> Result<(), String> {
        match *self {}
    }

    pub fn latency(&self) -> u32 {
        match *self {}
    }

    pub fn is_stopped(&self) -> bool {
        match *self {}
    }

    pub fn terminate(&self) {
        match *self {}
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn render(_: &VstPlugin, _: &Path, _: &Path, _: u64, _: &AtomicBool) -> Result<(), String> {
    Err(UNSUPPORTED.into())
}

/// Owned by a background worker, including during cancellation and teardown.
#[cfg(any(target_os = "macos", target_os = "windows"))]
struct Helper {
    child: Child,
    temp: tempfile::TempDir,
    label: String,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn stopped(label: &str) -> String {
    format!("{label} stopped unexpectedly. Bypass it or choose another plug-in.")
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn spawn(plugin: &VstPlugin, audio: Option<(&Path, &Path, u64)>, stdin: Stdio) -> Result<Helper, String> {
    let label = name(&plugin.path);
    if !vst_paths::allowed(&plugin.path) {
        return Err(format!("{label} is missing or outside the VST3 folders. Bypass or remove it to continue."));
    }
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let request = temp.path().join("request.json");
    let response = temp.path().join("response.json");
    let (input, output, frames) = audio.unwrap_or((Path::new(""), Path::new(""), 0));
    let payload = serde_json::json!({"plugin":plugin,"input":input,"output":output,"frames":frames});
    std::fs::write(&request, payload.to_string()).map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    let mut command = {
        let helper = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("ar-vst3-host");
        let mut command = std::process::Command::new(helper);
        // Do not leak credentials or other application environment to plug-ins.
        command.env_clear().env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        for key in ["HOME", "TMPDIR", "USER", "LANG", "LOGNAME", "__CF_USER_TEXT_ENCODING"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command.arg(if audio.is_some() { "render" } else { "live" });
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = crate::editor_process::command().map_err(|e| e.to_string())?;
        command.arg("--ar-vst-render");
        command
    };
    let child = command
        .arg(request)
        .arg(&response)
        .current_dir(temp.path())
        .stdin(stdin)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Cannot launch the VST3 host for {label}. {e}"))?;
    Ok(Helper { child, temp, label })
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn response(helper: &Helper) -> Result<serde_json::Value, String> {
    use std::io::Read;

    let failed = || stopped(&helper.label);
    let path = helper.temp.path().join("response.json");
    if !path.symlink_metadata().is_ok_and(|info| info.is_file()) {
        return Err(failed());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| {
            f.take((MAX_VST_STATE_LEN + 4096) as u64)
                .read_to_end(&mut bytes)
        })
        .map_err(|_| failed())?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| failed())?;
    if let Some(message) = value["error"].as_str() {
        return Err(format!("{message} ({})", helper.label));
    }
    Ok(value)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn render(plugin: &VstPlugin, input: &Path, output: &Path, frames: u64, cancel: &AtomicBool) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let mut helper = spawn(plugin, Some((input, output, frames)), Stdio::null())?;
    let start = Instant::now();
    let timeout = Duration::from_secs(90 + frames / 24_000);
    let status = loop {
        if let Some(status) = helper.child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled.".into());
        }
        if start.elapsed() >= timeout {
            return Err(format!("{} did not respond. Bypass it or retry.", helper.label));
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let value = response(&helper)?;
    if !status.success()
        || value["state"]
            .as_str()
            .is_none_or(|s| s.len() > MAX_VST_STATE_LEN)
    {
        return Err(stopped(&helper.label));
    }
    Ok(())
}
