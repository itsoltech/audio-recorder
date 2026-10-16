//! (i) icons that explain a control while hovered.

use std::time::Duration;

use gpui_kit::component::hover_card::HoverCard;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, StyledExt, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Width of the explanation card.
const CARD_WIDTH: f32 = 280.0;

/// An (i) icon; hovering it shows `paragraphs` in a card below, aligned to
/// the icon's right edge so it opens towards the window's centre.
#[derive(IntoElement)]
pub struct InfoTip {
    id: ElementId,
    title: Option<SharedString>,
    paragraphs: Vec<SharedString>,
    style: StyleRefinement,
}

impl InfoTip {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self::paragraphs(id, [text])
    }

    pub fn paragraphs<S: Into<SharedString>>(
        id: impl Into<ElementId>,
        paragraphs: impl IntoIterator<Item = S>,
    ) -> Self {
        Self {
            id: id.into(),
            title: None,
            paragraphs: paragraphs.into_iter().map(Into::into).collect(),
            style: StyleRefinement::default(),
        }
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }
}

impl Styled for InfoTip {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for InfoTip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            title,
            paragraphs,
            style,
        } = self;
        div().flex().refine_style(&style).child(
            HoverCard::new(id)
                .anchor(Anchor::TopRight)
                .open_delay(Duration::from_millis(250))
                .trigger(
                    Icon::new(IconName::Info)
                        .small()
                        .text_color(cx.theme().muted_foreground),
                )
                .content(move |_, _, _| {
                    v_flex()
                        .w(px(CARD_WIDTH))
                        .gap_2()
                        .text_sm()
                        .when_some(title.clone(), |d, t| {
                            d.child(div().font_weight(FontWeight::SEMIBOLD).child(t))
                        })
                        .children(paragraphs.iter().map(|p| div().child(p.clone())))
                }),
        )
    }
}
