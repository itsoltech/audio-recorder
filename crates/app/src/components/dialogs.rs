//! Confirmation, rename and folder dialogs.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{WindowExt, h_flex};
use gpui_kit::*;

/// Cancel and the dialog's own action, aligned right.
fn footer(action: Button) -> impl IntoElement {
    h_flex().gap_2().justify_end().children([
        Button::new("cancel")
            .label("Cancel")
            .on_click(|_, window, cx| window.close_dialog(cx)),
        action,
    ])
}

/// Asks before an action that cannot be undone. The dialog closes before
/// `on_confirm` runs.
pub fn confirm(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    action: impl Into<SharedString>,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
) {
    let title = title.into();
    let message = message.into();
    let action = action.into();
    let on_confirm = Rc::new(on_confirm);
    window.open_dialog(cx, move |dialog, _, _| {
        let on_confirm = on_confirm.clone();
        dialog
            .title(title.clone())
            .child(message.clone())
            .footer(footer(
                Button::new("ok")
                    .danger()
                    .label(action.clone())
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        on_confirm(window, cx);
                    }),
            ))
    });
}

/// Asks for a new name, prefilled with `current`. The dialog closes before
/// `on_rename` runs.
pub fn rename(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    current: impl Into<SharedString>,
    on_rename: impl Fn(String, &mut Window, &mut App) + 'static,
) {
    prompt_text(window, cx, title, current, "Rename", on_rename);
}

pub fn prompt_text(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    current: impl Into<SharedString>,
    action: &'static str,
    on_rename: impl Fn(String, &mut Window, &mut App) + 'static,
) {
    let title = title.into();
    let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
    let focus_once = Cell::new(true);
    let on_rename = Rc::new(on_rename);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_once.replace(false) {
            input.focus_handle(cx).focus(window, cx);
        }
        let input_ok = input.clone();
        let on_rename = on_rename.clone();
        dialog
            .title(title.clone())
            .child(Input::new(&input))
            .footer(footer(
                Button::new("ok")
                    .primary()
                    .label(action)
                    .on_click(move |_, window, cx| {
                        let name = input_ok.read(cx).value().to_string();
                        window.close_dialog(cx);
                        on_rename(name, window, cx);
                    }),
            ))
    });
}

/// Shows the system folder picker; resolves to the chosen folder, or `None`
/// when cancelled.
pub fn pick_folder(cx: &mut App) -> impl Future<Output = Option<PathBuf>> + use<> {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Choose".into()),
    });
    async move { rx.await.ok()?.ok()??.into_iter().next() }
}
