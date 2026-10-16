//! Shared look of modules: status colors, icons, labels, subtitles and
//! static warnings.

use ar_graph::{AppRef, Block, BlockKind, ChannelSel, DeviceRef, Session};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::*;

use crate::state::AppState;
use crate::theme::Console;

#[expect(clippy::unreadable_literal, reason = "an RGB hex code")]
pub fn ok_color() -> Hsla {
    rgb(0x3cc477).into()
}

#[expect(clippy::unreadable_literal, reason = "an RGB hex code")]
pub fn warn_color() -> Hsla {
    rgb(0xf0a020).into()
}

#[expect(clippy::unreadable_literal, reason = "an RGB hex code")]
pub fn error_color() -> Hsla {
    rgb(0xef4b4b).into()
}

/// "1 take", "4 takes".
pub fn plural(n: usize, word: &str) -> String {
    if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
}

/// State of a session in words, and the color of its LED.
pub fn session_status(running: bool, errors: usize, waiting: usize, c: &Console) -> (String, Hsla) {
    if !running {
        ("Stopped".into(), c.led_off)
    } else if errors > 0 {
        (format!("{} with errors", plural(errors, "module")), c.led_red)
    } else if waiting > 0 {
        (format!("Waiting for {}", plural(waiting, "source")), c.led_amber)
    } else {
        ("Running".into(), c.led_green)
    }
}

/// Name written on the module when the user has not given one.
pub fn default_label(block: &Block) -> String {
    match &block.kind {
        BlockKind::Application(p) => p
            .app
            .as_ref().map_or_else(|| "App".into(), |a| a.display_name.clone()),
        BlockKind::SystemAudio => "System".into(),
        BlockKind::InputDevice(_) => "Input".into(),
        BlockKind::OutputDevice(_) => "Monitor".into(),
        BlockKind::Volume(_) => "Gain".into(),
        BlockKind::Meter => "Meter".into(),
        BlockKind::Limiter(_) => "Limiter".into(),
        BlockKind::Compressor(_) => "Comp".into(),
        BlockKind::Eq5(_) => "EQ".into(),
        BlockKind::SpeechDenoise(_) => "Denoise".into(),
        BlockKind::Recorder(_) => "Take".into(),
    }
}

/// Name on the module's tape label.
pub fn block_label(block: &Block) -> String {
    block
        .name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| default_label(block))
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
        // The label already shows the app's name unless the user renamed it.
        BlockKind::Application(p) => match &p.app {
            Some(a) if block_label(block) != a.display_name => a.display_name.clone(),
            Some(_) => block.kind.title().into(),
            None => "Choose an app".into(),
        },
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
        BlockKind::Meter => "Peak and RMS".into(),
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

/// Icon of the captured application, for Application modules.
pub fn app_icon(block: &Block, cx: &App) -> Option<std::sync::Arc<Image>> {
    let BlockKind::Application(p) = &block.kind else {
        return None;
    };
    AppState::global(cx).read(cx).app_icon(p.app.as_ref()?)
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
