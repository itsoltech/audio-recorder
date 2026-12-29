//! Application assets: extra Lucide icons (ISC license) embedded in the
//! binary, falling back to the default GPUI Kit assets.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*]
    };
}

const ICONS: &[(&str, &[u8])] = icons![
    "app-window",
    "audio-lines",
    "cassette-tape",
    "chart-no-axes-column",
    "fold-vertical",
    "focus",
    "circle-dot",
    "file-down",
    "gauge",
    "magnet",
    "maximize-2",
    "minimize-2",
    "monitor",
    "pencil",
    "power",
    "shrink",
    "sliders-horizontal",
    "sliders-vertical",
    "spline",
    "speaker",
    "unfold-vertical",
    "volume-2",
    "wand-sparkles",
    "workflow",
    "crop",
    "scissors",
    "trending-up",
    "trending-down",
    "volume-x",
    "zoom-out",
    "zoom-in",
    "rotate-ccw",
    "skip-back",
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(name) = path.strip_prefix("icons/").and_then(|p| p.strip_suffix(".svg"))
            && let Some((_, bytes)) = ICONS.iter().find(|(n, _)| *n == name)
        {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut out = gpui_kit::assets::Assets.list(path)?;
        if path.trim_end_matches('/') == "icons" || path.is_empty() {
            out.extend(
                ICONS
                    .iter()
                    .map(|(n, _)| SharedString::from(format!("icons/{n}.svg"))),
            );
        }
        Ok(out)
    }
}
