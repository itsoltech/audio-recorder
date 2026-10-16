//! Status LEDs, the tape counter display and level bars.

use gpui_kit::component::{ActiveTheme, StyledExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme;

/// A round status light, 7 px by default.
#[derive(IntoElement)]
pub struct Led {
    color: Hsla,
    style: StyleRefinement,
}

impl Led {
    pub fn new(color: impl Into<Hsla>) -> Self {
        Self {
            color: color.into(),
            style: StyleRefinement::default(),
        }
    }
}

impl Styled for Led {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Led {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .size(px(7.))
            .flex_none()
            .rounded_full()
            .bg(self.color)
            .refine_style(&self.style)
    }
}

/// Amber digits on a black display, like the counter of a tape machine;
/// `dim` while the tape stands. Text size and padding are the caller's.
#[derive(IntoElement)]
pub struct TapeCounter {
    dim: bool,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl TapeCounter {
    pub fn new() -> Self {
        Self {
            dim: false,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    pub fn dim(mut self, dim: bool) -> Self {
        self.dim = dim;
        self
    }
}

impl Styled for TapeCounter {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for TapeCounter {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for TapeCounter {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = theme::console(cx);
        div()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(4.))
            .bg(c.counter_bg)
            .border_1()
            .border_color(black())
            .font_family(cx.theme().mono_font_family.clone())
            .font_weight(FontWeight::MEDIUM)
            .text_color(c.counter_text)
            .when(self.dim, |d| d.text_color(c.counter_text.opacity(0.5)))
            .refine_style(&self.style)
            .children(self.children)
    }
}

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
