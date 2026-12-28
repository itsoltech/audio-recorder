use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Identifies an application across launches. Different platforms identify
/// applications differently, so every field is optional.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AppRef {
    pub display_name: String,
    /// macOS bundle identifier, e.g. `com.tinyspeck.slackmacgap`.
    #[serde(default)]
    pub bundle_id: Option<String>,
    /// Executable file name, e.g. `Slack`, `chrome.exe` or `firefox`.
    #[serde(default)]
    pub executable: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ApplicationParams {
    pub app: Option<AppRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceRef {
    /// Follows the system default device.
    #[default]
    Default,
    Named {
        id: String,
        name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelSel {
    /// Two consecutive channels starting at `first` (0-based).
    Stereo { first: u16 },
    /// One channel placed in both left and right.
    Mono { channel: u16 },
}

impl Default for ChannelSel {
    fn default() -> Self {
        ChannelSel::Stereo { first: 0 }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct InputDeviceParams {
    pub device: DeviceRef,
    #[serde(default)]
    pub channels: ChannelSel,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct OutputDeviceParams {
    pub device: DeviceRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VolumeParams {
    /// -60 dB .. +24 dB.
    pub gain_db: f32,
    pub muted: bool,
}

impl Default for VolumeParams {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            muted: false,
        }
    }
}

impl VolumeParams {
    pub const MIN_DB: f32 = -60.0;
    pub const MAX_DB: f32 = 24.0;
}

/// Threshold/ceiling limiter: the signal is raised by `ceiling - threshold`
/// and peaks are held at `ceiling`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LimiterParams {
    /// -30 dB .. 0 dB.
    pub threshold_db: f32,
    /// 1 ms .. 1000 ms.
    pub release_ms: f32,
    /// -12 dB .. 0 dB.
    pub ceiling_db: f32,
}

impl Default for LimiterParams {
    fn default() -> Self {
        Self {
            threshold_db: 0.0,
            release_ms: 100.0,
            ceiling_db: -1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CompressorParams {
    /// -60 dB .. 0 dB.
    pub threshold_db: f32,
    /// 1 .. 20.
    pub ratio: f32,
    /// 0.1 ms .. 200 ms.
    pub attack_ms: f32,
    /// 5 ms .. 2000 ms.
    pub release_ms: f32,
    /// 0 dB .. 24 dB.
    pub makeup_db: f32,
}

impl Default for CompressorParams {
    fn default() -> Self {
        Self {
            threshold_db: -20.0,
            ratio: 4.0,
            attack_ms: 10.0,
            release_ms: 150.0,
            makeup_db: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EqBandKind {
    LowShelf,
    Peak,
    HighShelf,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub kind: EqBandKind,
    /// 20 Hz .. 20 kHz.
    pub freq_hz: f32,
    /// -24 dB .. +24 dB.
    pub gain_db: f32,
    /// 0.1 .. 10.
    pub q: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Eq5Params {
    pub bands: [EqBand; 5],
}

impl Default for Eq5Params {
    fn default() -> Self {
        let band = |kind, freq_hz, q| EqBand {
            kind,
            freq_hz,
            gain_db: 0.0,
            q,
        };
        Self {
            bands: [
                band(EqBandKind::LowShelf, 100.0, 0.707),
                band(EqBandKind::Peak, 400.0, 1.0),
                band(EqBandKind::Peak, 1500.0, 1.0),
                band(EqBandKind::Peak, 4000.0, 1.0),
                band(EqBandKind::HighShelf, 8000.0, 0.707),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DenoiseParams {
    /// 0.0 .. 1.0; share of the denoised signal in the output.
    pub strength: f32,
}

impl Default for DenoiseParams {
    fn default() -> Self {
        Self { strength: 1.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "codec", rename_all = "snake_case")]
pub enum RecordFormat {
    Wav { bits: u16 },
    Flac { bits: u16 },
    Opus { bitrate_kbps: u16 },
}

impl Default for RecordFormat {
    fn default() -> Self {
        RecordFormat::Flac { bits: 24 }
    }
}

impl RecordFormat {
    fn is_supported(self) -> bool {
        match self {
            Self::Wav { bits } | Self::Flac { bits } => matches!(bits, 16 | 24),
            Self::Opus { bitrate_kbps } => (16..=256).contains(&bitrate_kbps),
        }
    }

    pub fn extension(&self) -> &'static str {
        match self {
            RecordFormat::Wav { .. } => "wav",
            RecordFormat::Flac { .. } => "flac",
            RecordFormat::Opus { .. } => "opus",
        }
    }

    pub fn label(&self) -> String {
        match self {
            RecordFormat::Wav { bits } => format!("WAV {bits}-bit"),
            RecordFormat::Flac { bits } => format!("FLAC {bits}-bit"),
            RecordFormat::Opus { bitrate_kbps } => format!("Opus {bitrate_kbps} kbps"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordChannels {
    #[default]
    Stereo,
    Mono,
}

impl RecordChannels {
    pub fn count(self) -> u16 {
        match self {
            RecordChannels::Stereo => 2,
            RecordChannels::Mono => 1,
        }
    }
}

pub const DEFAULT_NAME_TEMPLATE: &str = "{session} {date} {time}";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecorderParams {
    pub format: RecordFormat,
    pub channels: RecordChannels,
    /// `None` uses the folder from application settings.
    pub folder: Option<PathBuf>,
    pub name_template: String,
}

impl Default for RecorderParams {
    fn default() -> Self {
        Self {
            format: RecordFormat::default(),
            channels: RecordChannels::Stereo,
            folder: None,
            name_template: DEFAULT_NAME_TEMPLATE.to_string(),
        }
    }
}

impl crate::BlockKind {
    /// Values outside the inspector's ranges cannot be produced by the editor.
    pub(super) fn valid_params(&self) -> bool {
        match self {
            Self::Application(_) | Self::SystemAudio | Self::Meter | Self::OutputDevice(_) => true,
            Self::InputDevice(p) => match p.channels {
                ChannelSel::Stereo { first } => first.checked_add(2).is_some(),
                ChannelSel::Mono { channel } => channel.checked_add(1).is_some(),
            },
            Self::Volume(p) => (VolumeParams::MIN_DB..=VolumeParams::MAX_DB).contains(&p.gain_db),
            Self::Limiter(p) => {
                (-30.0..=0.0).contains(&p.threshold_db)
                    && (1.0..=1000.0).contains(&p.release_ms)
                    && (-12.0..=0.0).contains(&p.ceiling_db)
            }
            Self::Compressor(p) => {
                (-60.0..=0.0).contains(&p.threshold_db)
                    && (1.0..=20.0).contains(&p.ratio)
                    && (0.1..=200.0).contains(&p.attack_ms)
                    && (5.0..=2000.0).contains(&p.release_ms)
                    && (0.0..=24.0).contains(&p.makeup_db)
            }
            Self::Eq5(p) => p.bands.iter().all(|b| {
                (20.0..=20_000.0).contains(&b.freq_hz)
                    && (-24.0..=24.0).contains(&b.gain_db)
                    && (0.1..=10.0).contains(&b.q)
            }),
            Self::SpeechDenoise(p) => (0.0..=1.0).contains(&p.strength),
            Self::Recorder(p) => {
                p.format.is_supported()
                    && p.folder
                        .as_ref()
                        .is_none_or(|path| path.is_absolute() && !path.as_os_str().as_encoded_bytes().contains(&0))
            }
        }
    }
}
