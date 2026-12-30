//! Window of one session: transport bar on top, module palette on the
//! left, graph editor, inspector on the right and the takes drawer below.

use ar_engine::BlockState;
use ar_graph::{BlockKind, BlockRole, RecorderParams, SessionId};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Selectable, Sizable, TitleBar, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::components::buttons::{key_button, transport_pill};
use crate::components::menu::{self, ConsoleMenu};
use crate::components::{Hint, Led, SectionTitle, TapeCounter, Title};
use crate::editor::{DragPreview, EditorEvent, GraphEditor, LibraryDrag, Selection};
use crate::inspector::{Inspector, InspectorEvent};
use crate::live::{SessionLive, format_counter};
use crate::motion::{self, Swap, Tween};
use crate::recordings::{RecordingsPanel, take_chip, take_menu};
use crate::runtime::SessionRuntime;
use crate::state::{AppEvent, AppState};
use crate::theme::{self, ModuleSurface as _};
use crate::ui;

/// Height of the transport bar, which is also the window's title bar.
const BAR_H: f32 = 46.0;
/// Takes shown as chips while the drawer is closed.
const CHIPS: usize = 3;
const PALETTE_W: f32 = 232.0;
const INSPECTOR_W: f32 = 320.0;
/// Inspector width while a response graph is expanded.
const INSPECTOR_WIDE: f32 = 560.0;
const TAKES_H: f32 = 280.0;
/// How far a side panel slides while it fades in.
const PANEL_SLIDE: f32 = 16.0;
/// Line height of the tape counter, and the travel of its digit reels.
const COUNTER_LINE: f32 = 18.0;

pub struct SessionWindow {
    session: SessionId,
    editor: Entity<GraphEditor>,
    inspector: Entity<Inspector>,
    takes: Entity<RecordingsPanel>,
    live: Entity<SessionLive>,
    /// Module group shown in the palette, if open.
    palette: Option<BlockRole>,
    /// Group whose modules the palette shows, also while it closes.
    palette_shown: BlockRole,
    palette_width: Tween,
    inspector_open: bool,
    /// Width in pixels: 0 when closed.
    inspector_width: Tween,
    /// Width the inspector's content is laid out at while it closes.
    inspector_inner: f32,
    takes_open: bool,
    takes_height: Tween,
    start_label: Swap<SharedString>,
    /// Square while running, dot while stopped.
    start_mark: Swap<bool>,
    status: Swap<SharedString>,
    counter: Vec<Swap<char>>,
    /// Right-click menu of a take chip.
    take_menu: Option<(Entity<ConsoleMenu>, Point<Pixels>, Subscription)>,
    _subs: Vec<Subscription>,
}

impl SessionWindow {
    pub fn new(session: SessionId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let live = cx.new(|cx| SessionLive::new(session, cx));
        let editor = cx.new(|cx| GraphEditor::new(session, live.clone(), cx));
        let inspector = cx.new(|cx| Inspector::new(session, live.clone(), cx));
        let takes = cx.new(|cx| RecordingsPanel::new(session, cx));
        let state = AppState::global(cx);
        let subs = vec![
            // Selecting fills the inspector; only a click opens it, so
            // moving a module leaves a closed inspector closed.
            cx.subscribe_in(&editor, window, |this, editor, ev: &EditorEvent, window, cx| {
                match ev {
                    EditorEvent::SelectionChanged => {
                        let block = match editor.read(cx).selection {
                            Selection::Block(id) => Some(id),
                            _ => None,
                        };
                        this.inspector
                            .update(cx, |i, cx| i.set_block(block, window, cx));
                        this.update_inspector(cx);
                    }
                    EditorEvent::Inspect => this.set_inspector(true, cx),
                }
                cx.notify();
            }),
            cx.subscribe(&inspector, |this, _, ev: &InspectorEvent, cx| {
                let InspectorEvent::WidthChanged = ev;
                this.update_inspector(cx);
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
        // The canvas gets the whole width; an empty session starts with
        // the sources to add.
        let empty = state
            .read(cx)
            .session(session)
            .is_none_or(|s| s.blocks.is_empty());
        Self {
            session,
            editor,
            inspector,
            takes,
            live,
            palette: empty.then_some(BlockRole::Source),
            palette_shown: BlockRole::Source,
            palette_width: Tween::at(if empty { 1.0 } else { 0.0 }),
            inspector_open: false,
            inspector_width: Tween::at(0.0),
            inspector_inner: INSPECTOR_W,
            takes_open: false,
            takes_height: Tween::at(0.0),
            start_label: Swap::new("START".into()),
            start_mark: Swap::new(false),
            status: Swap::new("Stopped".into()),
            counter: format_counter(0.0).chars().map(Swap::new).collect(),
            take_menu: None,
            _subs: subs,
        }
    }

    fn set_inspector(&mut self, open: bool, cx: &App) {
        self.inspector_open = open;
        self.update_inspector(cx);
    }

    /// Moves the inspector to its width: closed, normal, or wide for an
    /// expanded graph. Panels open over `SLOW` and close over `MEDIUM`
    /// (panel reveal); changing width takes `RESIZE` (card resize).
    fn update_inspector(&mut self, cx: &App) {
        let to = if !self.inspector_open {
            0.0
        } else if self.inspector.read(cx).wants_wide(cx) {
            INSPECTOR_WIDE
        } else {
            INSPECTOR_W
        };
        let duration = if to == 0.0 {
            motion::MEDIUM
        } else if self.inspector_width.target() == 0.0 {
            motion::SLOW
        } else {
            motion::RESIZE
        };
        self.inspector_width.go(to, duration, motion::smooth_out, cx);
        if to > 0.0 {
            self.inspector_inner = to;
        }
    }

    /// The drawer grows and shrinks like an accordion.
    fn set_takes(&mut self, open: bool, cx: &App) {
        self.takes_open = open;
        self.takes_height
            .go(if open { 1.0 } else { 0.0 }, motion::FAST, motion::smooth_out, cx);
    }

    /// Opens the palette on `role`, switches group, or closes it when the
    /// group is already shown.
    fn toggle_palette(&mut self, role: BlockRole, cx: &App) {
        if self.palette == Some(role) {
            self.palette = None;
            self.palette_width
                .go(0.0, motion::MEDIUM, motion::smooth_out, cx);
        } else {
            self.palette = Some(role);
            self.palette_shown = role;
            self.palette_width.go(1.0, motion::SLOW, motion::smooth_out, cx);
        }
    }

    fn animating(&self) -> bool {
        self.palette_width.is_running()
            || self.inspector_width.is_running()
            || self.takes_height.is_running()
            || self.start_label.is_running()
            || self.start_mark.is_running()
            || self.status.is_running()
            || self.counter.iter().any(Swap::is_running)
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

    /// Session name, transport controls, tape counter and session state.
    fn render_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let state = AppState::global(cx);
        let state = state.read(cx);
        let name = state
            .session(self.session)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let runtime = state.runtimes.get(&self.session);
        let running = runtime.is_some();
        let recording = runtime
            .zip(state.session(self.session))
            .is_some_and(|(rt, session)| rt.has_running_recorder(session));
        let saving = state.is_finishing(self.session);
        let paused = runtime.is_some_and(SessionRuntime::is_paused);
        let (seconds, errors, waiting) = {
            let live = self.live.read(cx);
            let count = |st: BlockState| live.blocks.values().filter(|b| b.state == Some(st)).count();
            (if running { live.seconds } else { 0.0 }, count(BlockState::Error), count(BlockState::Waiting))
        };
        let (status, led) = ui::session_status(running, errors, waiting, &c);
        let (status, led) = if saving {
            ("Saving…".into(), c.led_amber)
        } else if paused && (errors > 0 || waiting > 0) {
            (format!("Paused · {status}"), led)
        } else if paused {
            ("Paused".into(), c.led_amber)
        } else {
            (status, led)
        };
        self.start_label
            .set(if running { "STOP" } else { "START" }.into(), motion::QUICK, cx);
        self.start_mark.set(running, motion::FAST, cx);
        self.status.set(status.into(), motion::QUICK, cx);
        for (digit, ch) in self.counter.iter_mut().zip(format_counter(seconds).chars()) {
            digit.set(ch, motion::FAST, cx);
        }
        // The fill and the mark cross-fade with the mark's swap.
        let (marks, fill) = match self.start_mark.outgoing() {
            None => (vec![(running, 1.0)], if running { 1.0 } else { 0.0 }),
            Some((old, p)) => {
                let e = motion::in_out(p);
                (vec![(*old, 1.0 - e), (running, e)], if running { e } else { 1.0 - e })
            }
        };
        let mark = div()
            .relative()
            .size(px(8.))
            .children(marks.into_iter().map(|(square, e)| {
                // Grows from a quarter of its size, as in the icon swap.
                let size = 8.0 * (0.25 + 0.75 * e);
                div()
                    .absolute()
                    .left(px((8.0 - size) / 2.0))
                    .top(px((8.0 - size) / 2.0))
                    .size(px(size))
                    .opacity(e)
                    .map(|d| if square { d.bg(white()) } else { d.rounded_full().bg(c.record) })
            }));
        let start = transport_pill("start", fill, &c, theme.foreground)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when_else(
                saving,
                |d| d.opacity(0.55).cursor_default(),
                |d| d.on_click(cx.listener(|this, _, _, cx| this.toggle_run(cx))),
            )
            .child(mark)
            .child(motion::text_swap(&self.start_label));
        let pause = recording.then(|| {
            let (label, icon, tip) = if paused {
                ("Resume", IconName::Play, "Resume recording in the same take")
            } else {
                ("Pause", IconName::Pause, "Pause recording and keep monitoring")
            };
            key_button("pause", label, icon, paused, cx)
                .w(px(92.))
                .justify_center()
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    AppState::global(cx).update(cx, |s, cx| s.set_paused(this.session, !paused, cx));
                }))
        });
        let counter = TapeCounter::new()
            .dim(!running)
            .px(px(10.))
            .py(px(3.))
            .text_size(px(15.))
            .line_height(px(COUNTER_LINE))
            .child(h_flex().children(self.counter.iter().map(|digit| {
                if digit.current().is_ascii_digit() {
                    motion::reel_digit(digit, px(COUNTER_LINE))
                } else {
                    div().child(digit.current().to_string())
                }
            })));
        let toggle = |id: &'static str, icon: Icon, on: bool, tip: &'static str| {
            Button::new(id)
                .icon(icon)
                .small()
                .ghost()
                .when(on, |b| b.selected(true))
                .tooltip(tip)
        };
        TitleBar::new()
            .h(px(BAR_H))
            .pr(px(10.))
            .bg(theme.title_bar)
            .child(
                h_flex()
                    .h_full()
                    .flex_1()
                    .gap(px(14.))
                    .child(Title::new(name).min_w_0().max_w(px(260.)).truncate())
                    .child(start)
                    .children(pause)
                    .child(counter)
                    .child(
                        h_flex().gap(px(6.)).child(Led::new(led)).child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(motion::text_swap(&self.status)),
                        ),
                    )
                    .child(div().flex_1())
                    .when(running, |d| d.child(Hint::new("Connections locked").truncate()))
                    .child(
                        toggle("export", Icon::new(Lucide::FileDown), false, "Export session…").on_click(
                            cx.listener(|this, _, window, cx| crate::transfer::export(this.session, window, cx)),
                        ),
                    )
                    .child(toggle("takes-toggle", Icon::new(Lucide::CassetteTape), self.takes_open, "Takes").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.set_takes(!this.takes_open, cx);
                            cx.notify();
                        }),
                    ))
                    .child(
                        toggle(
                            "inspector-toggle",
                            Icon::new(if self.inspector_open {
                                IconName::PanelRightClose
                            } else {
                                IconName::PanelRightOpen
                            }),
                            self.inspector_open,
                            "Inspector",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_inspector(!this.inspector_open, cx);
                            cx.notify();
                        })),
                    ),
            )
    }

    /// Buttons that open the palette with one group of modules.
    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let groups = [
            ("Sources", BlockRole::Source, Lucide::AudioLines),
            ("Processing", BlockRole::Processor, Lucide::SlidersHorizontal),
            ("Outputs", BlockRole::Sink, Lucide::Speaker),
        ];
        v_flex()
            .w(px(44.))
            .h_full()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .pt(px(10.))
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .children(groups.into_iter().map(|(title, role, icon)| {
                let open = self.palette == Some(role);
                div()
                    .id(title)
                    .size(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .module_surface(&c)
                    .when(open, |d| d.border_color(theme.ring))
                    .hover(|d| d.bg(theme.accent))
                    .tooltip(move |window, cx| Tooltip::new(title).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_palette(role, cx);
                        cx.notify();
                    }))
                    .child(
                        Icon::new(icon)
                            .small()
                            .text_color(if open { c.value } else { theme.muted_foreground }),
                    )
            }))
    }

    /// Modules of one group; drag one onto the canvas or click to add it.
    fn render_palette(&self, role: BlockRole, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let caps = ar_capture::capabilities();
        let default_format = AppState::global(cx).read(cx).settings.default_format;
        let title = match role {
            BlockRole::Source => "Sources",
            BlockRole::Processor => "Processing",
            BlockRole::Sink => "Outputs",
        };
        let description = |k: &BlockKind| -> &'static str {
            match k {
                BlockKind::Application(_) => "Audio of one application",
                BlockKind::SystemAudio => "Everything the system plays",
                BlockKind::InputDevice(_) => "Microphone or audio interface",
                BlockKind::Volume(_) => "Level up or down, mute",
                BlockKind::Meter => "Peak and RMS levels",
                BlockKind::Limiter(_) => "Keeps peaks under a ceiling",
                BlockKind::Compressor(_) => "Evens out loudness",
                BlockKind::Eq5(_) => "Five-band equalizer",
                BlockKind::SpeechDenoise(_) => "Removes background noise from speech",
                BlockKind::OutputDevice(_) => "Listen on speakers or headphones",
                BlockKind::Recorder(_) => "Records takes to files",
            }
        };
        let editor = self.editor.clone();
        v_flex()
            .id("palette")
            .w(px(232.))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .p_2()
            .gap_1()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .child(SectionTitle::new(title).px_1().pt_1())
            .child(Hint::new("Drag onto the canvas, or click to add").px_1().pb_1())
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
                        let unsupported =
                            matches!(kind, BlockKind::Application(_) | BlockKind::SystemAudio) && !caps.app_capture;
                        let name: SharedString = kind.title().into();
                        let desc: SharedString = if unsupported {
                            caps.reason.clone().unwrap_or_default().into()
                        } else {
                            description(&kind).into()
                        };
                        let drag = LibraryDrag(kind.clone());
                        let editor = editor.clone();
                        let kind_click = kind.clone();
                        h_flex()
                            .id(SharedString::from(format!("lib-{name}-{i}")))
                            .gap_2()
                            .p_2()
                            .rounded_md()
                            .when(!unsupported, |d| {
                                d.cursor_grab()
                                    .hover(|d| d.bg(theme.accent))
                                    .on_drag(drag, move |d, _, _, cx| cx.new(|_| DragPreview(d.0.title().into())))
                                    .on_click(move |_, window, cx| {
                                        let kind = kind_click.clone();
                                        editor.update(cx, |e, cx| e.add_block(kind, None, window, cx));
                                    })
                            })
                            .when(unsupported, |d| d.opacity(0.5))
                            .child(
                                div()
                                    .size(px(30.))
                                    .flex_none()
                                    .rounded(px(6.))
                                    .module_surface(&c)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(ui::kind_icon(&kind).small().text_color(theme.muted_foreground)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(name))
                                    .child(Hint::new(desc)),
                            )
                    }),
            )
    }

    /// The latest takes as chips, and the full list when opened.
    fn render_takes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let entries = AppState::global(cx).read(cx).library.for_session(self.session);
        let chips: Vec<AnyElement> = if self.takes_open {
            Vec::new()
        } else {
            entries
                .iter()
                .take(CHIPS)
                .map(|e| {
                    let entry = e.clone();
                    let on_menu = cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        let entry = entry.clone();
                        let (m, sub) =
                            menu::open(|cx| take_menu(&entry, cx), window, cx, |this, _| this.take_menu = None);
                        this.take_menu = Some((m, ev.position, sub));
                        cx.notify();
                    });
                    take_chip(e, cx, on_menu)
                })
                .collect()
        };
        let open = self.takes_height.value();
        let count = match entries.len() {
            0 => "none yet".to_string(),
            n => ui::plural(n, "take"),
        };
        v_flex()
            .flex_none()
            .bg(theme.title_bar)
            .border_t_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .h(px(48.))
                    .px(px(14.))
                    .gap(px(10.))
                    .child(SectionTitle::new("Takes"))
                    .child(Hint::new(count))
                    .children(chips)
                    .child(div().flex_1())
                    .when(!entries.is_empty(), |d| {
                        d.child(
                            Button::new("takes-more")
                                .label(if self.takes_open { "Hide" } else { "Show all" })
                                // The chevron turns over with the drawer.
                                .icon(Icon::new(IconName::ChevronUp).rotate(radians(std::f32::consts::PI * open)))
                                .small()
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_takes(!this.takes_open, cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(open > 0.001, |d| {
                // The list keeps its full height and is uncovered, so its
                // rows do not reflow while the drawer moves.
                d.child(
                    div()
                        .h(px(TAKES_H * open))
                        .overflow_hidden()
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .child(div().h(px(TAKES_H)).child(self.takes.clone())),
                )
            })
    }
}

impl Render for SessionWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let bar = self.render_bar(cx).into_any_element();
        // Side panels keep their full width inside a clip that grows, and
        // slide in a little while they fade (panel reveal).
        let palette_open = self.palette_width.value();
        let palette = (palette_open > 0.001).then(|| {
            div()
                .h_full()
                .flex_none()
                .w(px(PALETTE_W * palette_open))
                .overflow_hidden()
                .child(
                    div()
                        .relative()
                        .left(px(-PANEL_SLIDE * (1.0 - palette_open)))
                        .w(px(PALETTE_W))
                        .h_full()
                        .opacity(palette_open)
                        .child(self.render_palette(self.palette_shown, cx)),
                )
        });
        let inspector_w = self.inspector_width.value();
        let inspector = (inspector_w > 0.5).then(|| {
            // Growing, the content is laid out at the final width and
            // uncovered; shrinking, it follows the edge.
            let target = self.inspector_width.target();
            let inner = if target == 0.0 { self.inspector_inner } else { target.max(inspector_w) };
            let shown = (inspector_w / INSPECTOR_W).min(1.0);
            div()
                .h_full()
                .flex_none()
                .w(px(inspector_w))
                .overflow_hidden()
                .border_l_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .child(
                    div()
                        .relative()
                        .left(px(PANEL_SLIDE * (1.0 - shown)))
                        .w(px(inner))
                        .h_full()
                        .opacity(shown)
                        .child(self.inspector.clone()),
                )
        });
        let takes = self.render_takes(cx).into_any_element();
        if self.animating() {
            window.request_animation_frame();
        }
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(bar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_rail(cx))
                    .children(palette)
                    .child(div().flex_1().h_full().min_w_0().child(self.editor.clone()))
                    .children(inspector),
            )
            .child(takes)
            .children(self.take_menu.as_ref().map(|(m, at, _)| menu::overlay(m, *at)))
    }
}

pub fn open_session_window(session: SessionId, cx: &mut App) {
    #[cfg(target_os = "macos")]
    crate::background::foreground(cx);
    let state = AppState::global(cx);
    if let Some(handle) = state.read(cx).windows.get(&session).copied()
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let title = state
        .read(cx)
        .session(session)
        .map(|s| s.name.clone())
        .unwrap_or_default();
    let base = TitleBar::window_options();
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: true,
            // Centered in the transport bar.
            traffic_light_position: Some(point(px(14.), px((BAR_H - 14.) / 2.))),
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(800.)), cx))),
        window_min_size: Some(size(px(960.), px(600.))),
        ..base
    };
    let result = open_window(options, cx, |window, cx| {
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
