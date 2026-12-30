#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app_picker;
mod assets;
mod audition;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod background;
mod call_prompt;
mod components;
mod edit_audio;
mod edit_waveform;
mod editor;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod editor_process;
mod effects;
mod graphs;
mod help;
mod inspector;
mod layout;
mod library_index;
mod library_player;
mod library_window;
mod live;
mod motion;
mod player;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod quick;
mod recordings;
mod runtime;
mod session_window;
mod sessions_window;
mod state;
#[cfg(target_os = "macos")]
mod status_menu;
mod take_editor;
mod theme;
mod transfer;
mod ui;
#[cfg(any(sparkle, target_os = "windows"))]
mod update_check;
#[cfg(sparkle)]
mod updates;
mod vst;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod vst_paths;
#[cfg(target_os = "windows")]
mod windows_update;
mod wires;

use std::process::ExitCode;

use std::sync::Mutex;

use ar_library::{APP_NAME, Paths, ThemePref};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

#[cfg(any(target_os = "macos", target_os = "windows"))]
use crate::editor_process::has_open_editor;
use crate::sessions_window::SessionsWindow;
use crate::state::{AppState, GlobalAppState};

actions!(audio_recorder, [Quit, NewSession, ShowSessions, ShowLibrary]);
#[cfg(target_os = "macos")]
actions!(audio_recorder, [About, QuickRecord]);

struct SessionsWindowHandle(Option<AnyWindowHandle>);

impl Global for SessionsWindowHandle {}

fn init_logging(paths: &Paths) {
    use file_rotate::compression::Compression;
    use file_rotate::suffix::AppendCount;
    use file_rotate::{ContentLimit, FileRotate};
    let file = FileRotate::new(
        paths.logs.join("audio-recorder.log"),
        AppendCount::new(5),
        ContentLimit::Bytes(10 * 1024 * 1024),
        Compression::None,
        None,
    );
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(Mutex::new(file))
        .try_init();
}

pub fn apply_theme(pref: ThemePref, cx: &mut App) {
    match pref {
        ThemePref::System => Theme::sync_system_appearance(None, cx),
        ThemePref::Light => Theme::change(ThemeMode::Light, None, cx),
        ThemePref::Dark => Theme::change(ThemeMode::Dark, None, cx),
    }
    cx.refresh_windows();
}

pub fn new_session(cx: &mut App) {
    let state = AppState::global(cx);
    let id = state.update(cx, AppState::create_session);
    session_window::open_session_window(id, cx);
}

fn open_sessions_window(cx: &mut App) {
    #[cfg(target_os = "macos")]
    background::foreground(cx);
    if let Some(Some(handle)) = cx.try_global::<SessionsWindowHandle>().map(|h| h.0)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let bar = sessions_window::BAR_H;
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(format!("{APP_NAME} — Sessions").into()),
            appears_transparent: true,
            // Centered in the title bar.
            traffic_light_position: Some(point(px(14.), px((bar - 14.) / 2.))),
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(700.), px(540.)), cx))),
        window_min_size: Some(size(px(560.), px(380.))),
        ..component::TitleBar::window_options()
    };
    let result = open_window(options, cx, |window, cx| {
        window.on_window_should_close(cx, |window, cx| {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if background::close_to_background(cx) {
                cx.set_global(SessionsWindowHandle(None));
                return true;
            }
            request_quit(window, cx);
            false
        });
        cx.new(|cx| SessionsWindow::new(window, cx))
    });
    match result {
        Ok((handle, _)) => cx.set_global(SessionsWindowHandle(Some(handle))),
        Err(e) => tracing::error!("opening sessions window: {e}"),
    }
}

fn quit_now(cx: &mut App) {
    AppState::global(cx).update(cx, |s, cx| {
        s.flush_saves(cx);
        s.player.stop();
        s.stop_all_blocking();
    });
    cx.quit();
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn has_open_editor(_: &App) -> bool {
    false
}

/// Quitting the recorder also ends every isolated recording editor.
fn request_quit(window: &mut Window, cx: &mut App) {
    let running = AppState::global(cx).read(cx).running_count();
    let editing = has_open_editor(cx);
    if running == 0 && !editing {
        quit_now(cx);
        return;
    }
    let mut message = match running {
        0 => String::new(),
        1 => "Quitting will stop the running session. ".into(),
        n => format!("Quitting will stop {n} running sessions. "),
    };
    if editing {
        message.push_str("Open recording editors will close. Unsaved effect settings will be lost.");
    }
    let label = if running == 0 { "Quit" } else { "Stop and Quit" };
    components::dialogs::confirm(window, cx, "Quit", message, label, |_, cx| quit_now(cx));
}

fn confirm_quit(cx: &mut App) {
    if AppState::global(cx).read(cx).running_count() == 0 && !has_open_editor(cx) {
        quit_now(cx);
        return;
    }
    // A transient call prompt has no dialog root. A tray quit must
    // restore a real window before asking to end a running recording.
    let active = cx
        .active_window()
        .filter(|w| w.downcast::<base::Root>().is_some());
    if active.is_none() {
        open_sessions_window(cx);
    }
    cx.activate(true);
    let handle = active.or_else(|| cx.try_global::<SessionsWindowHandle>().and_then(|h| h.0));
    if let Some(w) = handle {
        let _ = w.update(cx, |_, window, cx| request_quit(window, cx));
    }
}

fn main() -> ExitCode {
    #[cfg(target_os = "windows")]
    {
        if let Some(status) = windows_update::install::dispatch() {
            return status;
        }
        let mut args = std::env::args_os().skip(1);
        if args.next().is_some_and(|mode| mode == "--ar-vst-render") {
            let (Some(request), Some(response), None) = (args.next(), args.next(), args.next()) else {
                return ExitCode::FAILURE;
            };
            return vst::render_windows::run(request.as_ref(), response.as_ref());
        }
    }
    // The isolated editor must never start capture, recovery, an
    // updater or a second writer to the recording index.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if editor_process::is_editor() {
        editor_process::run();
        return ExitCode::SUCCESS;
    }
    // Read the local offset before any thread starts; `time` refuses later.
    let local_offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    let paths = Paths::detect();
    init_logging(&paths);
    tracing::info!("starting, data in {}", paths.data.display());

    let selftest_secs = std::env::var("AR_SELFTEST")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    let instance_lock = if selftest_secs.is_some() { None } else { ar_library::acquire_instance_lock(&paths) };
    let primary = instance_lock.is_some();
    #[cfg(target_os = "windows")]
    if !primary && selftest_secs.is_none() && background::forward_launch() {
        return ExitCode::SUCCESS;
    }
    let app = application().with_assets(assets::Assets);
    app.on_reopen(|cx| {
        // Absent in self-test mode.
        if cx.has_global::<GlobalAppState>() {
            open_sessions_window(cx);
        }
    });
    app.run(move |cx| {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let at_login = background::launched_at_login();
        init(cx);
        theme::install(cx);
        if let Some(secs) = selftest_secs {
            selftest(secs, cx);
            return;
        }
        editor::bind_keys(cx);
        let state = cx.new(|_| AppState::load(paths, local_offset, primary));
        cx.set_global(GlobalAppState(state.clone()));
        state.update(cx, |_, cx| AppState::start_catalog_refresh(cx));
        let theme = state.read(cx).settings.theme;
        apply_theme(theme, cx);
        #[cfg(any(sparkle, target_os = "windows"))]
        if primary {
            update_check::init(cx);
        }

        let modifier = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        cx.bind_keys([
            KeyBinding::new(&format!("{modifier}-q"), Quit, None),
            KeyBinding::new(&format!("{modifier}-n"), NewSession, None),
            KeyBinding::new(&format!("{modifier}-0"), ShowSessions, None),
            KeyBinding::new(&format!("{modifier}-l"), ShowLibrary, None),
        ]);
        // Global action handlers run while the window that dispatched the
        // action is being updated, so updating that window from here would
        // fail. Defer until the dispatch is over.
        cx.on_action(|_: &Quit, cx| cx.defer(confirm_quit));
        #[cfg(target_os = "macos")]
        {
            status_menu::install(cx);
            cx.on_action(|_: &QuickRecord, cx| cx.defer(status_menu::show));
        }
        cx.on_action(|_: &NewSession, cx| cx.defer(new_session));
        cx.on_action(|_: &ShowSessions, cx| cx.defer(open_sessions_window));
        cx.on_action(|_: &ShowLibrary, cx| cx.defer(library_window::open));
        #[cfg(sparkle)]
        cx.on_action(updates::check);
        #[cfg(target_os = "macos")]
        cx.on_action(|_: &About, _| {
            if let Some(main) = objc2::MainThreadMarker::new() {
                objc2_app_kit::NSApplication::sharedApplication(main).orderFrontStandardAboutPanel(None);
            }
        });
        cx.set_menus(vec![Menu {
            name: APP_NAME.into(),
            items: vec![
                #[cfg(target_os = "macos")]
                MenuItem::action(format!("About {APP_NAME}"), About),
                #[cfg(target_os = "macos")]
                MenuItem::separator(),
                #[cfg(sparkle)]
                MenuItem::action("Check for Updates…", updates::CheckForUpdates),
                #[cfg(sparkle)]
                MenuItem::separator(),
                #[cfg(target_os = "macos")]
                MenuItem::action("Quick Record…", QuickRecord),
                MenuItem::action("New Session", NewSession),
                MenuItem::action("Sessions", ShowSessions),
                MenuItem::action("Recordings", ShowLibrary),
                MenuItem::separator(),
                MenuItem::action(format!("Quit {APP_NAME}"), Quit),
            ],
            disabled: false,
        }]);
        cx.on_app_quit(|cx| {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            background::shutdown(cx);
            #[cfg(target_os = "macos")]
            status_menu::remove(cx);
            AppState::global(cx).update(cx, |s, cx| {
                s.flush_saves(cx);
                s.stop_all_blocking();
            });
            async {}
        })
        .detach();
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if background::install(primary, at_login, cx) {
            return;
        }
        open_sessions_window(cx);
        #[cfg(target_os = "windows")]
        if primary
            && cx
                .try_global::<SessionsWindowHandle>()
                .is_some_and(|h| h.0.is_some())
        {
            windows_update::install::ready();
        }
        cx.activate(true);
    });
    // The startup callback returns before the event loop finishes.
    drop(instance_lock);
    ExitCode::SUCCESS
}

/// Development aid: records system audio for `secs` seconds, logs the result
/// and quits. Run with `open -n --env AR_SELFTEST=5 "target/debug/Audio Recorder.app"`.
/// `AR_SELFTEST_APP` records one application instead (a bundle id, or an
/// executable name when it has no dot).
fn selftest(secs: u64, cx: &mut App) {
    use ar_graph::{AppRef, ApplicationParams, BlockKind, RecordFormat, RecorderParams, Session};
    tracing::info!(
        "selftest: audio capture permission {:?}, microphone {:?}",
        ar_capture::audio_capture_permission(),
        ar_capture::microphone_permission()
    );
    for a in ar_capture::list_apps() {
        if a.playing {
            tracing::info!("selftest: playing now: {}", a.app.display_name);
        }
        if a.using_mic {
            tracing::info!("selftest: using the microphone now: {}", a.app.display_name);
        }
    }
    let mut session = Session::new("selftest");
    let source = match std::env::var("AR_SELFTEST_APP") {
        Ok(target) => BlockKind::Application(ApplicationParams {
            app: Some(AppRef {
                display_name: target.clone(),
                bundle_id: (cfg!(target_os = "macos") && target.contains('.')).then(|| target.clone()),
                executable: (!cfg!(target_os = "macos") || !target.contains('.')).then_some(target),
            }),
        }),
        Err(_) => BlockKind::SystemAudio,
    };
    let src = session.add_block(source, [0.0, 0.0]);
    let rec = session.add_block(
        BlockKind::Recorder(RecorderParams {
            format: RecordFormat::Wav { bits: 16 },
            ..Default::default()
        }),
        [0.0, 0.0],
    );
    session.connect(src, rec).expect("valid graph");
    let opts = runtime::StartOptions {
        default_folder: std::env::temp_dir().join("ar-selftest"),
        local_offset: time::UtcOffset::UTC,
    };
    let rt = runtime::SessionRuntime::start(&session, &opts);
    cx.spawn(async move |cx| {
        let mut peak = 0.0f32;
        for i in 0..(secs * 10) {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            if let Some(b) = rt.blocks.get(&src) {
                let l = b.telemetry.take_levels();
                peak = peak.max(l.peak[0]).max(l.peak[1]);
                if i % 10 == 0 {
                    tracing::info!(
                        "selftest tick {}s: source {:?} {:?}",
                        i / 10,
                        b.telemetry.state(),
                        b.telemetry.message()
                    );
                }
            }
        }
        let state = rt
            .blocks
            .get(&src)
            .map(|b| (b.telemetry.state(), b.telemetry.message()));
        let finished = rt.stop();
        for f in &finished {
            tracing::info!(
                "selftest: file {} duration {} ms, source state {:?}, peak {:.4}",
                f.path.display(),
                f.duration_ms,
                state,
                peak
            );
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}
