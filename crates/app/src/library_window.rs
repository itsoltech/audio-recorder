//! One window for all indexed takes. The player has its own refresh cycle,
//! so playhead movement never rebuilds the search results.
use ar_library::{RecordingEntry, RecordingStatus};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, TitleBar, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::rc::Rc;
use time::macros::format_description;
use uuid::Uuid;

use crate::components::buttons::{icon_key, key_button};
use crate::components::menu::{self, ConsoleMenu};
use crate::components::{ChoiceButtons, Hint, SectionTitle, Title, dialogs};
use crate::library_index::{FileSizes, Filter, Group, Query, Row, Sort, session_name};
use crate::library_player::LibraryPlayer;
use crate::state::AppState;
use crate::{live::format_clock, theme, ui};

const BAR: f32 = 46.;
const ROW: f32 = 52.;
struct Handle(AnyWindowHandle, WeakEntity<LibraryWindow>);
impl Global for Handle {}

pub fn open(cx: &mut App) {
    show(None, cx);
}

pub fn show(take: Option<Uuid>, cx: &mut App) {
    #[cfg(target_os = "macos")]
    crate::background::foreground(cx);
    cx.activate(true);
    if let Some((handle, view)) = cx.try_global::<Handle>().map(|h| (h.0, h.1.clone()))
        && handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                if let Some(id) = take {
                    let _ = view.update(cx, |this, cx| this.reveal(id, window, cx));
                }
            })
            .is_ok()
    {
        return;
    }
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Audio Recorder — Recordings".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.), px((BAR - 14.) / 2.))),
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1120.), px(760.)), cx))),
        window_min_size: Some(size(px(940.), px(600.))),
        ..TitleBar::window_options()
    };
    match open_window(options, cx, |window, cx| cx.new(|cx| LibraryWindow::new(take, window, cx))) {
        Ok((handle, view)) => cx.set_global(Handle(handle, view.downgrade())),
        Err(e) => tracing::error!("opening library: {e}"),
    }
}

struct LibraryWindow {
    focus: FocusHandle,
    search: Entity<InputState>,
    query: Query,
    player: Entity<LibraryPlayer>,
    selected: Option<Uuid>,
    scroll: UniformListScrollHandle,
    sizes: Rc<FileSizes>,
    paths: Vec<(Uuid, PathBuf)>,
    scan: Option<Task<()>>,
    menu: Option<(Entity<ConsoleMenu>, Point<Pixels>, Subscription)>,
    _subs: Vec<Subscription>,
}

fn size_label(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1000..=999_999 => format!("{:.0} KB", bytes as f64 / 1000.),
        1_000_000..=999_999_999 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

fn metadata(id: Uuid, window: &mut Window, cx: &mut App, f: impl FnOnce(&mut ar_library::RecordingMetadata)) {
    let result = AppState::global(cx).update(cx, |s, cx| {
        let result = s.library.update_metadata(id, f);
        cx.notify();
        result
    });
    if let Err(e) = result {
        window.push_notification((NotificationType::Error, format!("Could not save changes: {e}")), cx);
    }
}

pub fn edit_tags(id: Uuid, window: &mut Window, cx: &mut App) {
    let state = AppState::global(cx);
    let Some(entry) = state.read(cx).library.get(id) else { return };
    dialogs::prompt_text(
        window,
        cx,
        "Tags (separate with commas)",
        entry.metadata.tags.join(", "),
        "Save",
        move |tags, window, cx| {
            metadata(id, window, cx, |m| m.tags = tags.split(',').map(str::to_owned).collect());
        },
    );
}

impl LibraryWindow {
    fn new(take: Option<Uuid>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search takes, sessions, apps, tags or notes"));
        let state = AppState::global(cx);
        let subs = vec![
            cx.subscribe(&search, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.reset_scroll(cx);
                }
            }),
            cx.observe(&state, |this, _, cx| {
                this.refresh_files(false, cx);
                this.sync_selection(cx);
                cx.notify();
            }),
            cx.observe_window_activation(window, |this, w, cx| {
                if w.is_window_active() {
                    this.refresh_files(true, cx);
                }
            }),
        ];
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Self {
            focus,
            search,
            query: Query::default(),
            player: cx.new(LibraryPlayer::new),
            selected: None,
            scroll: UniformListScrollHandle::new(),
            sizes: Rc::default(),
            paths: Vec::new(),
            scan: None,
            menu: None,
            _subs: subs,
        };
        this.refresh_files(true, cx);
        if let Some(id) = take {
            this.reveal(id, window, cx);
        } else {
            this.sync_selection(cx);
        }
        this
    }

    fn toggle(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        let s = AppState::global(cx).read(cx);
        if self.sizes.get(&id) == Some(&None) && !s.player.is_active(id) {
            return;
        }
        let Some(entry) = s.library.get(id) else { return };
        let path = entry.path.clone();
        crate::recordings::toggle_play(id, &path, window, cx);
    }

    fn key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || ev.keystroke.modifiers.modified() {
            return;
        }
        match ev.keystroke.key.as_str() {
            "space" if !ev.is_held => self.toggle(window, cx),
            "e" if !ev.is_held => {
                if let Some(id) = self.selected {
                    cx.defer(move |cx| crate::take_editor::open(id, cx));
                }
            }
            "up" | "down" => {
                let s = AppState::global(cx).read(cx);
                let items = &s.library.items;
                let rows =
                    self.query
                        .rows(items, &s.sessions, &self.sizes, s.local_offset, &self.search.read(cx).value());
                let takes = rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| match row {
                        Row::Take(index) => Some((i, items[*index].id)),
                        Row::Heading(..) => None,
                    })
                    .collect::<Vec<_>>();
                let current = takes.iter().position(|(_, id)| Some(*id) == self.selected);
                let next = if ev.keystroke.key == "up" {
                    current.unwrap_or(takes.len()).saturating_sub(1)
                } else {
                    current.map_or(0, |i| i + 1)
                };
                if let Some(&(i, id)) = takes.get(next) {
                    self.select(Some(id), cx);
                    self.scroll.scroll_to_item(i, ScrollStrategy::Center);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn reset_scroll(&self, cx: &mut Context<Self>) {
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let s = AppState::global(cx).read(cx);
        let items = &s.library.items;
        let active = items.iter().find(|r| s.player.is_active(r.id));
        let next = active
            .or_else(|| self.selected.and_then(|id| s.library.get(id)))
            .or_else(|| items.iter().max_by_key(|r| r.started_at))
            .map(|r| r.id);
        self.select(next, cx);
    }

    fn select(&mut self, id: Option<Uuid>, cx: &mut Context<Self>) {
        if self.selected != id {
            self.selected = id;
            self.player.update(cx, |player, cx| player.select(id, cx));
            cx.notify();
        }
    }

    fn reveal(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.query = Query::default();
        self.select(Some(id), cx);
        let items = &AppState::global(cx).read(cx).library.items;
        if let Some(entry) = items.iter().find(|e| e.id == id) {
            let index = items.iter().filter(|e| e.started_at > entry.started_at).count();
            self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        }
        cx.notify();
    }

    // Stat files off the UI thread, including takes on external volumes.
    // Replacing the task cancels a stale scan after a rename or removal.
    fn refresh_files(&mut self, force: bool, cx: &mut Context<Self>) {
        let items = &AppState::global(cx).read(cx).library.items;
        if !force
            && self
                .paths
                .iter()
                .map(|(id, p)| (*id, p))
                .eq(items.iter().map(|e| (e.id, &e.path)))
        {
            return;
        }
        self.paths = items.iter().map(|r| (r.id, r.path.clone())).collect();
        let paths = self.paths.clone();
        let scan = cx.background_spawn(async move {
            paths
                .into_iter()
                .map(|(id, p)| {
                    (
                        id,
                        p.metadata()
                            .ok()
                            .filter(std::fs::Metadata::is_file)
                            .map(|m| m.len()),
                    )
                })
                .collect::<FileSizes>()
        });
        self.scan = Some(cx.spawn(async move |this, cx| {
            let sizes = scan.await;
            let _ = this.update(cx, |this, cx| {
                this.sizes = Rc::new(sizes);
                this.scan = None;
                cx.notify();
            });
        }));
    }

    fn open_menu(&mut self, id: Uuid, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = AppState::global(cx).read(cx).library.get(id).cloned() else { return };
        self.select(Some(id), cx);
        let (m, sub) =
            menu::open(|cx| crate::recordings::library_menu(&entry, cx), window, cx, |this, _| this.menu = None);
        self.menu = Some((m, at, sub));
        cx.notify();
    }

    fn toolbar(&self, cx: &Context<Self>) -> Div {
        let filters = [
            (Filter::All, "All"),
            (Filter::Favorites, "Favorites"),
            (Filter::Markers, "With markers"),
            (Filter::Missing, "Missing"),
        ];
        let filter = filters
            .iter()
            .fold(ChoiceButtons::new("filter"), |b, (v, label)| b.option(*label, *v == self.query.filter))
            .on_select(cx.listener(move |this, i: &usize, _, cx| {
                this.query.filter = filters[*i].0;
                this.reset_scroll(cx);
            }));
        let group = dropdown(
            "group",
            "Group",
            self.query.group,
            [
                (Group::None, "None"),
                (Group::Date, "Date"),
                (Group::Session, "Session"),
                (Group::App, "Application"),
            ],
            |q, v| q.group = v,
            cx,
        );
        let sort = dropdown(
            "sort",
            "Sort",
            self.query.sort,
            [
                (Sort::Newest, "Newest first"),
                (Sort::Oldest, "Oldest first"),
                (Sort::Title, "Title"),
                (Sort::Duration, "Longest first"),
                (Sort::Size, "Largest first"),
            ],
            |q, v| q.sort = v,
            cx,
        );
        h_flex()
            .flex_none()
            .h(px(48.))
            .px(px(15.))
            .gap_2()
            .child(filter)
            .child(div().flex_1())
            .child(group)
            .child(sort)
    }
    fn row(
        entry: &RecordingEntry,
        selected: bool,
        bytes: Option<&Option<u64>>,
        this: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let id = entry.id;
        let key = id.as_u128() as u64;
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let s = AppState::global(cx).read(cx);
        let hover = theme.accent;
        let picked = theme::mix(theme.background, theme.primary, 0.12);
        let favorite = entry.metadata.favorite;
        let title = entry.title();
        let mut detail = entry
            .metadata
            .tags
            .iter()
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>();
        if !entry.metadata.markers.is_empty() {
            detail.insert(0, ui::plural(entry.metadata.markers.len(), "marker"));
        }
        if entry.metadata.edits.is_some() {
            detail.insert(0, "Edited".into());
        }
        let status = if matches!(bytes, Some(None)) {
            Some(("Missing", ui::error_color()))
        } else if entry.error.is_some() {
            Some(("Error", ui::error_color()))
        } else if entry.status == RecordingStatus::Recovered {
            Some(("Recovered", ui::warn_color()))
        } else {
            None
        };
        let when = entry
            .started_at
            .to_offset(s.local_offset)
            .format(format_description!("[year]-[month]-[day]  [hour]:[minute]"))
            .unwrap_or_default();
        let choose = this.clone();
        let menu = this.clone();
        let more = this.clone();
        let path = entry.path.clone();
        let name = session_name(entry, &s.sessions).to_owned();
        h_flex()
            .id(("take", key))
            .role(Role::ListItem)
            .aria_label(title.clone())
            .h(px(ROW))
            .w_full()
            .px(px(12.))
            .gap(px(8.))
            .border_l_2()
            .border_color(if selected { theme.primary } else { transparent_black() })
            .cursor_pointer()
            .when_else(selected, |d| d.bg(picked), |d| d.hover(move |d| d.bg(hover)))
            .on_click(move |ev, w, cx| {
                choose.update(cx, |this, cx| {
                    this.focus.focus(w, cx);
                    this.select(Some(id), cx);
                    if ev.click_count() == 2 {
                        this.toggle(w, cx);
                    }
                });
            })
            .on_mouse_down(MouseButton::Right, move |ev, w, cx| {
                menu.update(cx, |this, cx| this.open_menu(id, ev.position, w, cx));
            })
            .child(
                icon_key(("favorite", key), if favorite { IconName::StarFill } else { IconName::Star }, cx)
                    .when(favorite, |d| d.text_color(c.value))
                    .tooltip(move |w, cx| {
                        Tooltip::new(if favorite { "Remove from Favorites" } else { "Add to Favorites" }).build(w, cx)
                    })
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        metadata(id, w, cx, |m| m.favorite = !m.favorite);
                    }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .when_some(status, |d, (label, color)| d.child(Hint::new(label).text_color(color))),
                    )
                    .when(!detail.is_empty(), |d| d.child(Hint::new(detail.join("  ")).truncate())),
            )
            .child(
                v_flex()
                    .w(px(166.))
                    .flex_none()
                    .child(div().truncate().child(name))
                    .when(!entry.metadata.applications.is_empty(), |d| {
                        d.child(Hint::new(entry.metadata.applications.join(" + ")).truncate())
                    }),
            )
            .child(div().w(px(144.)).text_color(theme.muted_foreground).child(when))
            .child(
                v_flex()
                    .w(px(105.))
                    .child(div().child(entry.format.label()))
                    .child(Hint::new(if entry.channels.count() == 1 { "Mono" } else { "Stereo" })),
            )
            .child(
                div()
                    .w(px(72.))
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(11.))
                    .child(
                        entry
                            .duration_ms
                            .map_or_else(|| "—".into(), |d| format_clock(d as f64 / 1000.)),
                    ),
            )
            .child(
                div()
                    .w(px(66.))
                    .text_color(theme.muted_foreground)
                    .child(bytes.copied().flatten().map_or_else(|| "—".into(), size_label)),
            )
            .child(
                icon_key(("more", key), Lucide::Ellipsis, cx)
                    .tooltip(|w, cx| Tooltip::new("Take actions").build(w, cx))
                    .on_click(move |ev, w, cx| {
                        cx.stop_propagation();
                        more.update(cx, |this, cx| this.open_menu(id, ev.position(), w, cx));
                    }),
            )
            .tooltip(move |w, cx| Tooltip::new(path.display().to_string()).build(w, cx))
            .into_any_element()
    }

    fn list(&self, rows: Vec<Row>, cx: &Context<Self>) -> AnyElement {
        let view = cx.entity();
        let selected = self.selected;
        let sizes = self.sizes.clone();
        uniform_list("library", rows.len(), move |range, _, cx| {
            let state = AppState::global(cx);
            let s = state.read(cx);
            range
                .map(|i| match &rows[i] {
                    Row::Heading(label, count) => h_flex()
                        .h(px(ROW))
                        .pl(px(20.))
                        .gap_2()
                        .child(Title::new(label.clone()).truncate())
                        .child(Hint::new(ui::plural(*count, "take")))
                        .into_any_element(),
                    Row::Take(index) => s.library.items.get(*index).map_or_else(
                        || div().h(px(ROW)).into_any_element(),
                        |entry| Self::row(entry, selected == Some(entry.id), sizes.get(&entry.id), &view, cx),
                    ),
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .w_full()
        .into_any_element()
    }
}

fn dropdown<T: Copy + Eq + 'static, const N: usize>(
    id: &'static str,
    name: &'static str,
    current: T,
    values: [(T, &'static str); N],
    set: fn(&mut Query, T),
    cx: &Context<LibraryWindow>,
) -> impl IntoElement + use<T, N> {
    let label = values
        .iter()
        .find(|(v, _)| *v == current)
        .map_or("", |(_, label)| *label);
    let this = cx.weak_entity();
    Button::new(id)
        .label(format!("{name} · {label}"))
        .icon(IconName::ChevronDown)
        .small()
        .ghost()
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
            values.into_iter().fold(menu, |menu, (v, title)| {
                let this = this.clone();
                menu.item(
                    PopupMenuItem::new(title)
                        .checked(current == v)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| {
                                set(&mut this.query, v);
                                this.reset_scroll(cx);
                            });
                        }),
                )
            })
        })
}

impl Render for LibraryWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let s = AppState::global(cx).read(cx);
        let items = &s.library.items;
        let rows = self
            .query
            .rows(items, &s.sessions, &self.sizes, s.local_offset, &self.search.read(cx).value());
        let count = rows.iter().filter(|r| matches!(r, Row::Take(_))).count();
        let title = TitleBar::new()
            .h(px(BAR))
            .pr(px(12.))
            .bg(theme.title_bar)
            .child(
                h_flex()
                    .flex_1()
                    .gap(px(10.))
                    .child(Title::new("Recordings"))
                    .child(Hint::new(ui::plural(count, "take")).text_sm())
                    .child(div().flex_1())
                    .child(
                        div().w(px(330.)).child(
                            Input::new(&self.search)
                                .small()
                                .prefix(Icon::new(IconName::Search).small())
                                .cleanable(true),
                        ),
                    )
                    .child(
                        key_button("sessions", "Sessions", Lucide::Workflow, false, cx)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, _, cx| cx.defer(crate::open_sessions_window)),
                    ),
            );
        let body = if items.is_empty() {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    Icon::new(Lucide::CassetteTape)
                        .size(px(42.))
                        .text_color(theme.muted_foreground),
                )
                .child(Title::new("No recordings yet").text_size(px(19.)))
                .child(Hint::new("Record a session to see your takes here.").text_sm())
                .child(
                    key_button("start", "Open sessions", IconName::Plus, true, cx)
                        .on_click(|_, _, cx| cx.defer(crate::open_sessions_window)),
                )
                .into_any_element()
        } else {
            let headings = h_flex()
                .h(px(30.))
                .flex_none()
                .bg(theme.title_bar)
                .pl(px(50.))
                .pr(px(48.))
                .gap(px(8.))
                .child(SectionTitle::new("Recording").flex_1())
                .children(
                    [
                        ("Session", 166.),
                        ("Recorded", 144.),
                        ("Format", 105.),
                        ("Length", 72.),
                        ("Size", 66.),
                    ]
                    .map(|(name, width)| SectionTitle::new(name).w(px(width))),
                );
            let list = if rows.is_empty() {
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(Title::new(if self.scan.is_some() && self.query.filter == Filter::Missing {
                        "Checking files…"
                    } else {
                        "No matching recordings"
                    }))
                    .child(
                        Button::new("reset")
                            .label("Clear filters")
                            .small()
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.search.update(cx, |s, cx| s.set_value("", w, cx));
                                this.query.filter = Filter::All;
                                this.reset_scroll(cx);
                            })),
                    )
                    .into_any_element()
            } else {
                self.list(rows, cx)
            };
            v_flex()
                .flex_1()
                .min_h_0()
                .child(self.toolbar(cx))
                .child(headings)
                .child(list)
                .child(
                    if let Some(entry) = self.selected.and_then(|id| s.library.get(id))
                        && self.sizes.get(&entry.id) == Some(&None)
                        && !s.player.is_active(entry.id)
                    {
                        v_flex()
                            .flex_none()
                            .w_full()
                            .h(px(280.))
                            .p_4()
                            .gap_2()
                            .items_center()
                            .justify_center()
                            .bg(theme::console(cx).module)
                            .child(Title::new("Recording unavailable"))
                            .child(
                                Hint::new("Reconnect the drive or restore this file, then return to the library.")
                                    .text_sm(),
                            )
                            .child(
                                div()
                                    .max_w_full()
                                    .text_sm()
                                    .truncate()
                                    .child(entry.path.display().to_string()),
                            )
                            .into_any_element()
                    } else {
                        self.player.clone().into_any_element()
                    },
                )
                .into_any_element()
        };
        v_flex()
            .size_full()
            .id("recordings-window")
            .role(Role::Group)
            .aria_label("Recordings library")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .bg(theme.background)
            .text_sm()
            .text_color(theme.foreground)
            .child(title)
            .child(body)
            .children(self.menu.as_ref().map(|(m, at, _)| menu::overlay(m, *at)))
    }
}
