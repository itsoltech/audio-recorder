//! Main window: the sessions as cards like the modules in the editor, each
//! with its tape label, signal chain, takes and transport, and the
//! application settings.

use std::sync::Arc;

use ar_engine::BlockState;
use ar_graph::{Block, BlockKind, BlockRole, RecordFormat, SessionId};
use ar_library::ThemePref;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::form::{Field, Form};
use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, TitleBar, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use time::macros::format_description;
use time::{OffsetDateTime, UtcOffset};

use crate::components::buttons::{icon_key, key_button, transport_button};
use crate::components::menu::{self, ConsoleMenu, MenuEntry};
use crate::components::{ChoiceButtons, Hint, Led, TapeCounter, Title, dialogs};
use crate::live::format_counter;
use crate::session_window::open_session_window;
use crate::state::{AppEvent, AppState};
use crate::theme::{self, Console, ModuleSurface as _};
use crate::ui;

/// Height of the title bar, as in the session window.
pub const BAR_H: f32 = 46.0;
/// Sources and outputs named on a card; the rest are counted.
const CHAIN_SOURCES: usize = 3;
const CHAIN_OUTPUTS: usize = 2;

pub struct SessionsWindow {
    /// Right-click menu of a session and where it was opened.
    menu: Option<(Entity<ConsoleMenu>, Point<Pixels>, Subscription)>,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
    _tick: Task<()>,
}

/// A source or output named in a card's signal chain.
struct Endpoint {
    label: String,
    app_icon: Option<Arc<Image>>,
    icon: Icon,
    recorder: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transport {
    Stopped,
    Running,
    Paused,
    Saving,
}

impl Transport {
    fn for_session(id: SessionId, state: &AppState) -> Self {
        match state.runtimes.get(&id) {
            Some(runtime) if runtime.is_paused() => Self::Paused,
            Some(_) => Self::Running,
            None if state.is_finishing(id) => Self::Saving,
            None => Self::Stopped,
        }
    }

    fn active(self) -> bool {
        matches!(self, Self::Running | Self::Paused)
    }

    fn action(self) -> (&'static str, IconName) {
        match self {
            Self::Stopped | Self::Saving => ("Start", IconName::Play),
            Self::Running | Self::Paused => ("Stop", IconName::Square),
        }
    }

    /// Honor the displayed action even if a shortcut changed the session while the menu was open.
    fn activate(self, id: SessionId, cx: &mut App) {
        AppState::global(cx).update(cx, |s, cx| match self {
            Self::Stopped => s.start_session(id, cx),
            Self::Running | Self::Paused => s.stop_session(id, cx),
            Self::Saving => {}
        });
    }
}

/// What a card shows, read from the app state at once.
struct Card {
    id: SessionId,
    name: String,
    favorite: bool,
    transport: Transport,
    recording: bool,
    seconds: f64,
    /// While running: modules with errors and sources waiting for audio.
    errors: usize,
    waiting: usize,
    sources: Vec<Endpoint>,
    outputs: Vec<Endpoint>,
    takes: usize,
    last_take: Option<OffsetDateTime>,
}

fn card(id: SessionId, cx: &App) -> Option<Card> {
    let state = AppState::global(cx).read(cx);
    let session = state.session(id)?;
    let runtime = state.runtimes.get(&id);
    let count = |st: BlockState| runtime.map_or(0, |r| r.blocks.values().filter(|b| b.telemetry.state() == st).count());
    let endpoint = |b: &Block| Endpoint {
        // A recorder nobody named is known by its format.
        label: match &b.kind {
            BlockKind::Recorder(p) if b.name.as_deref().is_none_or(|n| n.trim().is_empty()) => p.format.label().clone(),
            _ => ui::block_label(b),
        },
        app_icon: ui::app_icon(b, cx),
        icon: ui::kind_icon(&b.kind),
        recorder: matches!(b.kind, BlockKind::Recorder(_)),
    };
    let with_role = |role: BlockRole| -> Vec<Endpoint> {
        session
            .blocks
            .iter()
            .filter(|b| b.kind.role() == role)
            .map(endpoint)
            .collect()
    };
    let takes = state.library.items.iter().filter(|r| r.session_id == id);
    Some(Card {
        id,
        name: session.name.clone(),
        favorite: state.settings.favorites.contains(&id),
        transport: Transport::for_session(id, state),
        recording: runtime.is_some_and(|rt| rt.has_running_recorder(session)),
        seconds: runtime.map_or(0.0, super::runtime::SessionRuntime::seconds),
        errors: count(BlockState::Error),
        waiting: count(BlockState::Waiting),
        sources: with_role(BlockRole::Source),
        outputs: with_role(BlockRole::Sink),
        takes: takes.clone().count(),
        last_take: takes.map(|r| r.started_at).max(),
    })
}

/// When a take started: the time for today and yesterday, otherwise the
/// date.
fn when(t: OffsetDateTime, offset: UtcOffset) -> String {
    let now = OffsetDateTime::now_utc().to_offset(offset);
    let t = t.to_offset(offset);
    let time = t
        .format(format_description!("[hour]:[minute]"))
        .unwrap_or_default();
    if t.date() == now.date() {
        format!("today, {time}")
    } else if now.date().previous_day() == Some(t.date()) {
        format!("yesterday, {time}")
    } else if t.year() == now.year() {
        t.format(format_description!("[day padding:none] [month repr:short]"))
            .unwrap_or_default()
    } else {
        t.format(format_description!("[day padding:none] [month repr:short] [year]"))
            .unwrap_or_default()
    }
}

/// Sources, an arrow and outputs, e.g. "Slack  Mic → FLAC 24-bit".
fn chain(sources: &[Endpoint], outputs: &[Endpoint], muted: Hsla, c: &Console) -> Div {
    let endpoint = |e: &Endpoint| {
        h_flex()
            .gap(px(5.))
            .flex_none()
            .max_w(px(150.))
            .child(match &e.app_icon {
                Some(icon) => img(icon.clone()).size(px(14.)).flex_none().into_any_element(),
                None => e
                    .icon
                    .clone()
                    .xsmall()
                    .text_color(if e.recorder { c.record } else { muted })
                    .into_any_element(),
            })
            .child(div().min_w_0().truncate().child(e.label.clone()))
    };
    let side = |list: &[Endpoint], shown: usize, none: &'static str| {
        let rest = list.len().saturating_sub(shown);
        h_flex()
            .gap(px(10.))
            .flex_none()
            .when(list.is_empty(), |d| d.child(div().text_color(muted).child(none)))
            .children(list.iter().take(shown).map(endpoint))
            .when(rest > 0, |d| d.child(div().text_color(muted).child(format!("+{rest}"))))
    };
    h_flex()
        .gap(px(8.))
        .min_w_0()
        .overflow_hidden()
        .text_xs()
        .child(side(sources, CHAIN_SOURCES, "No sources"))
        .child(Icon::new(IconName::ArrowRight).xsmall().text_color(muted))
        .child(side(outputs, CHAIN_OUTPUTS, "No outputs"))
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
            menu: None,
            scroll: ScrollHandle::new(),
            _subs: subs,
            _tick: tick,
        }
    }

    fn rename(id: SessionId, window: &mut Window, cx: &mut App) {
        let name = AppState::global(cx)
            .read(cx)
            .session(id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        dialogs::rename(window, cx, "Rename session", name, move |name, _, cx| {
            AppState::global(cx).update(cx, |s, cx| s.rename_session(id, &name, cx));
        });
    }

    fn delete(id: SessionId, window: &mut Window, cx: &mut App) {
        let state = AppState::global(cx);
        let Some(session) = state.read(cx).session(id) else { return };
        let message =
            format!("Delete session “{}”? Its takes will stay in the Recordings library and on disk.", session.name);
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
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let login = std::rc::Rc::new(std::cell::RefCell::new(crate::background::login_status(cx)));
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let was_active = std::cell::Cell::new(window.is_window_active());
        window.open_dialog(cx, move |dialog, window, cx| {
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let _ = window;
            let settings = AppState::global(cx).read(cx).settings.clone();
            let folder = h_flex()
                .gap_2()
                .child(
                    Hint::new(settings.recordings_folder.display().to_string())
                        .text_sm()
                        .flex_1()
                        .truncate(),
                )
                .child(
                    Button::new("folder")
                        .label("Choose…")
                        .small()
                        .on_click(|_, _, cx| {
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
                        }),
                );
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
            let form = Form::vertical()
                .gap_3()
                .child(Field::new().label("Takes folder").child(folder))
                .child(
                    Field::new()
                        .label("Default format for new recorders")
                        .child(formats),
                )
                .child(Field::new().label("Appearance").child(themes))
                .child(
                    Field::new().label("Calls").child(
                        Switch::new("suggest-recording")
                            .label("Suggest recording when an app in a session starts a call")
                            .checked(settings.suggest_recording)
                            .on_change(|checked, window, cx| {
                                let checked = *checked;
                                AppState::global(cx).update(cx, |s, cx| {
                                    s.settings.suggest_recording = checked;
                                    s.save_settings(cx);
                                });
                                window.refresh();
                            }),
                    ),
                );
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let form = {
                use crate::background;
                use gpui_kit::component::Disableable as _;
                // A user can change the login item in system settings while
                // this dialog stays open. Avoid OS calls on every repaint.
                let login = login.clone();
                let active = window.is_window_active();
                if !was_active.replace(active) && active {
                    *login.borrow_mut() = background::login_status(cx);
                }
                let status = login.borrow().clone();
                #[cfg(target_os = "macos")]
                let labels = ("Open at login", "Hide from the Dock when the last window closes");
                #[cfg(target_os = "windows")]
                let labels = ("Open at sign-in", "Keep running in the system tray when Sessions closes");
                let switches = v_flex()
                    .gap_2()
                    .child(
                        Switch::new("open-at-login")
                            .label(labels.0)
                            .checked(matches!(status, Ok(true)))
                            .disabled(status.is_err())
                            .on_change(move |checked, window, cx| {
                                if let Err(error) = background::set_login(*checked) {
                                    window.push_notification((NotificationType::Warning, error), cx);
                                }
                                *login.borrow_mut() = background::login_status(cx);
                                window.refresh();
                            }),
                    )
                    .when_some(status.err(), |d, error| d.child(Hint::new(error)))
                    .child(
                        Switch::new("run-in-background")
                            .label(labels.1)
                            .checked(settings.run_in_background)
                            .on_change(|checked, window, cx| {
                                if let Err(error) = background::set_enabled(*checked, cx) {
                                    window.push_notification((NotificationType::Warning, error), cx);
                                }
                                window.refresh();
                            }),
                    )
                    .when(settings.run_in_background && !background::reachable(cx), |d| {
                        d.child(Hint::new("Background mode is unavailable. Keep Sessions open."))
                    });
                form.child(Field::new().label("Startup and background").child(switches))
            };
            #[cfg(any(sparkle, target_os = "windows"))]
            let form = form.child(crate::update_check::view::settings(settings.update_checks.interval, cx));
            dialog.title("Settings").w(px(520.)).child(form)
        });
    }

    fn open_menu(&mut self, id: SessionId, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (m, sub) = menu::open(|cx| session_menu(id, cx), window, cx, |this, _| this.menu = None);
        self.menu = Some((m, at, sub));
        cx.notify();
    }

    #[cfg(target_os = "windows")]
    fn quick_record(&self, cx: &App) -> impl IntoElement + use<> {
        use crate::quick::{QuickResult, Source};
        use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};

        let scroll = self.scroll.clone();
        Button::new("quick-record")
            .small()
            .h(px(crate::components::buttons::BUTTON_H))
            .icon(Icon::new(Lucide::CircleDot).text_color(theme::console(cx).record))
            .label("Quick Record")
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let item = |source: Source, icon: Icon| {
                    let scroll = scroll.clone();
                    PopupMenuItem::new(source.label().to_owned())
                        .icon(icon)
                        .on_click(move |_, window, cx| {
                            let state = AppState::global(cx);
                            if let Source::Application(app) = &source
                                && !state.read(cx).apps.iter().any(|a| a.app == *app)
                            {
                                window.push_notification(
                                    (NotificationType::Warning, "This application is no longer running."),
                                    cx,
                                );
                                return;
                            }
                            match state.update(cx, |s, cx| s.quick_record(source.clone(), cx)) {
                                Ok(QuickResult::Started(id)) => {
                                    // Reused quick sessions can be anywhere in the list.
                                    if let Some(i) = state.read(cx).sessions.iter().position(|s| s.id == id) {
                                        scroll.scroll_to_item(i);
                                    }
                                }
                                Ok(QuickResult::AlreadyActive(id)) => open_session_window(id, cx),
                                Err(e) => window.push_notification(
                                    (NotificationType::Warning, format!("Could not start Quick Record: {e}")),
                                    cx,
                                ),
                            }
                        })
                };
                let state = AppState::global(cx).read(cx);
                let caps = ar_capture::capabilities();
                let mut menu = menu
                    .scrollable(true)
                    .min_w(px(248.))
                    .max_w(px(320.))
                    .label(format!("Quick Record · {}", state.settings.default_format.label()))
                    .item(item(Source::Microphone, IconName::Mic.into()));
                if caps.system_capture {
                    menu = menu
                        .item(item(Source::System, Lucide::Volume2.into()))
                        .item(item(Source::Mix, Lucide::AudioLines.into()));
                }
                if caps.app_capture && !state.apps.is_empty() {
                    menu = menu.separator().label("Running applications");
                    for app in &state.apps {
                        let icon = if app.playing { Lucide::Volume2 } else { Lucide::AppWindow };
                        menu = menu.item(item(Source::Application(app.app.clone()), icon.into()));
                    }
                }
                menu
            })
    }

    /// Title, session counts and controls.
    fn render_bar(
        cards: &[Card],
        quick: Option<AnyElement>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let active = cards.iter().filter(|card| card.transport.active()).count();
        let paused = cards
            .iter()
            .filter(|card| card.transport == Transport::Paused)
            .count();
        let (activity, led) = if paused == 0 {
            ("running", c.led_green)
        } else if paused == active {
            ("paused", c.led_amber)
        } else {
            ("active", c.led_green)
        };
        // On Windows, reserve space for Quick Record and the caption
        // buttons. Collapse secondary labels first at the 560 px minimum.
        let width = window.viewport_size().width;
        let available = if quick.is_some() { width - px(180.) } else { width };
        let compact = quick.is_some() && width < px(740.);
        let narrow = quick.is_some() && width < px(650.);
        let import = if compact {
            icon_key("import", Lucide::FolderOpen, cx)
        } else {
            key_button("import", "Import…", Lucide::FolderOpen, false, cx)
        };
        TitleBar::new()
            .h(px(BAR_H))
            .gap(px(10.))
            .bg(theme.title_bar)
            .child(
                h_flex()
                    .h_full()
                    .flex_1()
                    .gap(px(if compact { 5. } else { 10. }))
                    .child(Title::new("Sessions"))
                    .when(!cards.is_empty() && available >= px(if active == 0 { 620. } else { 694. }), |d| {
                        d.child(Hint::new(ui::plural(cards.len(), "session")).text_sm())
                    })
                    .when(active > 0, |d| {
                        let label = if narrow { active.to_string() } else { format!("{active} {activity}") };
                        d.child(
                            h_flex()
                                .gap(px(6.))
                                .child(Led::new(led))
                                .child(Hint::new(label).text_sm()),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("library")
                            .icon(Icon::new(Lucide::CassetteTape))
                            .when(available >= px(665.), |b| b.label("Library"))
                            .small()
                            .ghost()
                            .tooltip("Recordings library")
                            .on_click(|_, _, cx| cx.defer(crate::library_window::open)),
                    )
                    .child(
                        Button::new("settings")
                            .icon(IconName::Settings)
                            .small()
                            .ghost()
                            .tooltip("Settings")
                            .on_click(|_, window, cx| Self::settings(window, cx)),
                    )
                    .child(
                        import
                            .tooltip(|window, cx| Tooltip::new("Import session from JSON").build(window, cx))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, window, cx| crate::transfer::import(window, cx)),
                    )
                    .children(quick)
                    .child(
                        key_button("new", if narrow { "New" } else { "New session" }, IconName::Plus, true, cx)
                            .when(narrow, |d| d.tooltip(|w, cx| Tooltip::new("New session").build(w, cx)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, _, cx| crate::new_session(cx)),
                    ),
            )
    }

    /// One session: LED, tape label and signal chain; the counter while it
    /// runs, the takes while it does not; transport controls and the menu.
    /// Clicking the card opens the session.
    fn render_card(card: Card, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let muted = theme.muted_foreground;
        let offset = AppState::global(cx).read(cx).local_offset;
        let id = card.id;
        let key = id.as_u128() as u64;
        let transport = card.transport;
        let active = transport.active();
        let paused = transport == Transport::Paused;
        let saving = transport == Transport::Saving;
        let (status, led) = ui::session_status(active, card.errors, card.waiting, &c);
        let (status, led) = match transport {
            Transport::Paused if card.errors > 0 || card.waiting > 0 => (format!("Paused · {status}"), led),
            Transport::Paused => ("Paused".into(), c.led_amber),
            Transport::Saving => ("Saving…".into(), c.led_amber),
            _ => (status, led),
        };
        let hover_line = theme::mix(c.module_line, theme.foreground, 0.25);
        let side = if active || saving {
            v_flex()
                .items_end()
                .gap(px(4.))
                .when(active, |d| {
                    d.child(
                        TapeCounter::new()
                            .text_size(px(13.))
                            .line_height(px(16.))
                            .child(format_counter(card.seconds)),
                    )
                })
                .child(Hint::new(status).when(paused || saving, |d| d.text_color(c.value)))
        } else {
            match card.last_take {
                None => v_flex().items_end().child(Hint::new("No takes yet")),
                Some(t) => v_flex()
                    .items_end()
                    .gap(px(3.))
                    .child(div().text_sm().child(ui::plural(card.takes, "take")))
                    .child(Hint::new(format!("last {}", when(t, offset)))),
            }
        };
        let pause = card.recording.then(|| {
            let (icon, tip) = if paused {
                (IconName::Play, "Resume recording in the same take")
            } else {
                (IconName::Pause, "Pause recording and keep monitoring")
            };
            icon_key(("pause", key), icon, cx)
                .when(paused, |d| d.text_color(c.value))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    AppState::global(cx).update(cx, |s, cx| s.set_paused(id, !paused, cx));
                })
        });
        let run = transport_button(("run", key), transport.action().0, active, &c, theme.foreground)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when_else(
                saving,
                |d| d.opacity(0.55).cursor_default(),
                |d| d.on_click(move |_, _, cx| transport.activate(id, cx)),
            );
        h_flex()
            .id(("session", key))
            .gap(px(12.))
            .pl(px(14.))
            .pr(px(8.))
            .py(px(12.))
            .rounded(px(8.))
            .module_surface(&c)
            .cursor_pointer()
            .hover(move |d| d.border_color(hover_line))
            .on_click(move |_, _, cx| open_session_window(id, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| this.open_menu(id, ev.position, window, cx)),
            )
            .child(Led::new(led).size(px(8.)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap(px(6.))
                            .child(theme::tape(card.name, false, &c).min_w_0().max_w(px(300.)))
                            .when(card.favorite, |d| {
                                d.child(Icon::new(IconName::StarFill).small().text_color(c.value))
                            }),
                    )
                    .child(chain(&card.sources, &card.outputs, muted, &c).text_color(theme.foreground.opacity(0.85))),
            )
            .child(side.flex_none())
            .child(h_flex().flex_none().gap(px(4.)).children(pause).child(run))
            .child(
                icon_key(("more", key), IconName::Ellipsis, cx)
                    .tooltip(|window, cx| Tooltip::new("More").build(window, cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_menu(id, ev.position, window, cx);
                        }),
                    ),
            )
            .into_any_element()
    }

    /// An empty slot where the first card will be.
    fn render_empty(cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let muted = theme.muted_foreground;
        let example = [Endpoint {
            label: "Mic".into(),
            app_icon: None,
            icon: IconName::Mic.into(),
            recorder: false,
        }];
        let take = [Endpoint {
            label: "WAV 24-bit".into(),
            app_icon: None,
            icon: Lucide::CircleDot.into(),
            recorder: true,
        }];
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(18.))
            .p(px(24.))
            .child(
                h_flex()
                    .w(px(300.))
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .border_dashed()
                    .border_color(c.module_line)
                    .child(Led::new(c.led_off).size(px(8.)))
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .opacity(0.6)
                            .child(h_flex().child(theme::tape("Untitled", true, &c)))
                            .child(chain(&example, &take, muted, &c).text_color(muted)),
                    ),
            )
            .child(
                v_flex()
                    .items_center()
                    .gap(px(4.))
                    .child(Title::new("No sessions yet").text_size(px(17.)))
                    .child(
                        div()
                            .max_w(px(340.))
                            .text_sm()
                            .text_center()
                            .text_color(muted)
                            .child("A session connects sources, such as an app or a microphone, to recorders and monitors."),
                    ),
            )
            .child(
                key_button("new-empty", "New session", IconName::Plus, false, cx)
                    .on_click(|_, _, cx| crate::new_session(cx)),
            )
    }
}

/// Right-click menu of a session card, also behind its ⋯ key.
fn session_menu(id: SessionId, cx: &mut App) -> ConsoleMenu {
    let (name, detail, transport, favorite) = {
        let s = AppState::global(cx).read(cx);
        let modules = s.session(id).map_or(0, |s| s.blocks.len());
        let takes = s.library.items.iter().filter(|r| r.session_id == id).count();
        (
            s.session(id).map(|s| s.name.clone()).unwrap_or_default(),
            format!("{} · {}", ui::plural(modules, "module"), ui::plural(takes, "take")),
            Transport::for_session(id, s),
            s.settings.favorites.contains(&id),
        )
    };
    let (action, icon) = transport.action();
    let (favorite_action, star) = if favorite {
        ("Remove from Favorites", IconName::StarOff)
    } else {
        ("Add to Favorites", IconName::Star)
    };
    ConsoleMenu::new(name, Some(detail.into()), cx)
        .entry(MenuEntry::new("Open", IconName::ExternalLink, move |_, cx| open_session_window(id, cx)).key("o", "O"))
        .entry(
            MenuEntry::new(action, icon, move |_, cx| transport.activate(id, cx))
                .key("s", "S")
                .disabled(transport == Transport::Saving),
        )
        .separator()
        .entry(
            MenuEntry::new(favorite_action, star, move |_, cx| {
                AppState::global(cx).update(cx, |s, cx| {
                    if favorite {
                        s.settings.favorites.remove(&id);
                    } else {
                        s.settings.favorites.insert(id);
                    }
                    s.save_settings(cx);
                });
            })
            .key("f", "F"),
        )
        .entry(
            MenuEntry::new("Rename…", Lucide::Pencil, move |window, cx| SessionsWindow::rename(id, window, cx))
                .key("r", "R"),
        )
        .entry(
            MenuEntry::new("Duplicate", IconName::Copy, move |_, cx| {
                AppState::global(cx).update(cx, |s, cx| s.duplicate_session(id, cx));
            })
            .key("d", "D"),
        )
        .entry(
            MenuEntry::new("Export session…", Lucide::FileDown, move |window, cx| {
                crate::transfer::export(id, window, cx);
            })
            .key("e", "E"),
        )
        .separator()
        .entry(
            MenuEntry::new("Delete…", IconName::Delete, move |window, cx| SessionsWindow::delete(id, window, cx))
                .key("backspace", "⌫")
                .danger()
                .disabled(transport != Transport::Stopped),
        )
}

impl Render for SessionsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let (ids, errors) = {
            let s = AppState::global(cx).read(cx);
            (s.sessions.iter().map(|s| s.id).collect::<Vec<_>>(), s.load_errors.clone())
        };
        let cards: Vec<Card> = ids.iter().filter_map(|id| card(*id, cx)).collect();
        #[cfg(target_os = "windows")]
        let quick = Some(self.quick_record(cx).into_any_element());
        #[cfg(not(target_os = "windows"))]
        let quick = None;
        let bar = Self::render_bar(&cards, quick, window, cx).into_any_element();
        #[cfg(any(sparkle, target_os = "windows"))]
        let notice = crate::update_check::view::notice(cx).map(IntoElement::into_any_element);
        #[cfg(not(any(sparkle, target_os = "windows")))]
        let notice: Option<AnyElement> = None;
        let body = if cards.is_empty() {
            Self::render_empty(cx).into_any_element()
        } else {
            let rows: Vec<AnyElement> = cards
                .into_iter()
                .map(|card| Self::render_card(card, cx))
                .collect();
            v_flex()
                .id("sessions")
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(12.))
                .gap(px(8.))
                .children(rows)
                .into_any_element()
        };
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(bar)
            .child(body)
            .children(notice)
            .when(!errors.is_empty(), |d| {
                d.child(
                    v_flex()
                        .px(px(14.))
                        .py(px(10.))
                        .gap(px(2.))
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.title_bar)
                        .text_xs()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.record)
                                .child("Some session files could not be opened:"),
                        )
                        .children(
                            errors
                                .into_iter()
                                .map(|e| div().text_color(theme.muted_foreground).child(e)),
                        ),
                )
            })
            .children(self.menu.as_ref().map(|(m, at, _)| menu::overlay(m, *at)))
    }
}
