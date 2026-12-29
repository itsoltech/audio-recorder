//! Shared by the UI and the isolated plug-in host. Never treat a path
//! found in a recording index as permission to load an arbitrary module.
use std::path::{Path, PathBuf};

pub fn roots() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/Library/Audio/Plug-Ins/VST3")];
    if let Some(home) = std::env::home_dir() {
        roots.push(home.join("Library/Audio/Plug-Ins/VST3"));
    }
    roots
}

pub fn allowed(path: &Path) -> bool {
    if !path.is_absolute() || !path.extension().is_some_and(|s| s.eq_ignore_ascii_case("vst3")) {
        return false;
    }
    let Ok(real) = path.canonicalize() else { return false };
    if !real.extension().is_some_and(|s| s.eq_ignore_ascii_case("vst3"))
        || !roots()
            .iter()
            .any(|root| root.canonicalize().is_ok_and(|base| real.starts_with(base)))
    {
        return false;
    }
    let plist = real.join("Contents/Info.plist");
    if !plist.canonicalize().is_ok_and(|p| p.starts_with(&real)) {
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
