//! The app's own menu, in the Console look: a tape label names what the
//! menu acts on, the highlighted entry gets an amber bar, and every entry
//! has a one-key shortcut shown as a key cap. Arrow keys, Enter and Escape
//! work as in any menu; a click elsewhere closes it.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme::{self, ModuleSurface as _};

type Action = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct MenuEntry {
    label: SharedString,
    icon: Icon,
    /// Key that runs the entry while the menu is open, and its cap text.
    key: Option<(&'static str, &'static str)>,
    danger: bool,
    disabled: bool,
    action: Action,
}

impl MenuEntry {
    pub fn new(
        label: impl Into<SharedString>,
        icon: impl Into<Icon>,
        action: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            icon: icon.into(),
            key: None,
            danger: false,
            disabled: false,
            action: Rc::new(action),
        }
    }

    /// `key` as GPUI names it (e.g. "p", "backspace"), `cap` as shown.
    pub fn key(mut self, key: &'static str, cap: &'static str) -> Self {
        self.key = Some((key, cap));
        self
    }

    /// Destructive: shown in the record red.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

enum Line {
    Entry(Box<MenuEntry>),
    Separator,
}

pub struct ConsoleMenu {
    title: SharedString,
    detail: Option<SharedString>,
    lines: Vec<Line>,
    selected: Option<usize>,
    focus: FocusHandle,
}

impl EventEmitter<DismissEvent> for ConsoleMenu {}

impl Focusable for ConsoleMenu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ConsoleMenu {
    pub fn new(title: impl Into<SharedString>, detail: Option<SharedString>, cx: &mut App) -> Self {
        Self {
            title: title.into(),
            detail,
            lines: Vec::new(),
            selected: None,
            focus: cx.focus_handle(),
        }
    }

    pub fn entry(mut self, entry: MenuEntry) -> Self {
        self.lines.push(Line::Entry(Box::new(entry)));
        self
    }

    pub fn separator(mut self) -> Self {
        self.lines.push(Line::Separator);
        self
    }

    fn enabled(&self, ix: usize) -> bool {
        matches!(self.lines.get(ix), Some(Line::Entry(e)) if !e.disabled)
    }

    fn run(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Line::Entry(entry)) = self.lines.get(ix) else { return };
        if entry.disabled {
            return;
        }
        let action = entry.action.clone();
        cx.emit(DismissEvent);
        action(window, cx);
    }

    /// Moves the highlight to the next enabled entry in `step` direction.
    fn step(&mut self, step: isize, cx: &mut Context<Self>) {
        let n = self.lines.len() as isize;
        let mut ix = self
            .selected
            .map_or(if step > 0 { -1 } else { n }, |i| i as isize);
        for _ in 0..n {
            ix = (ix + step).rem_euclid(n);
            if self.enabled(ix as usize) {
                self.selected = Some(ix as usize);
                cx.notify();
                return;
            }
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.modified() {
            return;
        }
        match k.key.as_str() {
            "up" => self.step(-1, cx),
            "down" => self.step(1, cx),
            "enter" | "space" => {
                if let Some(ix) = self.selected {
                    self.run(ix, window, cx);
                }
            }
            "escape" => cx.emit(DismissEvent),
            key => {
                let hit = self.lines.iter().position(|l| {
                    matches!(l, Line::Entry(e) if e.key.is_some_and(|(k, _)| k == key || (k == "backspace" && key == "delete")))
                });
                if let Some(ix) = hit {
                    self.run(ix, window, cx);
                }
            }
        }
        cx.stop_propagation();
    }
}

impl Render for ConsoleMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let mono = theme.mono_font_family.clone();
        let rows: Vec<AnyElement> = self
            .lines
            .iter()
            .enumerate()
            .map(|(ix, line)| match line {
                Line::Separator => div()
                    .h(px(1.))
                    .mx(px(4.))
                    .my(px(3.))
                    .bg(c.module_line)
                    .into_any_element(),
                Line::Entry(e) => {
                    let on = self.selected == Some(ix) && !e.disabled;
                    let tone = if e.disabled {
                        theme.muted_foreground.opacity(0.6)
                    } else if e.danger {
                        c.record
                    } else {
                        theme.foreground
                    };
                    let icon_tone = if e.disabled || e.danger || !on { tone } else { c.value };
                    h_flex()
                        .id(("menu-entry", ix))
                        .relative()
                        .h(px(30.))
                        .px(px(10.))
                        .gap(px(10.))
                        .rounded(px(5.))
                        .text_color(tone)
                        .when(on, |d| d.bg(c.value.opacity(0.12)))
                        .when(!e.disabled, |d| {
                            d.cursor_pointer()
                                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                    if *hovered {
                                        this.selected = Some(ix);
                                        cx.notify();
                                    }
                                }))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, window, cx| this.run(ix, window, cx)))
                        })
                        // The amber bar of the highlighted entry.
                        .when(on, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(7.))
                                    .bottom(px(7.))
                                    .w(px(2.))
                                    .rounded_full()
                                    .bg(if e.danger { c.record } else { c.value }),
                            )
                        })
                        .child(e.icon.clone().small().text_color(icon_tone))
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(e.label.clone()),
                        )
                        .when_some(e.key, |d, (_, cap)| {
                            d.child(
                                div()
                                    .min_w(px(20.))
                                    .h(px(18.))
                                    .px(px(4.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(3.))
                                    .border_1()
                                    .border_color(c.module_line)
                                    .bg(c.canvas)
                                    .font_family(mono.clone())
                                    .text_size(px(10.))
                                    .text_color(theme.muted_foreground)
                                    .child(cap),
                            )
                        })
                        .into_any_element()
                }
            })
            .collect();
        v_flex()
            .id("console-menu")
            .key_context("ConsoleMenu")
            .track_focus(&self.focus)
            .occlude()
            .w(px(248.))
            .p(px(6.))
            .gap(px(1.))
            .rounded(px(8.))
            .module_surface(&c)
            .shadow_lg()
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .child(
                v_flex()
                    .px(px(6.))
                    .pt(px(4.))
                    .pb(px(7.))
                    .gap(px(4.))
                    .child(theme::tape(self.title.clone(), false, &c).max_w_full())
                    .when_some(self.detail.clone(), |d, detail| {
                        d.child(
                            div()
                                .font_family(mono.clone())
                                .text_size(px(10.))
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(detail),
                        )
                    }),
            )
            .child(div().h(px(1.)).mx(px(4.)).mb(px(3.)).bg(c.module_line))
            .children(rows)
    }
}

/// Draws an open menu above everything, at `position` (window
/// coordinates), kept inside the window.
pub fn overlay(menu: &Entity<ConsoleMenu>, position: Point<Pixels>) -> impl IntoElement {
    deferred(
        anchored()
            .position(position)
            .snap_to_window_with_margin(px(8.))
            .child(menu.clone()),
    )
    .with_priority(1)
}

/// Opens `menu` and focuses it; `clear` runs when it closes.
pub fn open<V: 'static>(
    menu: impl FnOnce(&mut App) -> ConsoleMenu,
    window: &mut Window,
    cx: &mut Context<V>,
    clear: impl Fn(&mut V, &mut Context<V>) + 'static,
) -> (Entity<ConsoleMenu>, Subscription) {
    let entity = cx.new(|cx| menu(cx));
    entity.read(cx).focus.clone().focus(window, cx);
    let sub = cx.subscribe(&entity, move |this, _, _: &DismissEvent, cx| {
        clear(this, cx);
        cx.notify();
    });
    (entity, sub)
}
