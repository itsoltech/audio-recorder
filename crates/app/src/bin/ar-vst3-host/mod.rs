use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ar_library::edits::{MAX_VST_STATE_LEN, VstPlugin};
use objc2::{MainThreadMarker, rc::autoreleasepool};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEventMask};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode};
use serde_json::Value;
use vst3_host::{AudioBuffers, Plugin, PluginWindow, ProcessMode};

#[path = "../../vst_setup.rs"]
mod setup;
use setup::{BLOCK, RATE, Result, encode_state, service};

mod live;
mod render;

pub(super) fn run(mode: &OsStr, request: &Path) -> Result<String> {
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
    let audio = match mode.to_str() {
        Some("configure" | "live") if input.is_empty() && output.is_empty() && frames == 0 => None,
        Some("render") => Some(render::Audio::open(input, output, frames)?),
        _ => return Err("Invalid VST3 host request.".into()),
    };
    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().ok_or("VST3 requires the main thread.")?;
        let app = NSApplication::sharedApplication(mtm);
        let policy = if audio.is_some() {
            NSApplicationActivationPolicy::Prohibited
        } else {
            NSApplicationActivationPolicy::Accessory
        };
        if app.activationPolicy() != policy && !app.setActivationPolicy(policy) {
            return Err("Could not set the VST3 host activation policy.".into());
        }
        if audio.is_none() {
            app.finishLaunching();
        }

        let mode_for_plugin = if audio.is_some() { ProcessMode::Offline } else { ProcessMode::Realtime };
        let mut effect = setup::load(&plugin, mode_for_plugin)?;

        match audio {
            Some(audio) => {
                audio.render(&mut effect)?;
                effect.stop_processing()?;
                Ok(String::new())
            }
            None if mode == "live" => live::run(&app, effect),
            None => configure(&app, effect),
        }
    })
}

fn configure(app: &NSApplication, effect: Plugin) -> Result<String> {
    if !effect.has_editor() {
        return Err("This plug-in has no settings window.".into());
    }
    let shared = Arc::new(Mutex::new(effect));
    let mut window = PluginWindow::new(Arc::clone(&shared));
    window.open()?;
    app.activate();

    // VST3 performEdit gestures reach the processor through process_audio.
    // Tick with silence while editing, without opening a sound device.
    let mut silence = AudioBuffers::new(2, 2, BLOCK, RATE);
    let lock_effect = || shared.lock().map_err(|_| "The VST3 editor stopped responding.");
    while window.is_open() {
        autoreleasepool(|_| -> Result<()> {
            let until = NSDate::dateWithTimeIntervalSinceNow(BLOCK as f64 / RATE);
            for _ in 0..64 {
                // SAFETY: AppKit's default run loop mode is a constant on macOS.
                let mode = unsafe { NSDefaultRunLoopMode };
                let Some(event) =
                    app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&until), mode, true)
                else {
                    break;
                };
                app.sendEvent(&event);
                if !window.is_open() {
                    return Ok(());
                }
            }
            app.updateWindows();
            window.service_platform_events()?;
            let mut effect = lock_effect()?;
            effect.process_audio(&mut silence)?;
            service(&mut effect)?;
            Ok(())
        })?;
    }

    // Detach first, then deliver any final gesture emitted during teardown.
    autoreleasepool(|_| drop(window));
    let mut effect = lock_effect()?;
    effect.process_audio(&mut silence)?;
    service(&mut effect)?;
    effect.stop_processing()?;
    encode_state(&effect.save_state()?)
}
