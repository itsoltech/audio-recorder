use ar_library::UpdateInterval;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::form::Field;
use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::components::{ChoiceButtons, Hint};

fn select(interval: UpdateInterval, window: &mut Window, cx: &mut App) {
    if let Err(message) = super::set_interval(interval, cx) {
        window.push_notification((NotificationType::Warning, message), cx);
    }
    window.refresh();
}

pub fn settings(interval: UpdateInterval, cx: &App) -> Field {
    use UpdateInterval::{Daily, Hours, Monthly, Never, Weekly};
    let hours = if let Hours(h) = interval { h } else { 6 };
    let options = [Never, Hours(hours), Daily, Weekly, Monthly];
    let secondary = !cx.has_global::<super::Schedule>();
    let choices = ChoiceButtons::new("update-interval")
        .option("Never", interval == Never)
        .option("Hours", interval == Hours(hours))
        .option("Daily", interval == Daily)
        .option("Weekly", interval == Weekly)
        .option("Monthly", interval == Monthly)
        .disabled(secondary)
        .on_select(move |i, window, cx| select(options[*i], window, cx));
    let controls = h_flex()
        .gap_1()
        .child(choices)
        .when(matches!(interval, Hours(_)), |row| {
            row.child(div().flex_1())
                .child(
                    Button::new("fewer-hours")
                        .small()
                        .label("−")
                        .tooltip("One hour less")
                        .disabled(secondary || hours <= 1)
                        .on_click(move |_, window, cx| select(Hours(hours.saturating_sub(1).max(1)), window, cx)),
                )
                .child(
                    div()
                        .w(px(39.))
                        .text_center()
                        .text_sm()
                        .child(format!("{hours} h")),
                )
                .child(
                    Button::new("more-hours")
                        .small()
                        .label("+")
                        .tooltip("One hour more")
                        .disabled(secondary || hours >= 23)
                        .on_click(move |_, window, cx| select(Hours((hours + 1).min(23)), window, cx)),
                )
        });
    let label = if super::available(cx).is_some() { "Update…" } else { "Check for Updates…" };
    let status = h_flex()
        .gap_2()
        .justify_between()
        .child(Hint::new(super::status(cx)).min_w_0().truncate())
        .child(
            Button::new("check-updates")
                .small()
                .label(label)
                .disabled(secondary)
                .on_click(|_, window, cx| {
                    window.close_dialog(cx);
                    window.defer(cx, super::check);
                }),
        );
    Field::new()
        .label("Automatically check for updates")
        .child(v_flex().gap_2().child(controls).child(status))
}

pub fn notice(cx: &App) -> Option<impl IntoElement + use<>> {
    let version = super::banner(cx)?;
    let theme = cx.theme();
    Some(
        h_flex()
            .flex_none()
            .px(px(14.))
            .py_2()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .child(format!("Audio Recorder {version} is available")),
            )
            .child(
                Button::new("update-later")
                    .small()
                    .ghost()
                    .label("Later")
                    .on_click(|_, _, cx| super::dismiss(cx)),
            )
            .child(
                Button::new("update-now")
                    .small()
                    .primary()
                    .label("Update…")
                    .on_click(|_, window, cx| window.defer(cx, super::check)),
            ),
    )
}
