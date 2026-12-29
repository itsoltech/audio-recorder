//! Shared by the UI and the isolated plug-in host. Never treat a path
//! found in a recording index as permission to load an arbitrary module.
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
pub fn roots() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/Library/Audio/Plug-Ins/VST3")];
    if let Some(home) = std::env::home_dir() {
        roots.push(home.join("Library/Audio/Plug-Ins/VST3"));
    }
    roots
}

#[cfg(target_os = "windows")]
pub fn roots() -> Vec<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_ProgramFilesCommon, FOLDERID_UserProgramFilesCommon, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
    };

    // Use the system and per-user Common Files folders even when the render
    // helper inherits only a minimal environment.
    [FOLDERID_ProgramFilesCommon, FOLDERID_UserProgramFilesCommon]
        .iter()
        .filter_map(|id| {
            // SAFETY: the current user's known folder API returns an owned,
            // NUL-terminated wide string. Copy it before freeing it once.
            unsafe {
                let path = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
                let folder = OsString::from_wide(path.as_wide());
                CoTaskMemFree(Some(path.0.cast()));
                Some(PathBuf::from(folder).join("VST3"))
            }
        })
        .collect()
}

fn vst3_extension(path: &Path) -> bool {
    path.extension().is_some_and(|s| s.eq_ignore_ascii_case("vst3"))
}

pub fn allowed(path: &Path) -> bool {
    checked_path(path).is_some()
}

pub(crate) fn checked_path(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || !vst3_extension(path) {
        return None;
    }
    let real = path.canonicalize().ok()?;
    if !vst3_extension(&real)
        || !roots()
            .iter()
            .any(|root| root.canonicalize().is_ok_and(|base| real.starts_with(base)))
    {
        return None;
    }
    is_plugin(&real).then_some(real)
}

/// Recognize single files and compatible bundles without loading plug-in code.
#[cfg(target_os = "windows")]
pub fn is_plugin(path: &Path) -> bool {
    if !vst3_extension(path) {
        return false;
    }
    if path.is_file() {
        return true;
    }
    // Let the host choose a compatible Contents/<arch>-win binary, including
    // on Arm Windows. Reject links or junctions that escape the bundle.
    let Ok(bundle) = path.canonicalize() else { return false };
    let Ok(binary) = vst3_host::discovery::get_vst3_binary_path(&bundle) else { return false };
    binary
        .canonicalize()
        .is_ok_and(|p| p.starts_with(bundle) && vst3_extension(&p) && p.is_file())
}

#[cfg(target_os = "macos")]
fn is_plugin(real: &Path) -> bool {
    let plist = real.join("Contents/Info.plist");
    if !plist.canonicalize().is_ok_and(|p| p.starts_with(real)) {
        return false;
    }
    let Ok(info) = std::process::Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleExecutable", "raw"])
        .arg(plist)
        .output()
    else {
        return false;
    };
    let Ok(name) = std::str::from_utf8(&info.stdout) else { return false };
    let name = name.trim_end();
    if !info.status.success() || name.contains('/') || name.is_empty() {
        return false;
    }
    real.join("Contents/MacOS")
        .join(name)
        .canonicalize()
        .is_ok_and(|p| p.starts_with(real) && p.is_file())
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn discovers_bundles_and_files_without_loading_or_trusting_them() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let module = temp.path().join("Effect.VST3");
        fs::write(&module, b"single-file VST3 placeholder")?;
        assert!(is_plugin(&module));
        assert!(!allowed(&module));
        let dll = temp.path().join("Effect.dll");
        fs::write(&dll, b"placeholder")?;
        assert!(!is_plugin(&dll));

        let bundle = temp.path().join("Echo.vst3");
        fs::create_dir(&bundle)?;
        assert!(!is_plugin(&bundle));
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            arch => arch,
        };
        let bin = bundle.join("Contents").join(format!("{arch}-win"));
        fs::create_dir_all(&bin)?;
        fs::write(bin.join("Echo.vst3"), b"bundled VST3 placeholder")?;
        assert!(is_plugin(&bundle));
        assert!(!allowed(&bundle));
        Ok(())
    }
}
