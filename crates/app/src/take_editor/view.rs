use super::*;
use crate::components::{ChoiceButtons, Hint, SectionTitle, TapeCounter, Title, buttons::key_button};
use crate::{live::format_clock, theme};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;

const TOOLBAR: f32 = 48.;
const TRANSPORT: f32 = 56.;
const FOOTER: f32 = 56.;
pub(super) const RACK_HEIGHT: f32 = 248.;

const FORMATS: [RecordFormat; 5] = [
    RecordFormat::Wav { bits: 24 },
    RecordFormat::Wav { bits: 16 },
    RecordFormat::Flac { bits: 24 },
    RecordFormat::Flac { bits: 16 },
    RecordFormat::Opus { bitrate_kbps: 128 },
];

pub(super) fn stamp(frame: u64) -> String {
    format!("{}.{:03}", format_clock(frame as f64 / RATE as f64), frame % RATE * 1000 / RATE)
}

fn rule(cx: &App) -> Div {
    div()
        .h(px(18.))
        .w(px(1.))
        .mx(px(4.))
        .bg(theme::console(cx).module_line)
}

fn button(id: &'static str, icon: Lucide, tip: &'static str) -> Button {
    Button::new(id).small().ghost().icon(icon).tooltip(tip)
}

fn shortcut(macos: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") { macos } else { other }
}

impl TakeEditor {
    fn key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(h) = &self.history else { return };
        let m = ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        let frames = h.now.timeline.frames();
        if (self.busy.is_some() && key != "space")
            || (self.rack.dirty() && !matches!(key, "space" | "l"))
            || ev.is_held
            || m.alt
            || m.function
        {
            return;
        }
        if m.platform || m.control {
            match key {
                "z" => self.change(if m.shift { Change::Redo } else { Change::Undo }, cx),
                "a" => self.select(Some(0..frames), 0, cx),
                "e" => self.export(window, cx),
                _ => return,
            }
        } else {
            match key {
                "f" if !self.rack.live.editing() => {
                    self.rack.open = !self.rack.open;
                    cx.notify();
                }
                "space" => self.play(cx),
                "l" => self.toggle_repeat(cx),
                "escape" => self.select(None, h.now.cursor, cx),
                "backspace" | "delete" if h.now.selection.is_some() => self.change(Change::Apply(Edit::Cut), cx),
                "left" | "right" => {
                    let step = if m.shift { RATE / 100 } else { RATE };
                    let next = if key == "left" {
                        h.now.cursor.saturating_sub(step)
                    } else {
                        h.now.cursor.saturating_add(step)
                    };
                    self.seek(next, cx);
                }
                _ => return,
            }
        }
        cx.stop_propagation();
    }

    fn header(&self, name: String, cx: &Context<Self>) -> impl IntoElement + use<> {
        let h = self.history.as_ref();
        let busy = self.busy.is_some() || self.rack.dirty() || self.rack.live.editing();
        let edited = h.is_some_and(|h| h.now.saved().is_some());
        TitleBar::new()
            .h(px(BAR))
            .pr_4()
            .bg(cx.theme().title_bar)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(Title::new("Edit recording"))
                    .child(rule(cx))
                    .child(div().min_w_0().flex_1().truncate().child(name))
                    .when(edited, |b| {
                        b.child(
                            Hint::new(if self.rack.live.unsaved.is_some() {
                                "Unsaved settings"
                            } else if self.rack.live.editing() {
                                "Editing plug-in"
                            } else if self.rack.dirty() {
                                "Unapplied settings"
                            } else {
                                "Edits saved"
                            })
                            .text_sm(),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_1()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                button("undo", Lucide::Undo2, shortcut("Undo (⌘Z)", "Undo (Ctrl+Z)"))
                                    .disabled(busy || !h.is_some_and(History::can_undo))
                                    .on_click(cx.listener(|this, _, _, cx| this.change(Change::Undo, cx))),
                            )
                            .child(
                                button("redo", Lucide::Redo2, shortcut("Redo (⇧⌘Z)", "Redo (Ctrl+Shift+Z)"))
                                    .disabled(busy || !h.is_some_and(History::can_redo))
                                    .on_click(cx.listener(|this, _, _, cx| this.change(Change::Redo, cx))),
                            )
                            .child(
                                button("restore", Lucide::RotateCcw, "Remove all edits. You can undo this.")
                                    .label("Restore original")
                                    .disabled(busy || !edited)
                                    .on_click(cx.listener(|this, _, _, cx| this.change(Change::Reset, cx))),
                            ),
                    ),
            )
    }

    fn tools(&self, h: &History, cx: &Context<Self>) -> Div {
        let selected = h.now.selection.is_some();
        let len = h.now.range().end - h.now.range().start;
        let busy = self.busy.is_some() || self.rack.dirty() || self.rack.live.editing();
        let partial = selected && len < h.now.timeline.frames();
        let tool = |icon, label, tip, edit, enabled: bool| {
            button(label, icon, tip)
                .label(label)
                .disabled(busy || !enabled)
                .on_click(cx.listener(move |this, _, _, cx| this.change(Change::Apply(edit), cx)))
        };
        let zoom = self.waveform.read(cx).scale();
        h_flex()
            .w_full()
            .h(px(TOOLBAR))
            .flex_none()
            .px_4()
            .gap_1()
            .child(tool(Lucide::Crop, "Trim", "Keep only the selection", Edit::Trim, partial))
            .child(tool(
                Lucide::Scissors,
                "Cut",
                shortcut("Remove the selection (⌫)", "Remove the selection (Delete)"),
                Edit::Cut,
                partial,
            ))
            .child(rule(cx))
            .child(tool(Lucide::VolumeX, "Mute", "Silence the selection", Edit::Mute, selected))
            .child(tool(
                Lucide::TrendingUp,
                "Fade in",
                "Fade from silence across the selection",
                Edit::FadeIn,
                selected && len >= 2,
            ))
            .child(tool(
                Lucide::TrendingDown,
                "Fade out",
                "Fade to silence across the selection",
                Edit::FadeOut,
                selected && len >= 2,
            ))
            .child(
                button("normalize", Lucide::AudioLines, "Set the peak of the selection or full edit to −1 dBFS")
                    .label("Normalize")
                    .disabled(busy || !self.rack.ready(&h.now.timeline))
                    .on_click(cx.listener(|this, _, _, cx| this.normalize(cx))),
            )
            .child(
                button("effects", Lucide::SlidersHorizontal, "Show or hide effects (F)")
                    .label("Effects")
                    .selected(self.rack.open)
                    .disabled(self.rack.dirty() || self.rack.live.editing())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.rack.open = !this.rack.open;
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(
                button("zoom-out", Lucide::ZoomOut, "Zoom out")
                    .disabled(zoom <= 1.)
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(0.5, cx))),
            )
            .child(
                Button::new("zoom")
                    .small()
                    .ghost()
                    .w(px(52.))
                    .label(format!("{zoom:.0}×"))
                    .tooltip("Show entire recording")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(0., cx))),
            )
            .child(
                button("zoom-in", Lucide::ZoomIn, "Zoom in")
                    .disabled(zoom >= (h.now.timeline.frames() as f64 / 8.).clamp(1., 256.))
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(2., cx))),
            )
    }

    fn zoom(&self, by: f64, cx: &mut Context<Self>) {
        self.waveform.update(cx, |w, cx| w.zoom(by, cx));
        cx.notify();
    }

    fn transport(&self, h: &History, playing: bool, cx: &Context<Self>) -> Div {
        let now = &h.now;
        let end = now.timeline.frames();
        let (play, icon) = if playing {
            ("Pause", IconName::Pause)
        } else if self.rack.dirty() {
            ("Preview", IconName::Play)
        } else {
            ("Play", IconName::Play)
        };
        h_flex()
            .w_full()
            .h(px(TRANSPORT))
            .flex_none()
            .gap_2()
            .px_4()
            .child(
                button("rewind", Lucide::SkipBack, "Go to start")
                    .on_click(cx.listener(|this, _, _, cx| this.seek(0, cx))),
            )
            .child(
                key_button("play-edit", play, icon, !self.rack.dirty(), cx)
                    .justify_center()
                    .w(px(96.))
                    .tooltip(|window, cx| Tooltip::new("Play or pause (Space)").build(window, cx))
                    .when_else(
                        !self.rack.playable(&h.now.timeline) || self.busy.is_some() && !playing,
                        |b| b.opacity(0.5),
                        |b| b.on_click(cx.listener(|this, _, _, cx| this.play(cx))),
                    ),
            )
            .child(
                Button::new("loop-edit")
                    .small()
                    .label("Loop")
                    .selected(self.repeat)
                    .disabled(self.busy.is_some())
                    .tooltip("Repeat the selection or full edit (L)")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_repeat(cx))),
            )
            .child(
                TapeCounter::new()
                    .text_size(px(14.))
                    .line_height(px(22.))
                    .child(
                        h_flex().gap_2().child(stamp(now.cursor)).child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme::console(cx).counter_text.opacity(0.8))
                                .child(format!("/ {}", stamp(end))),
                        ),
                    ),
            )
            .child(div().flex_1())
            .map(|b| {
                if let Some(r) = &now.selection {
                    b.child(SectionTitle::new("Selection"))
                        .child(
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(px(12.))
                                .child(format!("{} – {}", stamp(r.start), stamp(r.end))),
                        )
                        .child(Hint::new(format!("({})", stamp(r.end - r.start))))
                        .child(
                            Button::new("clear")
                                .w(px(80.))
                                .small()
                                .label("Clear")
                                .tooltip("Clear selection (Esc)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(h) = &this.history {
                                        this.select(None, h.now.cursor, cx);
                                    }
                                })),
                        )
                } else {
                    b.child(
                        Button::new("select-all")
                            .w(px(80.))
                            .small()
                            .label("Select all")
                            .tooltip(shortcut("Select all (⌘A)", "Select all (Ctrl+A)"))
                            .on_click(cx.listener(move |this, _, _, cx| this.select(Some(0..end), 0, cx))),
                    )
                }
            })
    }

    fn footer(&self, h: &History, cx: &Context<Self>) -> Div {
        let c = theme::console(cx);
        let busy = self.busy.is_some() || self.rack.dirty() || self.rack.live.editing();
        let selected = self.export_selection;
        let current = self.format;
        let this = cx.weak_entity();
        let choice = Button::new("format")
            .small()
            .w(px(132.))
            .label(current.label())
            .icon(IconName::ChevronDown)
            .disabled(busy)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                FORMATS.into_iter().fold(menu, |menu, format| {
                    let this = this.clone();
                    menu.item(
                        PopupMenuItem::new(format.label())
                            .checked(format == current)
                            .on_click(move |_, _, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    this.format = format;
                                    cx.notify();
                                });
                            }),
                    )
                })
            });
        h_flex()
            .w_full()
            .flex_none()
            .h(px(FOOTER))
            .px_4()
            .gap_2()
            .border_t_1()
            .border_color(c.module_line)
            .bg(c.module)
            // Messages share the footer with export. Never insert a row
            // above the transport or resize the waveform during a drag.
            .child(self.status(h, cx))
            .child(
                ChoiceButtons::new("export-scope")
                    .option("Full edit", !selected)
                    .option("Selection", selected)
                    .disabled(busy || h.now.selection.is_none())
                    .on_select(cx.listener(|this, i: &usize, _, cx| {
                        this.export_selection = *i == 1;
                        cx.notify();
                    })),
            )
            .child(choice)
            .child(
                key_button(
                    "export-audio",
                    if selected { "Export selection…" } else { "Export full edit…" },
                    Lucide::FileDown,
                    false,
                    cx,
                )
                .w(px(160.))
                .justify_center()
                .tooltip(|window, cx| Tooltip::new(shortcut("Export (⌘E)", "Export (Ctrl+E)")).build(window, cx))
                .when_else(
                    busy || !self.rack.ready(&h.now.timeline),
                    |b| b.opacity(0.5),
                    |b| b.on_click(cx.listener(|this, _, w, cx| this.export(w, cx))),
                ),
            )
    }
}

impl Render for TakeEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_controls(window, cx);
        let state = AppState::global(cx);
        let s = state.read(cx);
        let entry = s.library.get(self.id);
        let title = entry.map_or_else(|| "Recording unavailable".to_string(), ar_library::RecordingEntry::title);
        let playing = s.player.is_playing(self.preview);
        let theme = cx.theme().clone();
        let content = v_flex()
            .size_full()
            .id("edit-window")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .bg(theme.background)
            .text_sm()
            .text_color(theme.foreground)
            .child(self.header(title, cx));
        let Some(h) = &self.history else {
            let path = entry.map(|r| r.path.clone());
            let saved_panel = entry
                .and_then(|entry| entry.metadata.edits.as_ref())
                .is_some_and(|t| !t.effects.is_empty());
            let below = TRANSPORT + FOOTER + if saved_panel { RACK_HEIGHT } else { 0. };
            return content.child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .px_4()
                    .pt(px(TOOLBAR))
                    .pb(px(below))
                    .child(
                        v_flex()
                            .flex_1()
                            .border_1()
                            .border_color(theme::console(cx).module_line)
                            .bg(theme::console(cx).canvas)
                            .rounded(px(6.))
                            .px_4()
                            .items_center()
                            .justify_center()
                            .gap_3()
                            .child(
                                Hint::new(
                                    self.error
                                        .clone()
                                        .unwrap_or_else(|| "Preparing waveform…".into()),
                                )
                                .text_sm(),
                            )
                            .when_some(path.filter(|_| self.busy.is_none()), |b, path| {
                                b.child(
                                    Button::new("retry")
                                        .label("Retry")
                                        .on_click(cx.listener(move |this, _, _, cx| this.load(path.clone(), cx))),
                                )
                            }),
                    ),
            );
        };
        content
            .child(self.tools(h, cx))
            .child(
                div()
                    .w_full()
                    .min_h_0()
                    .flex_1()
                    .px_4()
                    .child(self.waveform.clone()),
            )
            .child(self.transport(h, playing, cx))
            .when(self.rack.open, |d| {
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                if self.rack.live.in_panel(self.rack.index)
                    && let Some(fx) = h.now.timeline.effects.get(self.rack.index)
                {
                    let available = window.viewport_size().height - px(BAR + TOOLBAR + TRANSPORT + FOOTER + 120.);
                    return d.child(self.native_panel(fx, available, cx));
                }
                d.child(self.effects_panel(h, cx))
            })
            .child(self.footer(h, cx))
    }
}
