//! VST3 setup shared by the isolated take editor and the render helper.
use ar_library::edits::{MAX_VST_STATE_LEN, VstPlugin};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use vst3_host::{Plugin, ProcessMode, RestartFlags, SpeakerArrangement, Vst3Host};

pub(super) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub(super) const RATE: f64 = 48_000.0;
pub(super) const BLOCK: usize = 512;

pub(super) fn load(plugin: &VstPlugin, mode: ProcessMode) -> Result<Plugin> {
    if plugin.state.len() > MAX_VST_STATE_LEN {
        return Err("The saved VST3 settings are too large.".into());
    }
    let state = BASE64_STANDARD
        .decode(&plugin.state)
        .map_err(|_| "Invalid saved VST3 settings.")?;
    if !crate::vst_paths::allowed(&plugin.path) {
        return Err("The plug-in is missing or outside the VST3 folders.".into());
    }

    let mut host = Vst3Host::builder()
        .sample_rate(RATE)
        .block_size(BLOCK)
        .input_channels(2)
        .output_channels(2)
        // An offline render must never create an editor, even for probing.
        .probe_editor_on_load(mode == ProcessMode::Realtime)
        .build()?;
    let mut effect = host.load_plugin(&plugin.path)?;
    if !state.is_empty() {
        effect.load_state(&state)?;
    }
    if mode == ProcessMode::Realtime {
        effect.set_playing(false)?;
    } else {
        effect.set_process_mode(mode)?;
    }
    negotiate_stereo(&mut effect)?;
    effect.start_processing()?;
    service(&mut effect)?;
    Ok(effect)
}

// AudioBuffers maps the first two channels to bus zero and silences
// additional inputs. Never send stereo across unrelated mono or aux buses.
fn stereo(effect: &Plugin) -> Result<bool> {
    let buses = effect.bus_topology()?;
    Ok([buses.audio_inputs.first(), buses.audio_outputs.first()]
        .into_iter()
        .all(|side| side.is_some_and(|bus| bus.is_main() && bus.active && bus.channel_count == 2)))
}

fn negotiate_stereo(effect: &mut Plugin) -> Result<()> {
    const ERROR: &str = "Choose an effect with stereo input and output.";
    if !stereo(effect)? {
        let mut layout = effect.bus_arrangements()?;
        *layout.inputs.first_mut().ok_or(ERROR)? = SpeakerArrangement::STEREO;
        *layout.outputs.first_mut().ok_or(ERROR)? = SpeakerArrangement::STEREO;
        effect.set_bus_arrangements(&layout.inputs, &layout.outputs)?;
        if !stereo(effect)? {
            return Err(ERROR.into());
        }
    }
    Ok(())
}

pub(super) fn service(effect: &mut Plugin) -> Result<RestartFlags> {
    let flags = effect.service_host_requests()?;
    if flags.reload_component() {
        return Err("The plug-in requested a reload. Reopen it and try again.".into());
    }
    if flags.io_changed() && !stereo(effect)? {
        return Err("The plug-in switched away from stereo.".into());
    }
    Ok(flags)
}

pub(super) fn encode_state(state: &[u8]) -> Result<String> {
    if state.len() > MAX_VST_STATE_LEN / 4 * 3 {
        return Err("The VST3 settings are too large to save.".into());
    }
    Ok(BASE64_STANDARD.encode(state))
}
