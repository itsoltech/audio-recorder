//! Takes of a session: list with waveform, playback, rename, reveal and
//! delete, and compact chips for the drawer header. Both have the same
//! context menu.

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

use crate::components::menu::{self, ConsoleMenu, MenuEntry};
use crate::components::{Hint, Waveform, dialogs};
use crate::live::format_clock;
use crate::state::AppState;
use crate::theme::{self, ModuleSurface as _};

pub struct RecordingsPanel {
    session: SessionId,
    peaks: HashMap<Uuid, Arc<Vec<(f32, f32)>>>,
    /// The open right-click menu and where it was opened.
    menu: Option<(Entity<ConsoleMenu>, Point<Pixels>, Subscription)>,
    _tick: Task<()>,
    _subs: Vec<Subscription>,
}

impl RecordingsPanel {
    pub fn new(session: SessionId, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let subs = vec![cx.observe(&state, |_, _, cx| cx.notify())];
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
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
            menu: None,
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

    fn open_menu(&mut self, entry: &RecordingEntry, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (m, sub) = menu::open(|cx| take_menu(entry, cx), window, cx, |this, _| this.menu = None);
        self.menu = Some((m, at, sub));
        cx.notify();
    }

    fn render_row(&mut self, entry: &RecordingEntry, cx: &mut Context<Self>) -> AnyElement {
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
        let played_color = theme::console(cx).led_amber;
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
        let entry_menu = entry.clone();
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
                            .on_click(move |_, window, cx| toggle_play(id, &path, window, cx)),
                    )
                    .child(Hint::new(format_clock(position.unwrap_or(0.0))).w(px(34.)))
                    .child(
                        Waveform::new(("wave", id.as_u128() as u64), peaks)
                            .progress(progress)
                            .colors(wave_color, played_color)
                            .on_seek(move |frac, window, cx| {
                                let Some(d) = duration else { return };
                                #[cfg(any(target_os = "macos", target_os = "windows"))]
                                crate::editor_process::will_play(cx);
                                let res = AppState::global(cx).update(cx, |s, cx| {
                                    let r = s.player.seek(id, &path_seek, f64::from(frac) * d);
                                    cx.notify();
                                    r
                                });
                                if let Err(e) = res {
                                    window
                                        .push_notification((NotificationType::Error, format!("Cannot play: {e}")), cx);
                                }
                            })
                            .flex_1()
                            .h(px(28.)),
                    )
                    .child(Hint::new(duration.map_or_else(|| "—".into(), format_clock))),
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
                            .tooltip(REVEAL)
                            .disabled(missing)
                            .on_click({
                                let p = entry.path.clone();
                                move |_, _, cx| cx.reveal_path(&p)
                            }),
                    )
                    .child(
                        Button::new(("rename", id.as_u128() as u64))
                            .icon(assets::IconName::Pencil)
                            .xsmall()
                            .ghost()
                            .tooltip("Rename")
                            .disabled(missing)
                            .on_click(move |_, window, cx| rename_take(&entry_rename, window, cx)),
                    )
                    .child(
                        Button::new(("delete", id.as_u128() as u64))
                            .icon(IconName::Delete)
                            .xsmall()
                            .ghost()
                            .tooltip("Move to Trash")
                            .on_click(move |_, window, cx| delete_take(&entry_delete, window, cx)),
                    ),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.open_menu(&entry_menu, ev.position, window, cx);
                }),
            )
            .into_any_element()
    }
}

/// Opens the take's folder in the file manager.
const REVEAL: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else if cfg!(target_os = "windows") {
    "Show in Explorer"
} else {
    "Show in Folder"
};

fn rename_take(entry: &RecordingEntry, window: &mut Window, cx: &mut App) {
    let id = entry.id;
    dialogs::rename(window, cx, "Rename take", entry.title(), move |name, window, cx| {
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

fn delete_take(entry: &RecordingEntry, window: &mut Window, cx: &mut App) {
    let id = entry.id;
    let message = format!("Move “{}” to Trash?", entry.title());
    dialogs::confirm(window, cx, "Delete take", message, "Move to Trash", move |window, cx| {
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

/// Right-click menu of a take, in the list and on the drawer chips.
pub fn take_menu(entry: &RecordingEntry, cx: &mut App) -> ConsoleMenu {
    build_menu(entry, false, cx)
}

pub fn library_menu(entry: &RecordingEntry, cx: &mut App) -> ConsoleMenu {
    build_menu(entry, true, cx)
}

fn build_menu(entry: &RecordingEntry, in_library: bool, cx: &mut App) -> ConsoleMenu {
    let id = entry.id;
    let missing = entry.is_missing();
    let playing = AppState::global(cx).read(cx).player.is_playing(id);
    let mut detail = vec![
        entry
            .duration_ms
            .map_or_else(|| "—".into(), |d| format_clock(d as f64 / 1000.0)),
        entry.format.label().clone(),
    ];
    if missing {
        detail.push("Missing".into());
    } else if entry.status == RecordingStatus::Recovered {
        detail.push("Recovered".into());
    }
    let (play_path, reveal_path) = (entry.path.clone(), entry.path.clone());
    let (to_rename, to_delete) = (entry.clone(), entry.clone());
    let session = entry.session_id;
    let menu = ConsoleMenu::new(entry.title(), Some(detail.join(" · ").into()), cx);
    let menu = if in_library {
        menu.entry(
            MenuEntry::new("Edit tags…", assets::IconName::Pencil, move |w, cx| {
                crate::library_window::edit_tags(id, w, cx);
            })
            .key("t", "T"),
        )
    } else {
        menu.entry(
            MenuEntry::new("Open in Library", assets::IconName::CassetteTape, move |_, cx| {
                cx.defer(move |cx| crate::library_window::show(Some(id), cx));
            })
            .key("l", "L"),
        )
    };
    menu.entry(
        MenuEntry::new("Edit recording…", assets::IconName::Scissors, move |_, cx| {
            cx.defer(move |cx| crate::take_editor::open(id, cx));
        })
        .key("e", "E")
        .disabled(missing),
    )
    .entry(
        MenuEntry::new("Open session", IconName::ExternalLink, move |_, cx| {
            cx.defer(move |cx| crate::session_window::open_session_window(session, cx));
        })
        .disabled(AppState::global(cx).read(cx).session(session).is_none()),
    )
    .entry(
        MenuEntry::new(
            if playing { "Pause" } else { "Play" },
            if playing { IconName::Pause } else { IconName::Play },
            move |window, cx| toggle_play(id, &play_path, window, cx),
        )
        .key("p", "P")
        .disabled(missing),
    )
    .entry(
        MenuEntry::new(REVEAL, IconName::FolderOpen, move |_, cx| cx.reveal_path(&reveal_path))
            .key("f", "F")
            .disabled(missing),
    )
    .entry(
        MenuEntry::new("Rename…", assets::IconName::Pencil, move |window, cx| {
            rename_take(&to_rename, window, cx);
        })
        .key("r", "R")
        .disabled(missing),
    )
    .separator()
    .entry(
        MenuEntry::new("Move to Trash…", IconName::Delete, move |window, cx| {
            delete_take(&to_delete, window, cx);
        })
        .key("backspace", "⌫")
        .danger(),
    )
}

/// Starts or pauses playback of a take.
pub fn toggle_play(id: Uuid, path: &std::path::Path, window: &mut Window, cx: &mut App) {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if !AppState::global(cx).read(cx).player.is_playing(id) {
        crate::editor_process::will_play(cx);
    }
    let res = AppState::global(cx).update(cx, |s, cx| {
        let r = s.player.toggle(id, path);
        cx.notify();
        r
    });
    if let Err(e) = res {
        window.push_notification((NotificationType::Error, format!("Cannot play: {e}")), cx);
    }
}

/// A take in the drawer header: play button, title and length;
/// `on_menu` opens its right-click menu.
pub fn take_chip(
    entry: &RecordingEntry,
    cx: &App,
    on_menu: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = entry.id;
    let playing = AppState::global(cx).read(cx).player.is_playing(id);
    let path = entry.path.clone();
    let length = entry
        .duration_ms
        .map_or_else(|| "—".into(), |d| format_clock(d as f64 / 1000.0));
    let c = theme::console(cx);
    h_flex()
        .id(("chip", id.as_u128() as u64))
        .gap_2()
        .h(px(32.))
        .pl_1()
        .pr_3()
        .rounded(px(6.))
        .module_surface(&c)
        .child(
            Button::new(("chip-play", id.as_u128() as u64))
                .icon(if playing { IconName::Pause } else { IconName::Play })
                .xsmall()
                .ghost()
                .disabled(entry.is_missing())
                .on_click(move |_, window, cx| toggle_play(id, &path, window, cx)),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .max_w(px(170.))
                .truncate()
                .child(entry.title()),
        )
        .child(Hint::new(length).font_family(cx.theme().mono_font_family.clone()))
        .on_mouse_down(MouseButton::Right, on_menu)
        .into_any_element()
}

impl Render for RecordingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entries = AppState::global(cx).read(cx).library.for_session(self.session);
        if entries.is_empty() {
            return Empty::new()
                .size_full()
                .border_0()
                .child(EmptyDescription::new().child("No takes yet"))
                .into_any_element();
        }
        let rows: Vec<AnyElement> = entries.iter().map(|e| self.render_row(e, cx)).collect();
        v_flex()
            .id("recordings")
            .size_full()
            .overflow_y_scroll()
            .p_2()
            .gap_2()
            .children(rows)
            .children(self.menu.as_ref().map(|(m, at, _)| menu::overlay(m, *at)))
            .into_any_element()
    }
}
