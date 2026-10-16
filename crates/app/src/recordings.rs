//! Recordings tab: recordings of a session with waveform, playback, rename,
//! reveal and delete.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ar_graph::SessionId;
use ar_library::{RecordingEntry, RecordingStatus};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{Empty, EmptyDescription};
use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use uuid::Uuid;

use crate::components::{Hint, Waveform, dialogs};
use crate::live::format_clock;
use crate::state::AppState;

pub struct RecordingsPanel {
    session: SessionId,
    peaks: HashMap<Uuid, Arc<Vec<(f32, f32)>>>,
    _tick: Task<()>,
    _subs: Vec<Subscription>,
}

impl RecordingsPanel {
    pub fn new(session: SessionId, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let subs = vec![cx.observe(&state, |_, _, cx| cx.notify())];
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let ok = this.update(cx, |_, cx| {
                    if AppState::global(cx).read(cx).player.any_playing() {
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        });
        Self {
            session,
            peaks: HashMap::new(),
            _tick: tick,
            _subs: subs,
        }
    }

    fn peaks_for(&mut self, id: Uuid, cx: &App) -> Arc<Vec<(f32, f32)>> {
        if let Some(p) = self.peaks.get(&id) {
            return p.clone();
        }
        let p = Arc::new(
            AppState::global(cx)
                .read(cx)
                .library
                .peaks(id)
                .unwrap_or_default(),
        );
        self.peaks.insert(id, p.clone());
        p
    }

    fn rename(entry: &RecordingEntry, window: &mut Window, cx: &mut App) {
        let id = entry.id;
        dialogs::rename(window, cx, "Rename recording", entry.title(), move |name, window, cx| {
            let res = AppState::global(cx).update(cx, |s, cx| {
                let r = s.library.rename(id, &name);
                cx.notify();
                r
            });
            if let Err(e) = res {
                window.push_notification((NotificationType::Error, e.to_string()), cx);
            }
        });
    }

    fn delete(entry: &RecordingEntry, window: &mut Window, cx: &mut App) {
        let id = entry.id;
        let message = format!("Move “{}” to Trash?", entry.title());
        dialogs::confirm(window, cx, "Delete recording", message, "Move to Trash", move |window, cx| {
            let res = AppState::global(cx).update(cx, |s, cx| {
                if s.player.is_active(id) {
                    s.player.stop();
                }
                let r = s.library.trash(id);
                cx.notify();
                r
            });
            if let Err(e) = res {
                window.push_notification((NotificationType::Error, e.to_string()), cx);
            }
        });
    }

    fn render_row(&mut self, entry: RecordingEntry, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = AppState::global(cx);
        let id = entry.id;
        let missing = entry.is_missing();
        let (playing, position) = {
            let s = state.read(cx);
            (s.player.is_playing(id), s.player.position(id))
        };
        let duration = entry.duration_ms.map(|d| d as f64 / 1000.0);
        let peaks = self.peaks_for(id, cx);
        let progress = match (position, duration) {
            (Some(p), Some(d)) if d > 0.0 => Some((p / d).clamp(0.0, 1.0) as f32),
            _ => None,
        };
        let wave_color = theme.foreground.opacity(0.7);
        let played_color = crate::ui::block_color(true);
        let path = entry.path.clone();
        let path_seek = entry.path.clone();
        let status: Option<(&str, Hsla)> = if missing {
            Some(("Missing", crate::ui::error_color()))
        } else if entry.status == RecordingStatus::Recovered {
            Some(("Recovered", crate::ui::warn_color()))
        } else if entry.error.is_some() {
            Some(("Error", crate::ui::error_color()))
        } else {
            None
        };
        let entry_rename = entry.clone();
        let entry_delete = entry.clone();
        let date = entry
            .started_at
            .to_offset(state.read(cx).local_offset)
            .format(time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]"))
            .unwrap_or_default();

        v_flex()
            .id(("rec", id.as_u128() as u64))
            .gap_1()
            .p_2()
            .rounded_md()
            .bg(theme.secondary)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(entry.title()),
                    )
                    .when_some(status, |d, (label, color)| d.child(Hint::new(label).text_color(color))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new(("play", id.as_u128() as u64))
                            .icon(if playing { IconName::Pause } else { IconName::Play })
                            .xsmall()
                            .ghost()
                            .disabled(missing)
                            .on_click(move |_, window, cx| {
                                let res = AppState::global(cx).update(cx, |s, cx| {
                                    let r = s.player.toggle(id, &path);
                                    cx.notify();
                                    r
                                });
                                if let Err(e) = res {
                                    window.push_notification((NotificationType::Error, format!("Cannot play: {e}")), cx);
                                }
                            }),
                    )
                    .child(Hint::new(format_clock(position.unwrap_or(0.0))).w(px(34.)))
                    .child(
                        Waveform::new(("wave", id.as_u128() as u64), peaks)
                            .progress(progress)
                            .colors(wave_color, played_color)
                            .on_seek(move |frac, window, cx| {
                                let Some(d) = duration else { return };
                                let res = AppState::global(cx).update(cx, |s, cx| {
                                    let r = s.player.seek(id, &path_seek, frac as f64 * d);
                                    cx.notify();
                                    r
                                });
                                if let Err(e) = res {
                                    window.push_notification((NotificationType::Error, format!("Cannot play: {e}")), cx);
                                }
                            })
                            .flex_1()
                            .h(px(28.)),
                    )
                    .child(Hint::new(duration.map(format_clock).unwrap_or_else(|| "—".into()))),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(Hint::new(format!("{date} · {}", entry.format.label())).flex_1())
                    .child(
                        Button::new(("reveal", id.as_u128() as u64))
                            .icon(IconName::FolderOpen)
                            .xsmall()
                            .ghost()
                            .tooltip("Show in folder")
                            .disabled(missing)
                            .on_click({
                                let p = entry.path.clone();
                                move |_, _, cx| cx.reveal_path(&p)
                            }),
                    )
                    .child(
                        Button::new(("rename", id.as_u128() as u64))
                            .icon(gpui_kit::assets::IconName::Pencil)
                            .xsmall()
                            .ghost()
                            .tooltip("Rename")
                            .disabled(missing)
                            .on_click(move |_, window, cx| Self::rename(&entry_rename, window, cx)),
                    )
                    .child(
                        Button::new(("delete", id.as_u128() as u64))
                            .icon(IconName::Delete)
                            .xsmall()
                            .ghost()
                            .tooltip("Move to Trash")
                            .on_click(move |_, window, cx| Self::delete(&entry_delete, window, cx)),
                    ),
            )
            .into_any_element()
    }
}

impl Render for RecordingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entries = AppState::global(cx).read(cx).library.for_session(self.session);
        if entries.is_empty() {
            return Empty::new()
                .size_full()
                .border_0()
                .child(EmptyDescription::new().child("No recordings yet"))
                .into_any_element();
        }
        let rows: Vec<AnyElement> = entries.into_iter().map(|e| self.render_row(e, cx)).collect();
        v_flex()
            .id("recordings")
            .size_full()
            .overflow_y_scroll()
            .p_2()
            .gap_2()
            .children(rows)
            .into_any_element()
    }
}
