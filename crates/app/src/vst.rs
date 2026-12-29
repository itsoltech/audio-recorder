//! Browse bundles without executing them in the recorder. The isolated take
//! editor reads the source recording and hosts the native controls. The
//! offline render helper gets only plug-in state and private scratch audio.
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;

#[cfg(target_os = "macos")]
use ar_library::edits::MAX_VST_STATE_LEN;
use ar_library::edits::VstPlugin;

#[cfg(target_os = "macos")]
use crate::vst_paths;

#[cfg(target_os = "macos")]
pub(crate) mod dock;
#[cfg(target_os = "macos")]
pub(crate) mod embedded;
#[cfg(target_os = "macos")]
mod live;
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
    #[cfg(target_os = "macos")]
    {
        let mut paths = Vec::new();
        for root in vst_paths::roots() {
            visit(&root, 0, &mut paths);
        }
        paths.sort_by_cached_key(|p| name(p).to_lowercase());
        paths
    }
    #[cfg(not(target_os = "macos"))]
    Vec::new()
}

#[cfg(target_os = "macos")]
fn visit(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(items) = dir.read_dir() else { return };
    for item in items.flatten() {
        if !item.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = item.path();
        if path.extension().is_some_and(|s| s.eq_ignore_ascii_case("vst3")) {
            out.push(path);
        } else if depth < 6 {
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
const UNSUPPORTED: &str = "VST3 effects require macOS.";

#[cfg(not(target_os = "macos"))]
pub struct LiveHost;

#[cfg(not(target_os = "macos"))]
impl LiveHost {
    pub fn launch(_: &VstPlugin, _: &AtomicBool) -> Result<Self, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn open(&self) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn close(&self) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn poll(&self) -> Result<Events, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn reset(&self, _: u64) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn pause(&self) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn process(&self, _: &mut [f32]) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn latency(&self) -> u32 {
        0
    }

    pub fn is_stopped(&self) -> bool {
        true
    }

    pub fn terminate(&self) {}
}

#[cfg(not(target_os = "macos"))]
pub fn render(_: &VstPlugin, _: &Path, _: &Path, _: u64, _: &AtomicBool) -> Result<(), String> {
    Err(UNSUPPORTED.into())
}

/// Owned by a background worker, including during cancellation and teardown.
#[cfg(target_os = "macos")]
struct Helper {
    child: Child,
    temp: tempfile::TempDir,
    label: String,
}

#[cfg(target_os = "macos")]
impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(target_os = "macos")]
fn stopped(label: &str) -> String {
    format!("{label} stopped unexpectedly. Bypass it or choose another plug-in.")
}

#[cfg(target_os = "macos")]
fn spawn(plugin: &VstPlugin, audio: Option<(&Path, &Path, u64)>, stdin: Stdio) -> Result<Helper, String> {
    let label = name(&plugin.path);
    if !vst_paths::allowed(&plugin.path) {
        return Err(format!("{label} is missing or outside the VST3 folders. Bypass or remove it to continue."));
    }
    let helper = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("ar-vst3-host");
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let request = temp.path().join("request.json");
    let response = temp.path().join("response.json");
    let (input, output, frames) = audio.unwrap_or((Path::new(""), Path::new(""), 0));
    let payload = serde_json::json!({"plugin":plugin,"input":input,"output":output,"frames":frames});
    std::fs::write(&request, payload.to_string()).map_err(|e| e.to_string())?;
    let mut command = Command::new(helper);
    // Do not leak credentials or other application environment to plug-ins.
    command.env_clear().env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    for key in ["HOME", "TMPDIR", "USER", "LANG", "LOGNAME", "__CF_USER_TEXT_ENCODING"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let child = command
        .arg(if audio.is_some() { "render" } else { "live" })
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

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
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
