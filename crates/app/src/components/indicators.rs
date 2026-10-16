//! Level bars.

use gpui_kit::component::{ActiveTheme, StyledExt};
use gpui_kit::*;

/// Horizontal level meter: a track filled up to `position` (0..1). The
/// height is set by the caller.
#[derive(IntoElement)]
pub struct LevelBar {
    position: f32,
    fill: Hsla,
    style: StyleRefinement,
}

impl LevelBar {
    pub fn new(position: f32, fill: impl Into<Hsla>) -> Self {
        Self {
            position: position.clamp(0.0, 1.0),
            fill: fill.into(),
            style: StyleRefinement::default(),
        }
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
            .bg(cx.theme().muted)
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
