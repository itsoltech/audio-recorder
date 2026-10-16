//! Suggests recording when an app used by a session starts a call, i.e.
//! starts recording from the microphone, and suggests stopping when the
//! call ends. Each suggestion is a small window in the top right corner of
//! the screen that does not take focus from the call.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ar_graph::{AppRef, BlockKind, SessionId};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::*;

use crate::components::buttons::{text_button, transport_button};
use crate::live::format_counter;
use crate::motion;
use crate::state::AppState;
use crate::theme;
use crate::ui::app_key;

const WIDTH: f32 = 372.0;
/// Height of a suggestion with one session; each further session adds a
/// row.
const HEIGHT: f32 = 146.0;
const SESSION_ROW: f32 = 36.0;
/// Transparent space around the card inside the window, holding its
/// shadow; the shadow stays within it so it is not cut at the window edge.
const MARGIN: f32 = 16.0;

#[derive(Default)]
struct CallPrompts {
    /// Open suggestion windows by app key.
    windows: HashMap<String, AnyWindowHandle>,
    /// Sessions started from a suggestion, and the app whose call it was.
    started: HashMap<SessionId, AppRef>,
}

impl Global for CallPrompts {}

/// Sessions with an Application module capturing `app`.
fn sessions_with(app: &AppRef, cx: &App) -> Vec<(SessionId, String)> {
    let key = app_key(app);
    let state = AppState::global(cx).read(cx);
    state
        .sessions
        .iter()
        .filter(|s| !state.is_running(s.id))
        .filter(|s| {
            s.blocks.iter().any(|b| {
                matches!(&b.kind, BlockKind::Application(p) if p.app.as_ref().is_some_and(|a| app_key(a) == key))
            })
        })
        .map(|s| (s.id, s.name.clone()))
        .take(3)
        .collect()
}

/// Reacts to apps starting and stopping a call.
pub fn microphone_changed(started: Vec<AppRef>, stopped: Vec<String>, cx: &mut App) {
    if !AppState::global(cx).read(cx).settings.suggest_recording {
        return;
    }
    cx.default_global::<CallPrompts>();
    for key in &stopped {
        close(key, cx);
        let ended: Vec<(SessionId, AppRef)> = cx
            .global::<CallPrompts>()
            .started
            .iter()
            .filter(|(_, app)| &app_key(app) == key)
            .map(|(id, app)| (*id, app.clone()))
            .collect();
        for (session, app) in ended {
            cx.global_mut::<CallPrompts>().started.remove(&session);
            let state = AppState::global(cx).read(cx);
            if !state.is_running(session) {
                continue;
            }
            let name = state.session(session).map(|s| s.name.clone()).unwrap_or_default();
            open(app, Prompt::Stop { session, name }, cx);
        }
    }
    for app in started {
        let sessions = sessions_with(&app, cx);
        if !sessions.is_empty() {
            close(&app_key(&app), cx);
            open(app, Prompt::Start { sessions }, cx);
        }
    }
}

fn close(key: &str, cx: &mut App) {
    if let Some(handle) = cx.global_mut::<CallPrompts>().windows.remove(key) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

enum Prompt {
    Start { sessions: Vec<(SessionId, String)> },
    Stop { session: SessionId, name: String },
}

fn open(app: AppRef, prompt: Prompt, cx: &mut App) {
    let Some(display) = cx.primary_display() else { return };
    let area = display.visible_bounds();
    // Below any suggestions already shown.
    let index = cx.global::<CallPrompts>().windows.len() as f32;
    let height = match &prompt {
        Prompt::Start { sessions } if sessions.len() > 1 => HEIGHT + SESSION_ROW * sessions.len() as f32,
        _ => HEIGHT,
    };
    let size = size(px(WIDTH + 2.0 * MARGIN), px(height + 2.0 * MARGIN));
    let origin = point(
        area.origin.x + area.size.width - size.width - px(6.),
        area.origin.y + px(6.) + px(index * (HEIGHT + MARGIN)),
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size))),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: Some(display.id()),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let key = app_key(&app);
    // Without gpui-kit's root, which paints the theme background over the
    // whole window and would hide the transparent corners.
    match cx.open_window(options, |_, cx| cx.new(|cx| CallPrompt::new(app, prompt, cx))) {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, _| remove_system_shadow(window));
            cx.global_mut::<CallPrompts>().windows.insert(key, handle.into());
        }
        Err(e) => tracing::warn!("call suggestion window: {e}"),
    }
}

/// macOS draws a window shadow around the whole window, the transparent
/// margin included, which shows as a frame around the card. The card draws
/// its own shadow, so the system one is turned off.
#[cfg(target_os = "macos")]
fn remove_system_shadow(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else { return };
    // SAFETY: GPUI hands out the window's live content view, and this runs
    // on the main thread while the window exists.
    let view = unsafe { &*(appkit.ns_view.as_ptr() as *const objc2_app_kit::NSView) };
    if let Some(ns_window) = view.window() {
        ns_window.setHasShadow(false);
    }
}

#[cfg(not(target_os = "macos"))]
fn remove_system_shadow(_: &Window) {}

struct CallPrompt {
    app: AppRef,
    prompt: Prompt,
    /// When the call was noticed, for the call timer.
    since: Instant,
    _tick: Task<()>,
}

impl CallPrompt {
    fn new(app: AppRef, prompt: Prompt, cx: &mut Context<Self>) -> Self {
        // The counters in the header run while the suggestion is shown.
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            app,
            prompt,
            since: Instant::now(),
            _tick: tick,
        }
    }

    fn dismiss(&self, window: &mut Window, cx: &mut App) {
        cx.global_mut::<CallPrompts>().windows.remove(&app_key(&self.app));
        window.remove_window();
    }
}

impl Render for CallPrompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let (fg, muted) = (theme.foreground, theme.muted_foreground);
        let state = AppState::global(cx).read(cx);
        let icon = state.app_icon(&self.app);
        let app = self.app.display_name.clone();
        let calling = matches!(self.prompt, Prompt::Start { .. });
        // Call time while it rings in, recorded length once it ended.
        let (corner, counter) = match &self.prompt {
            Prompt::Start { .. } => {
                let s = self.since.elapsed().as_secs();
                (app.to_uppercase(), format!("{:02}:{:02}", s / 60, s % 60))
            }
            Prompt::Stop { session, .. } => (
                "REC".to_string(),
                format_counter(state.runtimes.get(session).map_or(0.0, |r| r.seconds())),
            ),
        };
        let led = div().size(px(8.)).flex_none().rounded_full();
        let led = if calling {
            led.bg(c.record)
                .with_animation(
                    "call-led",
                    Animation::new(Duration::from_millis(1600)).repeat(),
                    |d, t| d.opacity(1.0 - 0.65 * motion::in_out(1.0 - (2.0 * t - 1.0).abs())),
                )
                .into_any_element()
        } else {
            led.bg(muted.opacity(0.6)).into_any_element()
        };
        let header = h_flex()
            .h(px(30.))
            .px(px(12.))
            .gap(px(8.))
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(c.module_line)
            .child(led)
            .child(
                div()
                    .font_family(theme::CONDENSED)
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(11.))
                    .text_color(muted)
                    .child(if calling { "CALL DETECTED" } else { "CALL ENDED" }),
            )
            .child(div().flex_1())
            .child(
                div()
                    .font_family(theme::CONDENSED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(11.))
                    .text_color(muted)
                    .max_w(px(120.))
                    .truncate()
                    .child(corner),
            )
            .child(
                div()
                    .px(px(6.))
                    .rounded(px(3.))
                    .bg(c.counter_bg)
                    .border_1()
                    .border_color(black())
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(c.counter_text)
                    .child(counter),
            );
        let line = |d: Div| d.text_size(px(13.5)).font_weight(FontWeight::MEDIUM);
        let mut text = v_flex().flex_1().min_w_0().gap(px(4.));
        match &self.prompt {
            Prompt::Start { sessions } => {
                text = text.child(line(div()).child(format!("{app} is using the microphone.")));
                if let [(id, name)] = sessions.as_slice() {
                    let (id, app) = (*id, self.app.clone());
                    text = text
                        .child(
                            line(h_flex().gap(px(6.)).text_color(muted))
                                .child("Record it with")
                                .child(theme::tape(name.clone(), false, &c)),
                        )
                        .child(
                            h_flex()
                                .pt(px(8.))
                                .gap(px(14.))
                                .child(
                                    transport_button("start", "Start recording", false, &c, fg).on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            AppState::global(cx).update(cx, |s, cx| s.start_session(id, cx));
                                            cx.global_mut::<CallPrompts>().started.insert(id, app.clone());
                                            this.dismiss(window, cx);
                                        },
                                    )),
                                )
                                .child(
                                    text_button("later", "Not now", muted, fg)
                                        .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                                ),
                        );
                } else {
                    text = text.child(line(div().text_color(muted)).child("Record it with one of your sessions:"));
                    for (i, (id, name)) in sessions.iter().enumerate() {
                        let (id, app) = (*id, self.app.clone());
                        text = text.child(
                            h_flex()
                                .h(px(SESSION_ROW - 4.))
                                .gap(px(8.))
                                .child(theme::tape(name.clone(), false, &c).max_w(px(180.)))
                                .child(div().flex_1())
                                .child(transport_button(("start", i), "Start", false, &c, fg).on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        AppState::global(cx).update(cx, |s, cx| s.start_session(id, cx));
                                        cx.global_mut::<CallPrompts>().started.insert(id, app.clone());
                                        this.dismiss(window, cx);
                                    },
                                ))),
                        );
                    }
                    text = text.child(
                        h_flex().pt(px(4.)).child(
                            text_button("later", "Not now", muted, fg)
                                .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                        ),
                    );
                }
            }
            Prompt::Stop { session, name } => {
                let id = *session;
                text = text
                    .child(line(div()).child(format!("The call in {app} ended.")))
                    .child(
                        line(h_flex().gap(px(6.)).text_color(muted))
                            .child("Stop recording")
                            .child(theme::tape(name.clone(), false, &c))
                            .child("?"),
                    )
                    .child(
                        h_flex()
                            .pt(px(8.))
                            .gap(px(14.))
                            .child(transport_button("stop", "Stop", true, &c, fg).on_click(cx.listener(
                                move |this, _, window, cx| {
                                    AppState::global(cx).update(cx, |s, cx| s.stop_session(id, cx));
                                    this.dismiss(window, cx);
                                },
                            )))
                            .child(
                                text_button("keep", "Keep recording", muted, fg)
                                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                            ),
                    );
            }
        }
        div()
            .size_full()
            .p(px(MARGIN))
            .font_family(theme.font_family.clone())
            .text_color(fg)
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(10.))
                    .overflow_hidden()
                    .bg(c.module)
                    .border_1()
                    .border_color(c.module_line)
                    .shadow(vec![BoxShadow {
                        color: black().opacity(0.22),
                        offset: point(px(0.), px(4.)),
                        blur_radius: px(10.),
                        spread_radius: px(-2.),
                        inset: false,
                    }])
                    .child(header)
                    .child(
                        h_flex()
                            .items_start()
                            .gap(px(12.))
                            .px(px(12.))
                            .pt(px(12.))
                            .pb(px(14.))
                            .child(
                                div()
                                    .size(px(34.))
                                    .flex_none()
                                    .rounded(px(7.))
                                    .bg(c.canvas)
                                    .border_1()
                                    .border_color(c.module_line)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .children(icon.map(|i| img(i).size(px(22.)))),
                            )
                            .child(text),
                    ),
            )
    }
}
