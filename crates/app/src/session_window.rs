//! Window of one session: graph editor, sidebar (Blocks, Recordings, Info)
//! and the Run/Stop bar.

use ar_engine::BlockState;
use ar_graph::{BlockKind, BlockRole, RecorderParams, SessionId};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::{ActiveTheme, IconName, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;

use crate::components::{Hint, SectionTitle, StatusDot};
use crate::editor::{DragPreview, EditorEvent, GraphEditor, LibraryDrag, Selection};
use crate::inspector::Inspector;
use crate::live::{SessionLive, format_clock};
use crate::recordings::RecordingsPanel;
use crate::state::{AppEvent, AppState};
use crate::ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Blocks,
    Recordings,
    Info,
}

pub struct SessionWindow {
    session: SessionId,
    editor: Entity<GraphEditor>,
    inspector: Entity<Inspector>,
    recordings: Entity<RecordingsPanel>,
    live: Entity<SessionLive>,
    tab: Tab,
    sidebar: bool,
    _subs: Vec<Subscription>,
}

impl SessionWindow {
    pub fn new(session: SessionId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let live = cx.new(|cx| SessionLive::new(session, cx));
        let editor = cx.new(|cx| GraphEditor::new(session, live.clone(), cx));
        let inspector = cx.new(|cx| Inspector::new(session, live.clone(), cx));
        let recordings = cx.new(|cx| RecordingsPanel::new(session, cx));
        let state = AppState::global(cx);
        let subs = vec![
            cx.subscribe_in(&editor, window, |this, editor, ev: &EditorEvent, window, cx| {
                let EditorEvent::SelectionChanged = ev;
                let block = match editor.read(cx).selection {
                    Selection::Block(id) => Some(id),
                    _ => None,
                };
                this.inspector.update(cx, |i, cx| i.set_block(block, window, cx));
                if block.is_some() {
                    this.tab = Tab::Info;
                }
                cx.notify();
            }),
            cx.subscribe_in(&state, window, |this, _, ev: &AppEvent, window, cx| {
                let AppEvent::Notice(session, msg) = ev;
                if session.is_none_or(|s| s == this.session) {
                    window.push_notification((NotificationType::Warning, msg.clone()), cx);
                }
            }),
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.observe(&live, |_, _, cx| cx.notify()),
        ];
        Self {
            session,
            editor,
            inspector,
            recordings,
            live,
            tab: Tab::Blocks,
            sidebar: true,
            _subs: subs,
        }
    }

    fn toggle_run(&mut self, cx: &mut Context<Self>) {
        let session = self.session;
        AppState::global(cx).update(cx, |s, cx| {
            if s.is_running(session) {
                s.stop_session(session, cx);
            } else {
                s.start_session(session, cx);
            }
        });
    }

    fn render_tab_button(&self, tab: Tab, label: &'static str, icon: IconName, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let selected = self.tab == tab;
        v_flex()
            .id(label)
            .flex_1()
            .items_center()
            .gap_1()
            .py_2()
            .cursor_pointer()
            .text_xs()
            .text_color(if selected { theme.primary } else { theme.muted_foreground })
            .child(gpui_kit::component::Icon::new(icon).small())
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tab = tab;
                cx.notify();
            }))
    }

    fn render_library(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let caps = ar_capture::capabilities();
        let default_format = AppState::global(cx).read(cx).settings.default_format;
        let groups = [
            ("Sources", BlockRole::Source),
            ("Processing", BlockRole::Processor),
            ("Outputs", BlockRole::Sink),
        ];
        let descriptions = |k: &BlockKind| -> &'static str {
            match k {
                BlockKind::Application(_) => "Audio of one application",
                BlockKind::SystemAudio => "Everything the system plays",
                BlockKind::InputDevice(_) => "Microphone or audio interface",
                BlockKind::Volume(_) => "Gain and mute",
                BlockKind::Meter => "Peak and RMS levels",
                BlockKind::Limiter(_) => "Keeps peaks under a ceiling",
                BlockKind::Compressor(_) => "Evens out loudness",
                BlockKind::Eq5(_) => "Five-band equalizer",
                BlockKind::SpeechDenoise(_) => "Removes background noise from speech",
                BlockKind::OutputDevice(_) => "Listen on speakers or headphones",
                BlockKind::Recorder(_) => "Records to a file",
            }
        };
        let editor = self.editor.clone();
        v_flex()
            .id("library")
            .size_full()
            .overflow_y_scroll()
            .p_2()
            .gap_1()
            .children(groups.into_iter().map(|(title, role)| {
                let editor = editor.clone();
                v_flex()
                    .gap_1()
                    .child(SectionTitle::new(title).pt_2().px_1())
                    .children(
                        BlockKind::library()
                            .into_iter()
                            .filter(|k| k.role() == role)
                            .enumerate()
                            .map(|(i, kind)| {
                                let kind = match kind {
                                    BlockKind::Recorder(_) => BlockKind::Recorder(RecorderParams {
                                        format: default_format,
                                        ..Default::default()
                                    }),
                                    k => k,
                                };
                                let unsupported = matches!(kind, BlockKind::Application(_) | BlockKind::SystemAudio)
                                    && !caps.app_capture;
                                let title: SharedString = kind.title().into();
                                let desc: SharedString = if unsupported {
                                    caps.reason.clone().unwrap_or_default().into()
                                } else {
                                    descriptions(&kind).into()
                                };
                                let drag = LibraryDrag(kind.clone());
                                let editor = editor.clone();
                                let kind_click = kind.clone();
                                h_flex()
                                    .id(SharedString::from(format!("lib-{title}-{i}")))
                                    .gap_2()
                                    .p_2()
                                    .rounded_md()
                                    .when(!unsupported, |d| {
                                        d.cursor_grab()
                                            .hover(|d| d.bg(theme.muted))
                                            .on_drag(drag, move |d, _, _, cx| {
                                                cx.new(|_| DragPreview(d.0.title().into()))
                                            })
                                            .on_click(move |_, window, cx| {
                                                let kind = kind_click.clone();
                                                editor.update(cx, |e, cx| e.add_block(kind, None, window, cx));
                                            })
                                    })
                                    .when(unsupported, |d| d.opacity(0.5))
                                    .child(
                                        div()
                                            .size(px(28.))
                                            .rounded_md()
                                            .bg(ui::block_color(!unsupported))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(ui::kind_icon(&kind).small().text_color(white())),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .child(div().text_sm().child(title))
                                            .child(Hint::new(desc)),
                                    )
                            }),
                    )
            }))
    }

    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = AppState::global(cx);
        let running = state.read(cx).is_running(self.session);
        let live = self.live.read(cx);
        let seconds = if running { live.seconds } else { 0.0 };
        let errors = live
            .blocks
            .values()
            .filter(|b| b.state == Some(BlockState::Error))
            .count();
        let waiting = live
            .blocks
            .values()
            .filter(|b| b.state == Some(BlockState::Waiting))
            .count();
        let (status, color) = if !running {
            ("Stopped".to_string(), theme.muted_foreground)
        } else if errors > 0 {
            (format!("Running · {errors} block(s) with errors"), ui::error_color())
        } else if waiting > 0 {
            (format!("Running · waiting for {waiting} source(s)"), ui::warn_color())
        } else {
            ("Running".to_string(), ui::ok_color())
        };
        h_flex()
            .h(px(52.))
            .px_4()
            .gap_4()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                Button::new("run")
                    .label(if running { "Stop" } else { "Run" })
                    .icon(if running { IconName::Square } else { IconName::Play })
                    .when(running, |b| b.danger())
                    .when(!running, |b| b.primary())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_run(cx))),
            )
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::MEDIUM)
                    .min_w(px(90.))
                    .child(format_clock(seconds)),
            )
            .child(StatusDot::new(color))
            .child(div().text_sm().child(status))
            .child(div().flex_1())
            .when(running, |d| d.child(Hint::new("Stop the session to edit connections")))
            .child(
                Button::new("sidebar")
                    .icon(if self.sidebar { IconName::PanelRightClose } else { IconName::PanelRightOpen })
                    .ghost()
                    .tooltip(if self.sidebar { "Hide sidebar" } else { "Show sidebar" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar = !this.sidebar;
                        cx.notify();
                    })),
            )
    }
}

impl Render for SessionWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content: AnyElement = match self.tab {
            Tab::Blocks => self.render_library(cx).into_any_element(),
            Tab::Recordings => self.recordings.clone().into_any_element(),
            Tab::Info => self.inspector.clone().into_any_element(),
        };
        let tabs = h_flex()
            .border_b_1()
            .border_color(theme.border)
            .child(self.render_tab_button(Tab::Blocks, "Blocks", IconName::LayoutDashboard, cx))
            .child(self.render_tab_button(Tab::Recordings, "Recordings", IconName::Folder, cx))
            .child(self.render_tab_button(Tab::Info, "Info", IconName::Info, cx));
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(div().flex_1().h_full().min_w_0().child(self.editor.clone()))
                    .when(self.sidebar, |d| {
                        d.child(
                            v_flex()
                                .w(px(330.))
                                .h_full()
                                .border_l_1()
                                .border_color(theme.border)
                                .bg(theme.background)
                                .child(tabs)
                                .child(div().flex_1().min_h_0().child(content)),
                        )
                    }),
            )
            .child(self.render_bar(cx))
    }
}

pub fn open_session_window(session: SessionId, cx: &mut App) {
    let state = AppState::global(cx);
    if let Some(handle) = state.read(cx).windows.get(&session).cloned()
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let title = state
        .read(cx)
        .session(session)
        .map(|s| s.name.clone())
        .unwrap_or_default();
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1240.), px(780.)),
            cx,
        ))),
        window_min_size: Some(size(px(900.), px(600.))),
        ..Default::default()
    };
    let result = gpui_kit::open_window(options, cx, |window, cx| {
        let st = AppState::global(cx);
        window.on_window_should_close(cx, move |_, cx| {
            st.update(cx, |s, _| {
                s.windows.remove(&session);
            });
            true
        });
        cx.new(|cx| SessionWindow::new(session, window, cx))
    });
    match result {
        Ok((handle, _)) => {
            state.update(cx, |s, _| {
                s.windows.insert(session, handle);
            });
        }
        Err(e) => tracing::error!("opening session window: {e}"),
    }
}
