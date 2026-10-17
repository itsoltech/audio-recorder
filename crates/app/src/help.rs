//! Explanations behind the (i) icons of the inspector. They describe how the
//! blocks in `ar-dsp` actually behave, so keep them in step with it.

use ar_graph::{BlockKind, EqBandKind};

/// What a block does and how to use it, one paragraph per entry.
pub fn block(kind: &BlockKind) -> &'static [&'static str] {
    match kind {
        BlockKind::Application(_) => &[
            "Captures the audio of one application, apart from everything else the system plays. The application keeps playing as usual; this module takes a copy.",
            "The application does not have to be running. While it is closed the module shows Not running, and capture starts by itself once it opens and plays audio.",
            "Choosing another application takes effect after restarting the session.",
        ],
        BlockKind::SystemAudio => &[
            "Captures everything the system plays, except the sound of this app itself (Monitor modules and playback of takes), so it cannot record itself in a loop.",
        ],
        BlockKind::InputDevice(_) => &[
            "Records a microphone or an audio interface. Default System Input follows the input selected in System Settings.",
            "If a microphone also goes to a Monitor, use headphones: speakers feed back into the microphone.",
        ],
        BlockKind::OutputDevice(_) => &[
            "Plays what reaches it, so you can listen to the processed sound. Default System Output follows the output selected in System Settings.",
            "Monitoring a microphone through speakers causes feedback. Use headphones.",
        ],
        BlockKind::Volume(_) => &[
            "Raises or lowers the level. Use it to balance several sources that go into one File Recorder, for example to put music under a voice.",
            "Above 0 dB peaks can go over the maximum level; put a Limiter after it.",
        ],
        BlockKind::Meter => &[
            "Shows the level at its place in the chain and leaves the sound unchanged.",
            "Peak is the highest sample. Keep it below 0 dB: red means clipping, which sounds like distortion.",
            "RMS is the average level, close to how loud it sounds. Speech is usually around -20 to -30 dB RMS. Use it to set the Compressor threshold.",
        ],
        BlockKind::Limiter(_) => &[
            "Keeps every sample below the Ceiling. It looks 1.5 ms ahead, so no peak gets through.",
            "Threshold is not where limiting starts: the sound is first raised by Ceiling minus Threshold. Threshold -10 dB with Ceiling -1 dB makes everything 9 dB louder and holds back what would go over -1 dB.",
            "As a safety net only, set Threshold equal to Ceiling. To make the sound louder, lower Threshold a few dB at a time; beyond about 6 dB it starts to sound flat.",
            "Place it last, right before the File Recorder.",
        ],
        BlockKind::Compressor(_) => &[
            "Evens out loudness: it turns down whatever is louder than the Threshold and leaves quieter parts alone. It follows the average (RMS) level, not single peaks.",
            "A starting point for voice: Threshold -24 dB, Ratio 3:1, Attack 10 ms, Release 150 ms, Makeup gain +6 dB.",
            "Put Speech Denoise before it, because compression also raises the background noise in pauses, and a Limiter after it.",
            "Bypass the module and turn it back on to compare; match the loudness with Makeup gain.",
        ],
        BlockKind::Eq5(_) => &[
            "Raises or lowers ranges of frequencies in five bands. A band at 0 dB gain is off.",
            "Low shelf and High shelf change everything below or above their frequency; the three middle bands change a bell-shaped range around theirs.",
            "Cut rather than boost, in steps of 2 to 4 dB. Boosting raises the level, so a Limiter after the EQ helps.",
            "For voice: Low shelf 80-100 Hz at -6 dB removes rumble, 300-500 Hz at -3 dB reduces a boxy sound, 3-5 kHz at +2 dB adds clarity. Mains hum (50 Hz in Europe): one band at 50 Hz, -18 dB, Q 8.",
        ],
        BlockKind::SpeechDenoise(_) => &[
            "Removes steady background noise from speech: fans, hiss, hum and some keyboard noise. It uses RNNoise, a neural network trained on speech.",
            "Use it on voices only, such as a microphone or a call. On music it removes parts of the music.",
            "Put it first, before the Compressor. It delays the sound by 10 ms.",
        ],
        BlockKind::Recorder(_) => &[
            "Writes what reaches it to a file, one take each time the session starts. When several modules connect to it, their sound is mixed.",
            "A take interrupted by a crash or power loss is repaired the next time the app starts and shows up as Recovered.",
        ],
    }
}

pub const GRAPH_DYNAMICS: &str = "Input level across, output level up, in dB. The thin diagonal is no change; where the curve bends away from it the module turns the sound down. The green dot is the sound now, and the bar at the right edge shows how far it is turned down.";
pub const GRAPH_EQ: &str = "Gain at each frequency, from 20 Hz on the left to 20 kHz on the right, as the five bands add up. The dots are the bands; a filled dot is a band that changes the sound.";

pub const LABEL: &str = "Name written on the module, for example Mic or Kasia. Leave it empty to use the default.";

pub const VOLUME_GAIN: &str = "Level change. -6 dB halves the amplitude; about -10 dB sounds half as loud.";

pub const LIMITER_THRESHOLD: &str = "How much the sound is raised before limiting: Ceiling minus Threshold. Equal to Ceiling: no change, only peaks are held back. Lower: louder and more compressed.";
pub const LIMITER_RELEASE: &str = "How fast the level recovers after a peak was turned down. 50-200 ms sounds natural. Shorter is louder but distorts bass below about 20 ms; longer is smoother.";
pub const LIMITER_CEILING: &str = "The highest level the output can reach. Use -1 dB for Opus or for files that will be converted later, since lossy encoders add small overshoots. -0.3 dB is enough for WAV and FLAC.";

pub const COMP_THRESHOLD: &str = "Average level above which the sound is turned down. Set it a few dB below the RMS a Meter shows for the louder parts.";
pub const COMP_RATIO: &str = "How strongly the level above the threshold is reduced: at 4:1, 4 dB over the threshold comes out as 1 dB. 2:1 is gentle, 3:1-4:1 suits speech, 10:1 and more acts almost like a limiter.";
pub const COMP_ATTACK: &str = "How fast it reacts when the level goes over the threshold. 1-5 ms catches everything but can flatten speech; 10-30 ms lets the start of words and drum hits through.";
pub const COMP_RELEASE: &str = "How fast it stops turning down once the level drops. Under 50 ms can flutter; very long values keep the quiet parts after loud ones turned down. 100-300 ms suits speech.";
pub const COMP_MAKEUP: &str =
    "Compression lowers the loud parts, so the result is quieter. Makeup gain raises everything back up.";

pub const EQ_GAIN: &str = "How much the band raises (+) or lowers (-) its range. 0 dB turns the band off.";

pub fn eq_frequency(kind: EqBandKind) -> &'static str {
    match kind {
        EqBandKind::LowShelf => "Everything below this frequency is raised or lowered.",
        EqBandKind::Peak => "Centre of the range this band changes.",
        EqBandKind::HighShelf => "Everything above this frequency is raised or lowered.",
    }
}

pub fn eq_q(kind: EqBandKind) -> &'static str {
    match kind {
        EqBandKind::Peak => {
            "Width of the range: 0.5-1 is wide and gentle, 5-10 is narrow, for removing a single tone such as hum."
        }
        _ => "Steepness of the transition. 0.707 is smooth; higher values add a bump near the frequency.",
    }
}

pub const DENOISE_STRENGTH: &str = "Mix of the denoised and the original sound. 100% removes the most noise; lower it to 60-80% if the voice sounds metallic or underwater.";

pub const INPUT_CHANNELS: &str =
    "Which inputs of the device to use: a stereo pair, or one input in mono, sent to both sides.";
pub const METER_LEVELS: &str =
    "Peak is the highest sample; red means clipping. RMS is the average level, close to how loud it sounds.";

pub const RECORDER_FORMAT: &str = "WAV is uncompressed and opens everywhere. FLAC is lossless at about half the size. Opus is lossy and much smaller, good for speech. 24-bit leaves more room for later editing; 16-bit is CD quality.";
pub const RECORDER_BITRATE: &str =
    "Opus data rate. 32-64 kbps is enough for speech in mono, 96-128 kbps for music in stereo.";
pub const RECORDER_CHANNELS: &str =
    "Mono mixes left and right into one channel and halves the file size; enough for a single voice.";
pub const RECORDER_FOLDER: &str = "Where files are saved. Use default follows the folder chosen in Settings.";
pub const RECORDER_FILE_NAME: &str =
    "Name of the file without extension. A number is added when a file with that name exists.";
