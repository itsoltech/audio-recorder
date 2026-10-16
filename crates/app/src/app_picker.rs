//! Choosing the application of an Application block, running or not.

use std::rc::Rc;

use ar_graph::{AppRef, ApplicationParams, BlockId, BlockKind, SessionId};
use gpui_kit::component::{ActiveTheme, StyledExt, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::components::{Hint, OptionRow, SectionTitle};
use crate::state::AppState;
use crate::ui;

/// Height of one row of the picker, and how many rows it shows before
/// scrolling.
const ROW: f32 = 30.0;
const MAX_ROWS: usize = 12;

/// The chosen application and whether it runs now.
#[derive(IntoElement)]
pub struct SelectedApp {
    app: Option<AppRef>,
    style: StyleRefinement,
}

impl SelectedApp {
    pub fn new(app: Option<AppRef>) -> Self {
        Self {
            app,
            style: StyleRefinement::default(),
        }
    }
}

impl Styled for SelectedApp {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for SelectedApp {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(app) = self.app else {
            return Hint::new("No application chosen")
                .text_sm()
                .refine_style(&self.style)
                .into_any_element();
        };
        let theme = cx.theme();
        let state = AppState::global(cx).read(cx);
        let key = ui::app_key(&app);
        let status = match state.apps.iter().find(|a| ui::app_key(&a.app) == key) {
            Some(a) if a.playing => "Playing",
            Some(_) => "Running",
            None => "Not running",
        };
        h_flex()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme.secondary)
            .refine_style(&self.style)
            .when_some(state.app_icon(&app), |d, i| d.child(img(i).size(px(22.))))
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(app.display_name),
            )
            .child(Hint::new(status))
            .into_any_element()
    }
}

enum Item {
    Header(&'static str),
    App(ar_capture::AppInfo),
}

/// Running applications, then installed ones that are not running, both
/// filtered by `query`. Only visible rows are built. Clicking one makes it
/// the application of `block`.
#[derive(IntoElement)]
pub struct AppPicker {
    session: SessionId,
    block: BlockId,
    current: Option<AppRef>,
    query: String,
    style: StyleRefinement,
}

impl AppPicker {
    pub fn new(session: SessionId, block: BlockId, current: Option<AppRef>) -> Self {
        Self {
            session,
            block,
            current,
            query: String::new(),
            style: StyleRefinement::default(),
        }
    }

    /// Search text; matches part of the application name, any case.
    pub fn query(mut self, query: &str) -> Self {
        self.query = query.trim().to_lowercase();
        self
    }

    fn items(&self, state: &AppState) -> Vec<Item> {
        let matches = |a: &ar_capture::AppInfo| {
            self.query.is_empty() || a.app.display_name.to_lowercase().contains(&self.query)
        };
        let running: Vec<_> = state.apps.iter().filter(|a| matches(a)).cloned().collect();
        let installed: Vec<_> = state
            .installed
            .iter()
            .filter(|a| {
                matches(a)
                    && !state
                        .apps
                        .iter()
                        .any(|r| ui::app_key(&r.app) == ui::app_key(&a.app))
            })
            .cloned()
            .collect();
        let mut items = Vec::new();
        if !running.is_empty() {
            items.push(Item::Header("Running"));
            items.extend(running.into_iter().map(Item::App));
        }
        if !installed.is_empty() {
            items.push(Item::Header("Not running"));
            items.extend(installed.into_iter().map(Item::App));
        }
        items
    }
}

impl Styled for AppPicker {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for AppPicker {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let items = self.items(AppState::global(cx).read(cx));
        if items.is_empty() {
            return Hint::new(if self.query.is_empty() {
                "No applications found"
            } else {
                "No applications match"
            })
            .text_sm()
            .refine_style(&self.style)
            .into_any_element();
        }
        let height = px(ROW * items.len().min(MAX_ROWS) as f32);
        let count = items.len();
        let items = Rc::new(items);
        let current = self.current.as_ref().map(ui::app_key);
        let (session, block) = (self.session, self.block);
        uniform_list("app-picker", count, move |range, _, cx| {
            range
                .map(|i| match &items[i] {
                    Item::Header(title) => div()
                        .h(px(ROW))
                        .px_2()
                        .pb_1()
                        .flex()
                        .items_end()
                        .child(SectionTitle::new(*title))
                        .into_any_element(),
                    Item::App(a) => {
                        let state = AppState::global(cx);
                        let app = a.app.clone();
                        OptionRow::new(("app", i), a.app.display_name.clone())
                            .detail(a.playing.then_some("playing"))
                            .selected(current.as_deref() == Some(ui::app_key(&a.app).as_str()))
                            .icon(state.read(cx).app_icon(&a.app))
                            .on_click(move |_, cx| {
                                let app = app.clone();
                                state.update(cx, |s, cx| {
                                    s.set_block_kind(
                                        session,
                                        block,
                                        BlockKind::Application(ApplicationParams {
                                            app: Some(app),
                                        }),
                                        cx,
                                    );
                                });
                            })
                            .h(px(ROW))
                            .into_any_element()
                    }
                })
                .collect::<Vec<_>>()
        })
        .w_full()
        .h(height)
        .refine_style(&self.style)
        .into_any_element()
    }
}
