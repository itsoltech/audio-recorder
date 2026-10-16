//! Controls for picking one value out of several.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, StyledExt, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::Hint;

type OnSelect = Rc<dyn Fn(&usize, &mut Window, &mut App)>;
type OnClick = Box<dyn Fn(&mut Window, &mut App)>;

/// Small buttons in a wrapping row; the current choice is highlighted.
/// `on_select` receives the index of the clicked option.
#[derive(IntoElement)]
pub struct ChoiceButtons {
    id: SharedString,
    options: Vec<(SharedString, bool)>,
    disabled: bool,
    on_select: Option<OnSelect>,
    style: StyleRefinement,
}

impl ChoiceButtons {
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            options: Vec::new(),
            disabled: false,
            on_select: None,
            style: StyleRefinement::default(),
        }
    }

    pub fn option(mut self, label: impl Into<SharedString>, selected: bool) -> Self {
        self.options.push((label.into(), selected));
        self
    }

    pub fn on_select(mut self, f: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(f));
        self
    }
}

impl Disableable for ChoiceButtons {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for ChoiceButtons {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for ChoiceButtons {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let id = self.id;
        let on_select = self.on_select;
        let disabled = self.disabled;
        h_flex()
            .flex_wrap()
            .gap_1()
            .refine_style(&self.style)
            .children(
                self.options
                    .into_iter()
                    .enumerate()
                    .map(|(i, (label, selected))| {
                        let on_select = on_select.clone();
                        Button::new(ElementId::NamedInteger(id.clone(), i as u64))
                            .label(label)
                            .small()
                            .disabled(disabled)
                            .when(selected, ButtonVariants::primary)
                            .when_some(on_select, |b, f| {
                                b.on_click(move |_, window, cx| f(&i, window, cx))
                            })
                    }),
            )
    }
}

/// A clickable row of a list of choices: optional icon, label and a short
/// detail on the right.
#[derive(IntoElement)]
pub struct OptionRow {
    id: ElementId,
    label: SharedString,
    detail: Option<SharedString>,
    icon: Option<Arc<Image>>,
    selected: bool,
    on_click: Option<OnClick>,
    style: StyleRefinement,
}

impl OptionRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            detail: None,
            icon: None,
            selected: false,
            on_click: None,
            style: StyleRefinement::default(),
        }
    }

    pub fn detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(Into::into);
        self
    }

    pub fn icon(mut self, icon: Option<Arc<Image>>) -> Self {
        self.icon = icon;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn on_click(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }
}

impl Styled for OptionRow {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for OptionRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .id(self.id)
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .when(self.selected, |d| {
                d.bg(theme.accent).text_color(theme.accent_foreground)
            })
            .hover(|d| d.bg(theme.muted))
            .refine_style(&self.style)
            .when_some(self.on_click, |d, f| {
                d.on_click(move |_, window, cx| f(window, cx))
            })
            .when_some(self.icon, |d, i| d.child(img(i).size(px(18.))))
            .child(div().flex_1().text_sm().truncate().child(self.label))
            .when_some(self.detail, |d, t| d.child(Hint::new(t)))
    }
}
