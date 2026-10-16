//! Buttons in the Console look, drawn by the app: the START/STOP transport
//! pill, the key that creates something, a square icon key and the quiet
//! text button next to them. Each returns a clickable element; the caller
//! adds `on_click`.

use gpui_kit::component::{ActiveTheme, Icon, Sizable};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme::{self, Console};

/// Height of every Console button.
pub const BUTTON_H: f32 = 28.0;

/// START or STOP, like the button in the session window's transport bar:
/// outlined with a dot to start, filled with a square to stop.
pub fn transport_button(id: impl Into<ElementId>, label: &str, stop: bool, c: &Console, fg: Hsla) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(BUTTON_H))
        .px(px(14.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .rounded_full()
        .cursor_pointer()
        .border_1()
        .border_color(c.record)
        .font_family(theme::CONDENSED)
        .font_weight(FontWeight::BOLD)
        .text_size(px(13.))
        .map(|d| {
            if stop {
                d.bg(c.record).text_color(white()).hover(|d| d.opacity(0.9))
            } else {
                d.text_color(fg).hover(|d| d.bg(c.record.opacity(0.12)))
            }
        })
        .child(if stop {
            div().size(px(8.)).bg(white())
        } else {
            div().size(px(8.)).rounded_full().bg(c.record)
        })
        .child(label.to_uppercase())
}

/// A labelled key with an icon, e.g. NEW SESSION: amber when `filled`,
/// otherwise outlined like a module.
pub fn key_button(id: impl Into<ElementId>, label: &str, icon: impl Into<Icon>, filled: bool, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let c = theme::console(cx);
    let (bg, fg, line) = if filled {
        (theme.primary, theme.primary_foreground, theme.primary)
    } else {
        (c.module, theme.foreground, c.module_line)
    };
    let hover = theme.accent;
    div()
        .id(id)
        .h(px(BUTTON_H))
        .pl(px(8.))
        .pr(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .bg(bg)
        .border_1()
        .border_color(line)
        .text_color(fg)
        .font_family(theme::CONDENSED)
        .font_weight(FontWeight::BOLD)
        .text_size(px(13.))
        .map(|d| if filled { d.hover(|d| d.opacity(0.9)) } else { d.hover(move |d| d.bg(hover)) })
        .child(icon.into().small().text_color(if filled { fg } else { c.value }))
        .child(label.to_uppercase())
}

/// A square key holding only an icon, e.g. the menu of a list row.
pub fn icon_key(id: impl Into<ElementId>, icon: impl Into<Icon>, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let (hover, fg, muted) = (theme.accent, theme.foreground, theme.muted_foreground);
    div()
        .id(id)
        .size(px(BUTTON_H))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(muted)
        .hover(move |d| d.bg(hover).text_color(fg))
        .child(icon.into().small())
}

/// The quiet alternative next to a transport button.
pub fn text_button(id: impl Into<ElementId>, label: &str, muted: Hsla, fg: Hsla) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(4.))
        .cursor_pointer()
        .font_family(theme::CONDENSED)
        .font_weight(FontWeight::BOLD)
        .text_size(px(12.))
        .text_color(muted)
        .hover(move |d| d.text_color(fg))
        .child(label.to_uppercase())
}
