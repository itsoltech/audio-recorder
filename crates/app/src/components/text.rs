//! Text elements shared by the panels.

use gpui_kit::component::{ActiveTheme, StyledExt, h_flex};
use gpui_kit::*;

use super::InfoTip;

/// Name of a window or a module in the condensed face, 15 px by default.
#[derive(IntoElement)]
pub struct Title {
    text: SharedString,
    style: StyleRefinement,
}

impl Title {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            style: StyleRefinement::default(),
        }
    }
}

impl Styled for Title {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Title {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .font_family(crate::theme::CONDENSED)
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(15.))
            .refine_style(&self.style)
            .child(self.text)
    }
}

/// Small uppercase heading above a group of controls.
#[derive(IntoElement)]
pub struct SectionTitle {
    title: SharedString,
    help: Option<&'static str>,
    style: StyleRefinement,
}

impl SectionTitle {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            help: None,
            style: StyleRefinement::default(),
        }
    }

    /// Adds an (i) icon explaining the section.
    pub fn help(mut self, text: &'static str) -> Self {
        self.help = Some(text);
        self
    }
}

impl Styled for SectionTitle {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for SectionTitle {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let info = self
            .help
            .map(|text| InfoTip::new(ElementId::Name(format!("info-{}", self.title).into()), text));
        h_flex()
            .gap_1()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(cx.theme().muted_foreground)
            .refine_style(&self.style)
            .child(self.title.to_uppercase())
            .children(info)
    }
}

/// Secondary text: notes, counters and metadata.
#[derive(IntoElement)]
pub struct Hint {
    text: SharedString,
    style: StyleRefinement,
}

impl Hint {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            style: StyleRefinement::default(),
        }
    }
}

impl Styled for Hint {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Hint {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .refine_style(&self.style)
            .child(self.text)
    }
}

/// A label on the left and its current value on the right.
#[derive(IntoElement)]
pub struct LabeledValue {
    label: SharedString,
    value: SharedString,
    help: Option<&'static str>,
    style: StyleRefinement,
}

impl LabeledValue {
    pub fn new(label: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            help: None,
            style: StyleRefinement::default(),
        }
    }

    /// Adds an (i) icon after the label.
    pub fn help(mut self, text: &'static str) -> Self {
        self.help = Some(text);
        self
    }
}

impl Styled for LabeledValue {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for LabeledValue {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let info = self
            .help
            .map(|text| InfoTip::new(ElementId::Name(format!("info-{}", self.label).into()), text));
        h_flex()
            .justify_between()
            .text_sm()
            .refine_style(&self.style)
            .child(h_flex().gap_1().child(self.label).children(info))
            .child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .text_color(crate::theme::console(cx).value)
                    .child(self.value),
            )
    }
}
