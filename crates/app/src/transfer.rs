//! Native file panels for sharing a single session without its takes.

use std::collections::BTreeSet;

use ar_graph::{BlockKind, Session, SessionId};
use gpui_kit::component::WindowExt;
use gpui_kit::component::notification::NotificationType;
use gpui_kit::*;

use crate::session_window::open_session_window;
use crate::state::AppState;

fn suggested_name(session: &Session) -> String {
    let name = ar_recorder::render_name("{session}", &session.name, session.created_at);
    let name = name.trim_start_matches('.');
    let stem = &name[..name.floor_char_boundary(200)];
    format!("{stem}.json")
}

pub fn export(id: SessionId, window: &mut Window, cx: &mut App) {
    let Some(session) = AppState::global(cx).read(cx).session(id).cloned() else { return };
    let directory = std::env::home_dir().unwrap_or_default();
    let picker = cx.prompt_for_new_path(&directory, Some(&suggested_name(&session)));
    window
        .spawn(cx, async move |cx| {
            let result: Result<Option<String>> = async {
                let Some(path) = picker.await?? else { return Ok(None) };
                let filename = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                cx.background_spawn(async move { ar_library::export_session(&session, &path) })
                    .await?;
                Ok(Some(filename))
            }
            .await;
            let note = match result {
                Ok(Some(name)) => (NotificationType::Success, format!("Session exported to {name}")),
                Ok(None) => return,
                Err(error) => (NotificationType::Error, format!("Could not export session: {error}")),
            };
            let _ = cx.update(|window, cx| window.push_notification(note, cx));
        })
        .detach();
}

/// A session from another Mac must not silently redirect new recordings.
async fn confirm_folders(session: &mut Session, cx: &mut AsyncWindowContext) -> Result<bool> {
    let folders: BTreeSet<_> = session
        .blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::Recorder(p) => p.folder.as_deref(),
            _ => None,
        })
        .collect();
    if folders.is_empty() {
        return Ok(true);
    }
    let paths = folders
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let choice = cx
        .update(|window, cx| {
            window.prompt(
                PromptLevel::Info,
                "Where should this session save new recordings?",
                Some(&format!("The session specifies these folders on the original Mac:\n{paths}")),
                &["Use Default Folder", "Keep Saved Folders", "Cancel"],
                cx,
            )
        })?
        .await?;
    if choice == 0 {
        for b in &mut session.blocks {
            if let BlockKind::Recorder(p) = &mut b.kind {
                p.folder = None;
            }
        }
    }
    Ok(matches!(choice, 0 | 1))
}

pub fn import(window: &mut Window, cx: &mut App) {
    let picker = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Import Session".into()),
    });
    window
        .spawn(cx, async move |cx| {
            let result: Result<()> = async {
                let Some(path) = picker.await??.and_then(|mut paths| paths.pop()) else { return Ok(()) };
                let mut session = cx
                    .background_spawn(async move { ar_library::import_session(&path) })
                    .await?;
                if !confirm_folders(&mut session, cx).await? {
                    return Ok(());
                }
                cx.update(|_, cx| {
                    let id = AppState::global(cx).update(cx, |s, cx| s.add_imported_session(session, cx))?;
                    open_session_window(id, cx);
                    Ok(())
                })?
            }
            .await;
            if let Err(error) = result {
                let _ = cx.update(|window, cx| {
                    window
                        .push_notification((NotificationType::Error, format!("Could not import session: {error}")), cx);
                });
            }
        })
        .detach();
}
