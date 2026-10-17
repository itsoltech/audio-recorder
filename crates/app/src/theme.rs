//! The Console look: embedded fonts, the dark and light theme, and the
//! colors of studio hardware the theme has no keys for (masking tape,
//! LEDs, the tape counter).

use std::borrow::Cow;

use gpui_kit::component::{ActiveTheme, Theme, ThemeRegistry};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Barlow and Martian Mono are under the SIL Open Font License, Permanent
/// Marker under the Apache License 2.0; the licenses are next to the files.
const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Barlow-Regular.ttf"),
    include_bytes!("../assets/fonts/Barlow-Medium.ttf"),
    include_bytes!("../assets/fonts/Barlow-SemiBold.ttf"),
    include_bytes!("../assets/fonts/BarlowSemiCondensed-SemiBold.ttf"),
    include_bytes!("../assets/fonts/BarlowSemiCondensed-Bold.ttf"),
    include_bytes!("../assets/fonts/MartianMono-Regular.ttf"),
    include_bytes!("../assets/fonts/MartianMono-Medium.ttf"),
    include_bytes!("../assets/fonts/PermanentMarker-Regular.ttf"),
];

/// Hand-written module labels, as on masking tape.
pub const MARKER: &str = "Permanent Marker";
/// Session name, module names in the inspector and section headings.
pub const CONDENSED: &str = "Barlow Semi Condensed";

/// Registers the fonts and makes the Console themes the light and dark
/// themes; `crate::apply_theme` then picks one.
pub fn install(cx: &mut App) {
    let fonts = FONTS.iter().map(|b| Cow::Borrowed(*b)).collect();
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        tracing::warn!("loading fonts: {e}");
    }
    for family in ["Barlow", CONDENSED, "Martian Mono", MARKER] {
        let text = cx.text_system();
        let resolved = text.get_font_for_id(text.resolve_font(&font(family)));
        if resolved.as_ref().is_none_or(|f| f.family.as_ref() != family) {
            tracing::warn!("font {family} unavailable, got {:?}", resolved.map(|f| f.family));
        }
    }
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(e) = registry.load_themes_from_str(include_str!("../assets/theme/console.json")) {
        tracing::error!("loading theme: {e}");
        return;
    }
    tracing::info!(
        "themes: {:?}",
        registry
            .sorted_themes()
            .iter()
            .map(|t| t.name.clone())
            .collect::<Vec<_>>()
    );
    let dark = registry.themes().get("Console Dark").cloned();
    let light = registry.themes().get("Console Light").cloned();
    let theme = Theme::global_mut(cx);
    if let Some(dark) = dark {
        theme.dark_theme = dark;
    }
    if let Some(light) = light {
        theme.light_theme = light;
    }
}

/// Colors of the studio hardware drawn by the app itself.
pub struct Console {
    pub tape: Hsla,
    pub tape_ink: Hsla,
    pub module: Hsla,
    pub module_line: Hsla,
    pub canvas: Hsla,
    pub grid_dot: Hsla,
    pub wire: Hsla,
    pub port: Hsla,
    pub led_green: Hsla,
    pub led_amber: Hsla,
    pub led_red: Hsla,
    pub led_off: Hsla,
    pub counter_bg: Hsla,
    pub counter_text: Hsla,
    pub record: Hsla,
    /// Parameter values, like the readouts of a console.
    pub value: Hsla,
}

fn hex(v: u32) -> Hsla {
    rgb(v).into()
}

#[expect(
    clippy::unreadable_literal,
    reason = "colors are RGB hex codes, as in the theme file"
)]
pub fn console(cx: &App) -> Console {
    if cx.theme().is_dark() {
        Console {
            tape: hex(0xE8DDBF),
            tape_ink: hex(0x2A2622),
            module: hex(0x2A2D31),
            module_line: hex(0x3A3E44),
            canvas: hex(0x1F2124),
            grid_dot: hex(0x34373C),
            wire: hex(0x6B7078),
            port: hex(0x7C8189),
            led_green: hex(0x5BD18B),
            led_amber: hex(0xFFB224),
            led_red: hex(0xFF5A4E),
            led_off: hex(0x3A3E44),
            counter_bg: hex(0x0F1012),
            counter_text: hex(0xFFB224),
            record: hex(0xFF5A4E),
            value: hex(0xFFB224),
        }
    } else {
        Console {
            tape: hex(0xE9D8A6),
            tape_ink: hex(0x2A2622),
            module: hex(0xF5F5F3),
            module_line: hex(0xC3C5C1),
            canvas: hex(0xE4E5E2),
            grid_dot: hex(0xC9CBC7),
            wire: hex(0x8A8E93),
            port: hex(0x8A8E93),
            led_green: hex(0x2E9E5B),
            led_amber: hex(0xE8920C),
            led_red: hex(0xE0483C),
            led_off: hex(0xD0D2CE),
            counter_bg: hex(0x1E2023),
            counter_text: hex(0xFFB224),
            record: hex(0xE0483C),
            value: hex(0x9A5B00),
        }
    }
}

/// Color between `a` (t = 0) and `b` (t = 1), mixed in RGB.
pub fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    let (a, b) = (a.to_rgb(), b.to_rgb());
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
    .into()
}

/// The face of a module: its color and outline. Radius and padding are
/// the caller's.
pub trait ModuleSurface: Styled + Sized {
    fn module_surface(self, c: &Console) -> Self {
        self.bg(c.module).border_1().border_color(c.module_line)
    }
}

impl<T: Styled> ModuleSurface for T {}

/// The module name on a strip of masking tape.
pub fn tape(text: impl Into<SharedString>, faded: bool, c: &Console) -> Div {
    div()
        .px(px(6.))
        .pt(px(2.))
        .pb(px(1.))
        .rounded(px(1.))
        .bg(c.tape)
        .text_color(c.tape_ink)
        .font_family(MARKER)
        .text_size(px(14.))
        .line_height(px(17.))
        .truncate()
        .shadow_xs()
        .when(faded, |d| d.opacity(0.45))
        .child(text.into())
}
