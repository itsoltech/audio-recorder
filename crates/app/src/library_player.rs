//! Transport, waveform and markers for the selected recording.

use std::sync::Arc;
use std::time::Duration;

use ar_library::{Marker, RecordingEntry};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use uuid::Uuid;

use crate::components::buttons::key_button;
use crate::components::{Hint, Led, SectionTitle, TapeCounter, Title, Waveform, dialogs};
use crate::live::format_clock;
use crate::state::AppState;
use crate::theme;

/// Visible interval in fractions of the complete recording.
#[derive(Clone, Copy)]
struct Viewport {
    start: f64,
    zoom: u32,
}

impl Viewport {
    const FULL: Self = Self { start: 0., zoom: 1 };

    fn width(self) -> f64 {
        1. / f64::from(self.zoom)
    }

    fn end(self) -> f64 {
        self.start + self.width()
    }

    fn x(self, fraction: f64) -> f32 {
        ((fraction - self.start) / self.width()) as f32
    }

    fn center(&mut self, fraction: f64) {
        self.start = (fraction - self.width() / 2.).clamp(0., 1. - self.width());
    }

    fn zoom_to(&mut self, zoom: u32, position: f64) {
        let center = if (self.start..=self.end()).contains(&position) {
            position
        } else {
            self.start + self.width() / 2.
        };
        self.zoom = zoom.clamp(1, 64);
        self.center(center);
    }

    fn pan(&mut self, pages: f64) {
        self.start = (self.start + pages * self.width()).clamp(0., 1. - self.width());
    }
}

fn stamp(time: f64) -> String {
    let tenths = (time * 10.) as u64;
    format!("{}.{}", format_clock(time), tenths % 10)
}

fn ruler_label(seconds: f64, span: f64) -> String {
    if span <= 0. {
        "—".into()
    } else if span < 1. {
        format!("{}.{:03}", format_clock(seconds), (seconds * 1000.) as u64 % 1000)
    } else if span < 10. {
        stamp(seconds)
    } else {
        format_clock(seconds)
    }
}

pub struct LibraryPlayer {
    selected: Option<Uuid>,
    peaks: Arc<Vec<(f32, f32)>>,
    viewport: Viewport,
    follow: bool,
    pending_a: Option<f64>,
    marker: Option<usize>,
    tick: Option<Task<()>>,
    _state: Subscription,
}

impl LibraryPlayer {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            selected: None,
            peaks: Arc::default(),
            viewport: Viewport::FULL,
            follow: true,
            pending_a: None,
            marker: None,
            tick: None,
            _state: cx.observe(&AppState::global(cx), |_, _, cx| cx.notify()),
        }
    }

    pub fn select(&mut self, id: Option<Uuid>, cx: &mut Context<Self>) {
        if id == self.selected {
            return;
        }
        let state = AppState::global(cx);
        // Opening a specific take from a session may replace a different
        // recording already playing before the library window existed.
        let previous = self.selected.or_else(|| {
            let s = state.read(cx);
            s.library
                .items
                .iter()
                .find(|e| s.player.is_active(e.id))
                .map(|e| e.id)
        });
        if let Some(old) = previous.filter(|old| Some(*old) != id) {
            state.update(cx, |s, cx| {
                s.player.set_loop(old, None);
                if s.player.is_active(old) {
                    s.player.stop();
                    cx.notify();
                }
            });
        }
        self.selected = id;
        self.peaks = Arc::new(
            id.and_then(|id| state.read(cx).library.peaks(id))
                .unwrap_or_default(),
        );
        self.viewport = Viewport::FULL;
        self.follow = true;
        self.pending_a = None;
        self.marker = None;
        cx.notify();
    }

    fn seek(&mut self, seconds: f64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        crate::editor_process::will_play(cx);
        let res = AppState::global(cx).update(cx, |s, cx| {
            let Some(entry) = s.library.get(id) else { return Ok(()) };
            let end = entry.duration_ms.map_or(f64::INFINITY, |ms| ms as f64 / 1000.);
            let result = s.player.seek(id, &entry.path, seconds.clamp(0., end));
            cx.notify();
            result
        });
        self.follow = true;
        if let Err(e) = res {
            window.push_notification((NotificationType::Error, format!("Cannot seek: {e}")), cx);
        }
    }

    fn transport(entry: &RecordingEntry, position: f64, playing: bool, cx: &Context<Self>) -> Div {
        let id = entry.id;
        let path = entry.path.clone();
        let speed = AppState::global(cx).read(cx).player.speed();
        let c = theme::console(cx);
        let skip = |key, label: &'static str, seconds| {
            Button::new(key)
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.marker = None;
                    this.seek(position + seconds, window, cx);
                }))
        };
        let set_speed = |rate| {
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                AppState::global(cx).update(cx, |s, cx| {
                    s.player.set_speed(rate);
                    cx.notify();
                });
            }
        };
        let length = entry
            .duration_ms
            .map_or_else(|| "—".into(), |ms| stamp(ms as f64 / 1000.));
        let (label, icon) = if playing { ("Pause", IconName::Pause) } else { ("Play", IconName::Play) };
        h_flex()
            .gap(px(14.))
            .w_full()
            .child(
                h_flex()
                    .gap_2()
                    .flex_1()
                    .min_w_0()
                    .child(Led::new(if playing { c.led_green } else { c.port }))
                    .child(
                        Title::new(entry.title())
                            .text_size(px(17.))
                            .min_w_0()
                            .truncate(),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        key_button("edit-take", "Edit", assets::IconName::Scissors, false, cx)
                            .tooltip(|w, cx| Tooltip::new("Edit recording (E)").build(w, cx))
                            .on_click(move |_, _, cx| cx.defer(move |cx| crate::take_editor::open(id, cx))),
                    )
                    .child(skip("back-5", "−5 s", -5.))
                    .child(
                        key_button("deck-play", label, icon, true, cx)
                            .w(px(90.))
                            .justify_center()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.follow = true;
                                #[cfg(any(target_os = "macos", target_os = "windows"))]
                                if !AppState::global(cx).read(cx).player.is_playing(id) {
                                    crate::editor_process::will_play(cx);
                                }
                                let result = AppState::global(cx).update(cx, |s, cx| {
                                    let result = s.player.toggle(id, &path);
                                    cx.notify();
                                    result
                                });
                                if let Err(e) = result {
                                    window
                                        .push_notification((NotificationType::Error, format!("Cannot play: {e}")), cx);
                                }
                            })),
                    )
                    .child(skip("forward-5", "+5 s", 5.)),
            )
            .child(
                TapeCounter::new()
                    .text_size(px(14.))
                    .line_height(px(22.))
                    .child(
                        h_flex().gap_2().child(stamp(position)).child(
                            div()
                                .text_size(px(12.))
                                .text_color(c.counter_text.opacity(0.7))
                                .child(format!("/ {length}")),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        SectionTitle::new("Speed").help("Changing speed also changes pitch. Click the value to reset."),
                    )
                    .child(
                        icon_btn("slower", IconName::Minus, "Slow down")
                            .disabled(speed <= 0.5)
                            .on_click(set_speed(speed - 0.25)),
                    )
                    .child(
                        Button::new("speed")
                            .small()
                            .label(format!("{speed:.2}×"))
                            .tooltip("Reset speed")
                            .on_click(set_speed(1.)),
                    )
                    .child(
                        icon_btn("faster", IconName::Plus, "Speed up")
                            .disabled(speed >= 2.)
                            .on_click(set_speed(speed + 0.25)),
                    ),
            )
    }

    fn zoom_controls(&self, fraction: f64, cx: &Context<Self>) -> Div {
        let view = self.viewport;
        let pan = |by| {
            cx.listener(move |this, _, _, cx| {
                this.viewport.pan(by);
                this.follow = false;
                cx.notify();
            })
        };
        let zoom = |level| {
            cx.listener(move |this, _, _, cx| {
                this.viewport.zoom_to(level, fraction);
                this.follow = (this.viewport.start..=this.viewport.end()).contains(&fraction);
                cx.notify();
            })
        };
        h_flex()
            .gap_1()
            .child(SectionTitle::new("Zoom"))
            .child(
                icon_btn("pan-left", IconName::ArrowLeft, "Pan left")
                    .disabled(view.start <= 0.)
                    .on_click(pan(-0.5)),
            )
            .child(
                icon_btn("zoom-out", IconName::Minus, "Zoom out")
                    .disabled(view.zoom == 1)
                    .on_click(zoom(view.zoom / 2)),
            )
            .child(
                Button::new("zoom-reset")
                    .label(format!("{}×", view.zoom))
                    .small()
                    .tooltip("Show full recording")
                    .on_click(zoom(1)),
            )
            .child(
                icon_btn("zoom-in", IconName::Plus, "Zoom in")
                    .disabled(view.zoom >= 64)
                    .on_click(zoom(view.zoom * 2)),
            )
            .child(
                icon_btn("pan-right", IconName::ArrowRight, "Pan right")
                    .disabled(view.end() >= 1.)
                    .on_click(pan(0.5)),
            )
    }

    fn loop_controls(&self, id: Uuid, position: f64, cx: &Context<Self>) -> Div {
        let range = AppState::global(cx).read(cx).player.loop_range(id);
        let start = self.pending_a.or(range.map(|r| r.0));
        let end = range.map(|r| r.1);
        let choose_start = |time| {
            cx.listener(move |this, _, _, cx| {
                this.pending_a = time;
                AppState::global(cx).update(cx, |s, cx| {
                    s.player.set_loop(id, None);
                    cx.notify();
                });
            })
        };
        h_flex()
            .gap_1()
            .child(SectionTitle::new("Loop"))
            .child(
                Button::new("loop-a")
                    .small()
                    .tooltip("Set loop start here")
                    .label(start.map_or_else(|| "Set A".into(), |a| format!("A  {}", stamp(a))))
                    .when(start.is_some(), ButtonVariants::primary)
                    .on_click(choose_start(Some(position))),
            )
            .child(
                Button::new("loop-b")
                    .small()
                    .tooltip("Set the end after A to start looping")
                    .label(end.map_or_else(|| "Set B".into(), |b| format!("B  {}", stamp(b))))
                    .when(end.is_some(), ButtonVariants::primary)
                    .disabled(end.is_none() && start.is_none_or(|a| position < a + 0.05))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let Some(a) = start.filter(|a| position >= a + 0.05) else { return };
                        this.pending_a = None;
                        this.follow = true;
                        AppState::global(cx).update(cx, |s, cx| {
                            s.player.set_loop(id, Some((a, position)));
                            cx.notify();
                        });
                    })),
            )
            .child(
                icon_btn("clear-loop", IconName::Close, "Clear loop")
                    .disabled(start.is_none())
                    .on_click(choose_start(None)),
            )
    }

    fn marker_controls(&self, entry: &RecordingEntry, at_ms: u64, active: Option<usize>, cx: &Context<Self>) -> Div {
        let id = entry.id;
        let markers = &entry.metadata.markers;
        let count = markers.len();
        let insertion = markers.partition_point(|m| m.at_ms < at_ms);
        let existing = markers.get(insertion).is_some_and(|m| m.at_ms == at_ms);
        let jump = |target: usize| {
            let time = markers.get(target).map(|m| m.at_ms as f64 / 1000.);
            cx.listener(move |this, _, window, cx| {
                if let Some(time) = time {
                    this.marker = Some(target);
                    this.seek(time, window, cx);
                }
            })
        };
        let (prev, next) = adjacent(markers, self.marker, at_ms);
        let mut row = h_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                Button::new("add-marker")
                    .small()
                    .icon(IconName::Plus)
                    .label("Marker")
                    .tooltip("Add a marker at the playhead")
                    .disabled(existing)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if edit_markers(
                            id,
                            |items| {
                                items.push(Marker {
                                    at_ms,
                                    note: String::new(),
                                });
                            },
                            window,
                            cx,
                        ) {
                            this.marker = Some(insertion);
                        }
                    })),
            )
            .child(
                icon_btn("prev-marker", IconName::ChevronLeft, "Previous marker")
                    .disabled(count == 0)
                    .on_click(jump(prev)),
            )
            .child(
                icon_btn("next-marker", IconName::ChevronRight, "Next marker")
                    .disabled(count == 0)
                    .on_click(jump(next)),
            );
        if let Some(i) = active {
            let marker = &markers[i];
            let time = stamp(marker.at_ms as f64 / 1000.);
            let note = marker.note.clone();
            let caption = if note.is_empty() { format!("Marker {}", i + 1) } else { note.clone() };
            row = row
                .child(
                    Hint::new(time.clone())
                        .text_color(theme::console(cx).value)
                        .font_family(cx.theme().mono_font_family.clone()),
                )
                .child(
                    div()
                        .id("marker-caption")
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .cursor_pointer()
                        .child(caption.clone())
                        .tooltip(move |window, cx| Tooltip::new(caption.clone()).build(window, cx))
                        .on_click(jump(i)),
                )
                .child(
                    Button::new("edit-marker")
                        .small()
                        .ghost()
                        .icon(assets::IconName::Pencil)
                        .tooltip("Edit marker note")
                        .on_click(move |_, window, cx| {
                            dialogs::prompt_text(
                                window,
                                cx,
                                format!("Marker note at {time}"),
                                note.clone(),
                                "Save",
                                move |name, window, cx| {
                                    edit_markers(
                                        id,
                                        |items| {
                                            if let Some(marker) = items.get_mut(i) {
                                                name.trim().clone_into(&mut marker.note);
                                            }
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            );
                        }),
                )
                .child(icon_btn("delete-marker", IconName::Delete, "Delete marker").on_click(cx.listener(
                    move |this, _, window, cx| {
                        if edit_markers(
                            id,
                            |items| {
                                items.remove(i);
                            },
                            window,
                            cx,
                        ) {
                            this.marker = None;
                        }
                    },
                )));
        } else {
            row = row.child(Hint::new("No markers").truncate());
        }
        row
    }

    fn timeline(
        &self,
        entry: &RecordingEntry,
        position: f64,
        duration: f64,
        active: Option<usize>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let c = theme::console(cx);
        let view = self.viewport;
        let range = AppState::global(cx).read(cx).player.loop_range(entry.id);
        let start = self.pending_a.or(range.map(|r| r.0));
        let end = range.map(|r| r.1);
        let x = |time| if duration > 0. { view.x(time / duration) } else { 0. };
        let mut wave = Waveform::new("library-wave", self.peaks.clone())
            .viewport(view.start as f32, view.end() as f32)
            .progress((duration > 0.).then(|| (position / duration).min(1.) as f32))
            .colors(cx.theme().foreground.opacity(0.7), c.led_amber)
            .size_full();
        if duration > 0. {
            let weak = cx.weak_entity();
            wave = wave.on_seek(move |frac, window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.marker = None;
                    this.seek(f64::from(frac) * duration, window, cx);
                });
            });
        }
        let mut plot = div()
            .relative()
            .overflow_hidden()
            .flex_1()
            .w_full()
            .children((1..32).map(|i| {
                div()
                    .absolute()
                    .left(relative(i as f32 / 32.))
                    .w(px(1.))
                    .h(if i % 4 == 0 { relative(1.) } else { relative(0.04) })
                    .bg(c.module_line)
            }))
            .child(
                div()
                    .absolute()
                    .top(relative(0.5))
                    .h(px(1.))
                    .w_full()
                    .bg(c.module_line),
            )
            .when_some(range, |plot, (a, b)| {
                let left = x(a).clamp(0., 1.);
                let right = x(b).clamp(0., 1.);
                plot.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(relative(left))
                        .w(relative(right - left))
                        .h_full()
                        .bg(c.led_green.opacity(0.12)),
                )
            })
            .child(wave);
        for (i, marker) in entry.metadata.markers.iter().enumerate() {
            let time = marker.at_ms as f64 / 1000.;
            let left = x(time);
            if !(0.0..=1.0).contains(&left) {
                continue;
            }
            let color = if Some(i) == active { c.led_amber } else { c.tape };
            let tip = format!("{}  {}", stamp(time), marker.note);
            plot = plot.child(
                div()
                    .absolute()
                    .top_0()
                    .left(relative(left))
                    .h_full()
                    .w(px(1.))
                    .bg(color.opacity(0.75))
                    .child(
                        div()
                            .id(("marker", i))
                            .absolute()
                            .top_0()
                            .left(px(if left > 0.97 { -17. } else { 0. }))
                            .min_w(px(18.))
                            .h(px(16.))
                            .line_height(px(16.))
                            .rounded_b_sm()
                            .bg(color)
                            .text_color(c.tape_ink)
                            .text_center()
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .child((i + 1).to_string())
                            .cursor_pointer()
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.marker = Some(i);
                                    this.seek(time, window, cx);
                                }),
                            ),
                    ),
            );
        }
        for (label, point) in [("A", start), ("B", end)] {
            if let Some(left) = point.map(x).filter(|v| (0.0..=1.0).contains(v)) {
                plot = plot.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(relative(left))
                        .h_full()
                        .w(px(1.))
                        .bg(c.led_green)
                        .child(
                            div()
                                .absolute()
                                .left(px(if left > 0.97 { -15. } else { 0. }))
                                .bottom_0()
                                .w(px(16.))
                                .text_center()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .bg(c.led_green)
                                .text_color(c.counter_bg)
                                .child(label),
                        ),
                );
            }
        }
        v_flex()
            .id("deck-timeline")
            .flex_1()
            .min_h_0()
            .w_full()
            .rounded(px(6.))
            .border_1()
            .border_color(c.module_line)
            .bg(c.canvas)
            .px(px(10.))
            .py(px(8.))
            .gap(px(5.))
            .on_scroll_wheel(cx.listener(move |this, ev: &ScrollWheelEvent, window, cx| {
                if view.zoom == 1 {
                    return;
                }
                let delta = ev.delta.pixel_delta(window.line_height());
                let by = if delta.x.abs() > delta.y.abs() { delta.x } else { delta.y };
                this.viewport.pan(-f64::from(f32::from(by)) / 800.);
                this.follow = false;
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .relative()
                    .h(px(14.))
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(10.))
                    .line_height(px(14.))
                    .text_color(cx.theme().muted_foreground)
                    .children((0..=8).map(|i| {
                        let seconds = (view.start + view.width() * f64::from(i) / 8.) * duration;
                        div()
                            .absolute()
                            .map(|label| match i {
                                0 => label.left_0(),
                                8 => label.right_0(),
                                _ => label
                                    .left(relative((i as f32 - 0.5) / 8.))
                                    .w(relative(0.125))
                                    .text_center(),
                            })
                            .child(ruler_label(seconds, duration * view.width()))
                    })),
            )
            .child(plot)
            .into_any_element()
    }
}

fn icon_btn(id: &'static str, icon: IconName, tip: &'static str) -> Button {
    Button::new(id).small().ghost().icon(icon).tooltip(tip)
}

/// Starting from the playhead, or the last explicitly chosen marker, wrap at either end.
fn adjacent(markers: &[Marker], selected: Option<usize>, at_ms: u64) -> (usize, usize) {
    let count = markers.len();
    if count == 0 {
        return (0, 0);
    }
    let (before, after) = if let Some(i) = selected.filter(|i| *i < count) {
        (i, i + 1)
    } else {
        (markers.partition_point(|m| m.at_ms < at_ms), markers.partition_point(|m| m.at_ms <= at_ms))
    };
    ((before + count - 1) % count, after % count)
}

fn edit_markers(id: Uuid, edit: impl FnOnce(&mut Vec<Marker>), window: &mut Window, cx: &mut App) -> bool {
    let result = AppState::global(cx).update(cx, |s, cx| {
        let result = s.library.update_metadata(id, |meta| edit(&mut meta.markers));
        cx.notify();
        result
    });
    if let Err(e) = result {
        window.push_notification((NotificationType::Error, format!("Cannot update markers: {e}")), cx);
        return false;
    }
    true
}

impl Render for LibraryPlayer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::console(cx);
        let deck = v_flex()
            .w_full()
            .h(px(280.))
            .flex_none()
            .border_t_1()
            .border_color(c.module_line)
            .bg(c.module)
            .px(px(16.))
            .py(px(12.))
            .gap(px(10.));
        let state = AppState::global(cx);
        let s = state.read(cx);
        let Some(entry) = self.selected.and_then(|id| s.library.get(id)) else {
            return deck
                .items_center()
                .justify_center()
                .child(Hint::new("Select a recording to play it"));
        };
        // The parent scans for missing files off-thread. Avoid a filesystem
        // lookup on every tick, especially for recordings on external disks.
        let playing = s.player.is_playing(entry.id);
        // Schedule the next paint unconditionally while playing. This also paints
        // the final position and restores the Play button at end of file.
        if playing && self.tick.is_none() {
            self.tick = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let _ = this.update(cx, |this, cx| {
                    this.tick = None;
                    cx.notify();
                });
            }));
        }
        let duration = entry.duration_ms.unwrap_or_default() as f64 / 1000.;
        let position = s.player.position(entry.id).unwrap_or_default();
        let fraction = if duration > 0. { (position / duration).min(1.) } else { 0. };
        if self.follow && !(self.viewport.start..=self.viewport.end()).contains(&fraction) {
            self.viewport.center(fraction);
        }
        let markers = &entry.metadata.markers;
        let at_ms = ((position * 1000.).round() as u64).min(entry.duration_ms.unwrap_or(u64::MAX));
        let active = self
            .marker
            .filter(|i| *i < markers.len())
            .or_else(|| (!markers.is_empty()).then(|| markers.partition_point(|m| m.at_ms <= at_ms).saturating_sub(1)));
        let divider = || div().flex_none().w(px(1.)).h(px(22.)).bg(c.module_line);
        deck.child(Self::transport(entry, position, playing, cx))
            .child(self.timeline(entry, position, duration, active, cx))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(12.))
                    .child(self.loop_controls(entry.id, position, cx))
                    .child(divider())
                    .child(self.marker_controls(entry, at_ms, active, cx))
                    .child(divider())
                    .child(self.zoom_controls(fraction, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Marker, Viewport, adjacent};

    #[test]
    fn zoom_preserves_playhead_and_pan_clamps_at_both_ends() {
        let mut view = Viewport::FULL;
        view.zoom_to(4, 0.6);
        assert!((view.x(0.6) - 0.5).abs() < f32::EPSILON);
        view.pan(-10.);
        assert!(view.start.abs() < f64::EPSILON);
        view.pan(10.);
        assert!((view.end() - 1.).abs() < f64::EPSILON);
        view.zoom_to(8, 0.1);
        assert!((view.x(0.875) - 0.5).abs() < f32::EPSILON);
        view.zoom_to(1, 0.1);
        assert!(view.start.abs() < f64::EPSILON);
        assert!((view.end() - 1.).abs() < f64::EPSILON);
    }

    #[test]
    fn marker_jumps_wrap_and_keep_explicit_selection_during_playback() {
        let markers = [100, 250, 400].map(|at_ms| Marker {
            at_ms,
            note: String::new(),
        });
        assert_eq!(adjacent(&[], None, 0), (0, 0));
        assert_eq!(adjacent(&markers, None, 100), (2, 1));
        assert_eq!(adjacent(&markers, None, 225), (0, 1));
        assert_eq!(adjacent(&markers, None, 400), (1, 0));
        assert_eq!(adjacent(&markers, Some(1), 480), (0, 2));
    }
}
