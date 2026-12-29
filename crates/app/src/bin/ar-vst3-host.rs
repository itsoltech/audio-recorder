//! One plug-in per process. The parent enforces the deadline and cancellation
//! even if third-party code blocks inside a native call. Plug-ins may write
//! arbitrary data to stdout, so only the response file carries a result.

use std::process::ExitCode;

#[cfg(target_os = "macos")]
#[path = "ar-vst3-host/mod.rs"]
mod host;
#[cfg(target_os = "macos")]
#[path = "../vst_paths.rs"]
mod vst_paths;

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    use std::{env, fs, panic, path::Path};

    use serde_json::json;

    let args: Vec<_> = env::args_os().skip(1).collect();
    let [mode, request, response] = args.as_slice() else {
        return ExitCode::FAILURE;
    };
    let result = panic::catch_unwind(|| host::run(mode, Path::new(request)))
        .unwrap_or_else(|_| Err("The VST3 host stopped unexpectedly.".into()));
    let (reply, status) = match result {
        Ok(state) => (json!({ "state": state }), ExitCode::SUCCESS),
        Err(error) => (json!({ "error": error.to_string() }), ExitCode::FAILURE),
    };
    if fs::write(response, reply.to_string()).is_err() {
        return ExitCode::FAILURE;
    }
    status
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    ExitCode::FAILURE
}
