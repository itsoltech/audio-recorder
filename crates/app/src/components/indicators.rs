//! Status dots and level bars.

use gpui_kit::component::{ActiveTheme, StyledExt};
use gpui_kit::*;

/// Colored dot showing the state of a block or session, 10 px by default.
#[derive(IntoElement)]
pub struct StatusDot {
    color: Hsla,
    style: StyleRefinement,
}

impl StatusDot {
    pub fn new(color: impl Into<Hsla>) -> Self {
        Self {
            color: color.into(),
            style: StyleRefinement::default(),
        }
    }
}

impl Styled for StatusDot {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for StatusDot {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .size(px(10.))
            .rounded_full()
            .bg(self.color)
            .refine_style(&self.style)
    }
}

/// Horizontal level meter: a track filled up to `position` (0..1). The
/// height is set by the caller.
#[derive(IntoElement)]
pub struct LevelBar {
    position: f32,
    fill: Hsla,
    track: Option<Hsla>,
    style: StyleRefinement,
}

impl LevelBar {
    pub fn new(position: f32, fill: impl Into<Hsla>) -> Self {
        Self {
            position: position.clamp(0.0, 1.0),
            fill: fill.into(),
            track: None,
            style: StyleRefinement::default(),
        }
    }

    /// Track color; the theme's muted color by default.
    pub fn track(mut self, color: impl Into<Hsla>) -> Self {
        self.track = Some(color.into());
        self
    }
}

impl Styled for LevelBar {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for LevelBar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .w_full()
            .rounded_sm()
            .bg(self.track.unwrap_or(cx.theme().muted))
            .refine_style(&self.style)
            .child(
                div()
                    .h_full()
                    .w(relative(self.position))
                    .rounded_sm()
                    .bg(self.fill),
            )
    }
}
