//! Main window: list of sessions and application settings.

use ar_graph::{RecordFormat, SessionId};
use ar_library::ThemePref;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{Empty, EmptyContent, EmptyDescription};
use gpui_kit::component::form::{Field, Form};
use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::components::{ChoiceButtons, Hint, StatusDot, dialogs};
use crate::live::format_clock;
use crate::session_window::open_session_window;
use crate::state::{AppEvent, AppState};

pub struct SessionsWindow {
    _subs: Vec<Subscription>,
    _tick: Task<()>,
}

impl SessionsWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let subs = vec![
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.subscribe_in(&state, window, |_, _, ev: &AppEvent, window, cx| {
                let AppEvent::Notice(None, msg) = ev else { return };
                window.push_notification((NotificationType::Warning, msg.clone()), cx);
            }),
        ];
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let ok = this.update(cx, |_, cx| {
                    if AppState::global(cx).read(cx).running_count() > 0 {
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        });
        Self {
            _subs: subs,
            _tick: tick,
        }
    }

    fn rename(id: SessionId, window: &mut Window, cx: &mut App) {
        let name = AppState::global(cx).read(cx).session(id).map(|s| s.name.clone()).unwrap_or_default();
        dialogs::rename(window, cx, "Rename session", name, move |name, _, cx| {
            AppState::global(cx).update(cx, |s, cx| s.rename_session(id, name, cx));
        });
    }

    fn delete(id: SessionId, window: &mut Window, cx: &mut App) {
        let (name, folder) = {
            let s = AppState::global(cx).read(cx);
            (
                s.session(id).map(|s| s.name.clone()).unwrap_or_default(),
                s.settings.recordings_folder.display().to_string(),
            )
        };
        let message = format!("Delete session “{name}”? Its recordings stay on disk in {folder}.");
        dialogs::confirm(window, cx, "Delete session", message, "Delete", move |_, cx| {
            AppState::global(cx).update(cx, |s, cx| s.delete_session(id, cx));
        });
    }

    fn settings(window: &mut Window, cx: &mut App) {
        const FORMATS: [(&str, RecordFormat); 5] = [
            ("WAV 16-bit", RecordFormat::Wav { bits: 16 }),
            ("WAV 24-bit", RecordFormat::Wav { bits: 24 }),
            ("FLAC 16-bit", RecordFormat::Flac { bits: 16 }),
            ("FLAC 24-bit", RecordFormat::Flac { bits: 24 }),
            ("Opus 96 kbps", RecordFormat::Opus { bitrate_kbps: 96 }),
        ];
        const THEMES: [(&str, ThemePref); 3] = [
            ("System", ThemePref::System),
            ("Light", ThemePref::Light),
            ("Dark", ThemePref::Dark),
        ];
        window.open_dialog(cx, move |dialog, _, cx| {
            let settings = AppState::global(cx).read(cx).settings.clone();
            let folder = h_flex()
                .gap_2()
                .child(
                    Hint::new(settings.recordings_folder.display().to_string())
                        .text_sm()
                        .flex_1()
                        .truncate(),
                )
                .child(Button::new("folder").label("Choose…").small().on_click(|_, _, cx| {
                    let chosen = dialogs::pick_folder(cx);
                    cx.spawn(async move |cx| {
                        if let Some(p) = chosen.await {
                            cx.update(|cx| {
                                AppState::global(cx).update(cx, |s, cx| {
                                    s.settings.recordings_folder = p;
                                    s.save_settings(cx);
                                });
                                cx.refresh_windows();
                            });
                        }
                    })
                    .detach();
                }));
            let formats = FORMATS
                .iter()
                .fold(ChoiceButtons::new("dfmt"), |c, (label, f)| c.option(*label, settings.default_format == *f))
                .on_select(|i, window, cx| {
                    AppState::global(cx).update(cx, |s, cx| {
                        s.settings.default_format = FORMATS[*i].1;
                        s.save_settings(cx);
                    });
                    window.refresh();
                });
            let themes = THEMES
                .iter()
                .fold(ChoiceButtons::new("theme"), |c, (label, t)| c.option(*label, settings.theme == *t))
                .on_select(|i, window, cx| {
                    let t = THEMES[*i].1;
                    AppState::global(cx).update(cx, |s, cx| {
                        s.settings.theme = t;
                        s.save_settings(cx);
                    });
                    crate::apply_theme(t, cx);
                    window.refresh();
                });
            dialog.title("Settings").w(px(520.)).child(
                Form::vertical()
                    .gap_3()
                    .child(Field::new().label("Recordings folder").child(folder))
                    .child(Field::new().label("Default format for new recorders").child(formats))
                    .child(Field::new().label("Appearance").child(themes)),
            )
        });
    }

    fn render_row(&self, id: SessionId, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = AppState::global(cx);
        let (name, running, seconds, blocks) = {
            let s = state.read(cx);
            let sess = s.session(id);
            (
                sess.map(|s| s.name.clone()).unwrap_or_default(),
                s.is_running(id),
                s.runtimes.get(&id).map(|r| r.seconds()).unwrap_or(0.0),
                sess.map(|s| s.blocks.len()).unwrap_or(0),
            )
        };
        h_flex()
            .id(("session", id.as_u128() as u64))
            .gap_3()
            .px_3()
            .py_2()
            .rounded_md()
            .hover(|d| d.bg(theme.muted))
            .on_click(move |ev, _, cx| {
                if ev.click_count() >= 2 {
                    open_session_window(id, cx);
                }
            })
            .child(StatusDot::new(if running {
                crate::ui::ok_color()
            } else {
                theme.muted_foreground.opacity(0.4)
            }))
            .child(
                v_flex()
                    .flex_1()
                    .child(div().text_base().font_weight(FontWeight::MEDIUM).child(name))
                    .child(Hint::new(if running {
                        format!("Running · {}", format_clock(seconds))
                    } else {
                        format!("Stopped · {blocks} blocks")
                    })),
            )
            .child(
                Button::new(("run", id.as_u128() as u64))
                    .icon(if running { IconName::Square } else { IconName::Play })
                    .small()
                    .when(running, |b| b.danger())
                    .tooltip(if running { "Stop" } else { "Run" })
                    .on_click(move |_, _, cx| {
                        AppState::global(cx).update(cx, |s, cx| {
                            if s.is_running(id) {
                                s.stop_session(id, cx)
                            } else {
                                s.start_session(id, cx)
                            }
                        })
                    }),
            )
            .child(
                Button::new(("open", id.as_u128() as u64))
                    .label("Open")
                    .small()
                    .on_click(move |_, _, cx| open_session_window(id, cx)),
            )
            .child(
                Button::new(("rename", id.as_u128() as u64))
                    .icon(gpui_kit::assets::IconName::Pencil)
                    .small()
                    .ghost()
                    .tooltip("Rename")
                    .on_click(move |_, window, cx| Self::rename(id, window, cx)),
            )
            .child(
                Button::new(("dup", id.as_u128() as u64))
                    .icon(IconName::Copy)
                    .small()
                    .ghost()
                    .tooltip("Duplicate")
                    .on_click(move |_, _, cx| {
                        AppState::global(cx).update(cx, |s, cx| s.duplicate_session(id, cx))
                    }),
            )
            .child(
                Button::new(("del", id.as_u128() as u64))
                    .icon(IconName::Delete)
                    .small()
                    .ghost()
                    .disabled(running)
                    .tooltip(if running { "Stop the session to delete it" } else { "Delete" })
                    .on_click(move |_, window, cx| Self::delete(id, window, cx)),
            )
            .into_any_element()
    }
}

impl Render for SessionsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = AppState::global(cx);
        let (ids, errors) = {
            let s = state.read(cx);
            (
                s.sessions.iter().map(|s| s.id).collect::<Vec<_>>(),
                s.load_errors.clone(),
            )
        };
        let rows: Vec<AnyElement> = ids.iter().map(|id| self.render_row(*id, cx)).collect();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .px_4()
                    .py_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().flex_1().text_lg().font_weight(FontWeight::SEMIBOLD).child("Sessions"))
                    .child(
                        Button::new("settings")
                            .icon(IconName::Settings)
                            .ghost()
                            .tooltip("Settings")
                            .on_click(|_, window, cx| Self::settings(window, cx)),
                    )
                    .child(
                        Button::new("new")
                            .label("New Session")
                            .icon(IconName::Plus)
                            .primary()
                            .on_click(|_, _, cx| crate::new_session(cx)),
                    ),
            )
            .child(
                v_flex()
                    .id("sessions")
                    .flex_1()
                    .overflow_y_scroll()
                    .p_2()
                    .gap_1()
                    .when(ids.is_empty(), |d| {
                        d.child(
                            Empty::new()
                                .border_0()
                                .gap_2()
                                .child(EmptyDescription::new().child("Create your first session"))
                                .child(
                                    EmptyContent::new().child(
                                        Button::new("new-empty")
                                            .label("New Session")
                                            .primary()
                                            .on_click(|_, _, cx| crate::new_session(cx)),
                                    ),
                                ),
                        )
                    })
                    .children(rows),
            )
            .when(!errors.is_empty(), |d| {
                d.child(
                    v_flex()
                        .p_3()
                        .gap_1()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(crate::ui::error_color())
                        .child("Some session files could not be opened:")
                        .children(errors),
                )
            })
    }
}
