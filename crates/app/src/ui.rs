//! Shared look of blocks: colors, icons, subtitles and static warnings.

use ar_graph::{AppRef, Block, BlockKind, ChannelSel, DeviceRef, Session};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{Icon, IconName, Sizable};
use gpui_kit::*;

use crate::state::AppState;

pub fn block_color(active: bool) -> Hsla {
    if active {
        rgb(0x26a3dc).into()
    } else {
        rgb(0x7d8590).into()
    }
}

pub fn block_header_color(active: bool) -> Hsla {
    if active {
        rgb(0x1785bd).into()
    } else {
        rgb(0x636b75).into()
    }
}

pub fn wire_running_color() -> Hsla {
    rgb(0x5cc4ee).into()
}

pub fn ok_color() -> Hsla {
    rgb(0x3ccf6e).into()
}

pub fn warn_color() -> Hsla {
    rgb(0xf5b82e).into()
}

pub fn error_color() -> Hsla {
    rgb(0xef4b4b).into()
}

pub fn app_key(app: &AppRef) -> String {
    app.bundle_id
        .clone()
        .or_else(|| app.executable.clone())
        .unwrap_or_else(|| app.display_name.clone())
}

fn device_name(dev: &DeviceRef, default: &str) -> String {
    match dev {
        DeviceRef::Default => default.to_string(),
        DeviceRef::Named { name, .. } => name.clone(),
    }
}

pub fn block_subtitle(block: &Block, _cx: &App) -> String {
    match &block.kind {
        BlockKind::Application(p) => p
            .app
            .as_ref()
            .map(|a| a.display_name.clone())
            .unwrap_or_else(|| "Choose an app".into()),
        BlockKind::SystemAudio => "All system audio".into(),
        BlockKind::InputDevice(p) => {
            let ch = match p.channels {
                ChannelSel::Stereo { first: 0 } => String::new(),
                ChannelSel::Stereo { first } => format!(" · {}+{}", first + 1, first + 2),
                ChannelSel::Mono { channel } => format!(" · {} mono", channel + 1),
            };
            format!("{}{ch}", device_name(&p.device, "Default System Input"))
        }
        BlockKind::OutputDevice(p) => device_name(&p.device, "Default System Output"),
        BlockKind::Volume(p) => {
            if p.muted {
                "Muted".into()
            } else {
                format!("{:+.1} dB", p.gain_db)
            }
        }
        BlockKind::Meter => String::new(),
        BlockKind::Limiter(p) => format!("Ceiling {:.1} dB", p.ceiling_db),
        BlockKind::Compressor(p) => format!("{:.1}:1 at {:.0} dB", p.ratio, p.threshold_db),
        BlockKind::Eq5(p) => {
            let active = p.bands.iter().filter(|b| b.gain_db.abs() > 0.01).count();
            if active == 0 {
                "Flat".into()
            } else {
                format!("{active} active bands")
            }
        }
        BlockKind::SpeechDenoise(p) => format!("Strength {:.0}%", p.strength * 100.0),
        BlockKind::Recorder(p) => format!("{} · {}", p.format.label(), match p.channels {
            ar_graph::RecordChannels::Stereo => "Stereo",
            ar_graph::RecordChannels::Mono => "Mono",
        }),
    }
}

pub fn kind_icon(kind: &BlockKind) -> Icon {
    let icon: Icon = match kind {
        BlockKind::Application(_) => Lucide::AppWindow.into(),
        BlockKind::SystemAudio => Lucide::Monitor.into(),
        BlockKind::InputDevice(_) => IconName::Mic.into(),
        BlockKind::OutputDevice(_) => Lucide::Speaker.into(),
        BlockKind::Volume(_) => Lucide::Volume2.into(),
        BlockKind::Meter => Lucide::ChartNoAxesColumn.into(),
        BlockKind::Limiter(_) => Lucide::Shrink.into(),
        BlockKind::Compressor(_) => Lucide::Gauge.into(),
        BlockKind::Eq5(_) => Lucide::SlidersVertical.into(),
        BlockKind::SpeechDenoise(_) => Lucide::WandSparkles.into(),
        BlockKind::Recorder(_) => Lucide::CircleDot.into(),
    };
    icon
}

pub fn block_icon(block: &Block, cx: &App) -> AnyElement {
    if let BlockKind::Application(p) = &block.kind
        && let Some(app) = &p.app
        && let Some(image) = AppState::global(cx).read(cx).app_icon(app)
    {
        return img(image).size(px(30.)).into_any_element();
    }
    kind_icon(&block.kind)
        .large()
        .text_color(white())
        .into_any_element()
}

/// Problems visible before the session runs.
pub fn static_warning(session: &Session, block: &Block) -> Option<String> {
    match &block.kind {
        BlockKind::Recorder(_) if session.inputs_of(block.id).is_empty() => {
            Some("No input connected".into())
        }
        BlockKind::OutputDevice(_) if crate::editor::has_feedback_risk(session) => Some(
            "Monitoring a microphone through speakers can cause feedback. Use headphones.".into(),
        ),
        BlockKind::Application(p) if p.app.is_none() => Some("Choose an application".into()),
        BlockKind::Application(_) | BlockKind::SystemAudio => {
            let caps = ar_capture::capabilities();
            (!caps.app_capture).then(|| caps.reason.unwrap_or_default())
        }
        _ => None,
    }
}
