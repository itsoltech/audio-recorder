//! The recorder executable doubles as the single-effect offline render helper.
//! The parent supervises the process and reads only the JSON response file.
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;

use ar_library::edits::{MAX_VST_STATE_LEN, VstPlugin};
use serde_json::{Value, json};
use vst3_host::ProcessMode;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

use super::embedded::setup;
#[path = "../bin/ar-vst3-host/render.rs"]
mod render;

pub fn run(request: &Path, response: &Path) -> ExitCode {
    let result = std::panic::catch_unwind(|| render_request(request))
        .unwrap_or_else(|_| Err("The VST3 host stopped unexpectedly.".into()));
    let (reply, status) = match result {
        Ok(()) => (json!({ "state": "" }), ExitCode::SUCCESS),
        Err(error) => (json!({ "error": error.to_string() }), ExitCode::FAILURE),
    };
    if File::create_new(response)
        .and_then(|mut file| file.write_all(reply.to_string().as_bytes()))
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    status
}

fn render_request(request: &Path) -> setup::Result<()> {
    const LIMIT: usize = MAX_VST_STATE_LEN + 64 * 1024;
    let mut bytes = Vec::new();
    File::open(request)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err("The VST3 request is too large.".into());
    }
    let mut value: Value = serde_json::from_slice(&bytes)?;
    let plugin: VstPlugin = serde_json::from_value(value.get_mut("plugin").ok_or("Missing VST3 plug-in.")?.take())?;
    let input = value["input"].as_str().ok_or("Missing input path.")?;
    let output = value["output"].as_str().ok_or("Missing output path.")?;
    let frames = value["frames"].as_u64().ok_or("Invalid frame count.")?;
    let audio = render::Audio::open(input, output, frames)?;

    // The helper runs before GPUI starts. Keep its COM apartment alive until
    // the processor and controller are both gone, including on early return.
    // SAFETY: this is the helper's main thread. The reserved argument is null.
    unsafe { OleInitialize(None)? };
    let _ole = Ole;
    let mut effect = setup::load(&plugin, ProcessMode::Offline)?;
    audio.render(&mut effect)?;
    effect.stop_processing()?;
    Ok(())
}

struct Ole;

impl Drop for Ole {
    fn drop(&mut self) {
        // SAFETY: balances the successful OleInitialize on this same thread.
        unsafe { OleUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reports_invalid_request_without_overwriting_files() -> setup::Result<()> {
        let temp = tempfile::tempdir()?;
        let request = temp.path().join("request.json");
        let response = temp.path().join("response.json");
        fs::write(&request, b"{}")?;
        assert_eq!(run(&request, &response), ExitCode::FAILURE);
        let reply: Value = serde_json::from_slice(&fs::read(response)?)?;
        assert_eq!(reply, json!({ "error": "Missing VST3 plug-in." }));
        assert_eq!(run(&request, &request), ExitCode::FAILURE);
        assert_eq!(fs::read(request)?, b"{}");
        Ok(())
    }

    #[test]
    fn rejects_invalid_plugin_path_before_writing_audio() -> setup::Result<()> {
        let temp = tempfile::tempdir()?;
        let request = temp.path().join("request.json");
        let response = temp.path().join("response.json");
        let input = temp.path().join("input");
        let output = temp.path().join("output");
        fs::write(&input, [0; 8])?;
        File::create(&output)?;
        let payload = json!({
            "plugin": { "path": "relative.vst3", "state": "" },
            "input": input, "output": output, "frames": 1,
        });
        fs::write(&request, payload.to_string())?;
        assert_eq!(run(&request, &response), ExitCode::FAILURE);
        let reply: Value = serde_json::from_slice(&fs::read(response)?)?;
        assert_eq!(reply["error"], "The plug-in is missing or outside the VST3 folders.");
        assert_eq!(fs::metadata(output)?.len(), 0);
        Ok(())
    }
}
