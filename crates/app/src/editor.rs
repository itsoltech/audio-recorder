//! Block graph editor: blocks positioned on a pannable canvas, connected by
//! Bézier wires drawn with GPUI paths.

use ar_engine::BlockState;
use ar_graph::{Block, BlockId, BlockKind, BlockRole, Session, SessionId};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;

use gpui_kit::component::empty::{Empty, EmptyDescription};

use crate::components::{LevelBar, StatusDot};
use crate::live::{SessionLive, meter_pos};
use crate::state::AppState;
use crate::ui;

pub const BLOCK_W: f32 = 132.0;
pub const BLOCK_H: f32 = 108.0;
const PORT: f32 = 12.0;

actions!(graph_editor, [DeleteSelection, ClearSelection]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", DeleteSelection, Some("GraphEditor")),
        KeyBinding::new("delete", DeleteSelection, Some("GraphEditor")),
        KeyBinding::new("escape", ClearSelection, Some("GraphEditor")),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Selection {
    None,
    Block(BlockId),
    Wire(BlockId, BlockId),
}

enum Drag {
    None,
    Move {
        block: BlockId,
        grab: Point<Pixels>,
    },
    Connect {
        from: BlockId,
        cursor: Point<Pixels>,
    },
    Pan {
        start: Point<Pixels>,
        pan: Point<Pixels>,
    },
}

/// Dragged from the block library onto the canvas.
#[derive(Clone)]
pub struct LibraryDrag(pub BlockKind);

pub struct DragPreview(pub SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(ui::block_color(true))
            .text_color(gpui_kit::white())
            .text_sm()
            .opacity(0.9)
            .shadow_lg()
            .child(self.0.clone())
            .text_color(cx.theme().primary_foreground)
    }
}

pub enum EditorEvent {
    SelectionChanged,
}

impl EventEmitter<EditorEvent> for GraphEditor {}

pub struct GraphEditor {
    pub session: SessionId,
    live: Entity<SessionLive>,
    pub selection: Selection,
    pan: Point<Pixels>,
    drag: Drag,
    origin: Point<Pixels>,
    size: Size<Pixels>,
    focus: FocusHandle,
    added: usize,
    _subs: Vec<Subscription>,
}

impl Focusable for GraphEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl GraphEditor {
    pub fn new(session: SessionId, live: Entity<SessionLive>, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let subs = vec![
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.observe(&live, |_, _, cx| cx.notify()),
        ];
        Self {
            session,
            live,
            selection: Selection::None,
            pan: point(px(0.), px(0.)),
            drag: Drag::None,
            origin: point(px(0.), px(0.)),
            size: size(px(800.), px(600.)),
            focus: cx.focus_handle(),
            added: 0,
            _subs: subs,
        }
    }

    fn select(&mut self, sel: Selection, cx: &mut Context<Self>) {
        if self.selection != sel {
            self.selection = sel;
            cx.emit(EditorEvent::SelectionChanged);
        }
        cx.notify();
    }

    /// Window coordinates to graph coordinates.
    fn to_graph(&self, p: Point<Pixels>) -> Point<Pixels> {
        point(
            p.x - self.origin.x - self.pan.x,
            p.y - self.origin.y - self.pan.y,
        )
    }

    fn block_at(&self, session: &Session, p: Point<Pixels>) -> Option<BlockId> {
        let g = self.to_graph(p);
        let (x, y) = (f32::from(g.x), f32::from(g.y));
        session
            .blocks
            .iter()
            .rev()
            .filter(|b| {
                x >= b.position[0] - PORT
                    && x <= b.position[0] + BLOCK_W + PORT
                    && y >= b.position[1]
                    && y <= b.position[1] + BLOCK_H
            })
            .map(|b| b.id)
            .next()
    }

    fn wire_points(&self, from: &Block, to: &Block) -> [Point<Pixels>; 4] {
        let ox = self.origin.x + self.pan.x;
        let oy = self.origin.y + self.pan.y;
        let a = point(
            ox + px(from.position[0] + BLOCK_W),
            oy + px(from.position[1] + BLOCK_H / 2.0),
        );
        let b = point(ox + px(to.position[0]), oy + px(to.position[1] + BLOCK_H / 2.0));
        bezier_controls(a, b)
    }

    fn wire_at(&self, session: &Session, p: Point<Pixels>) -> Option<(BlockId, BlockId)> {
        for c in &session.connections {
            let (Some(a), Some(b)) = (session.block(c.from), session.block(c.to)) else {
                continue;
            };
            let pts = self.wire_points(a, b);
            for i in 0..=40 {
                let q = bezier(pts, i as f32 / 40.0);
                let dx = f32::from(q.x - p.x);
                let dy = f32::from(q.y - p.y);
                if dx * dx + dy * dy < 49.0 {
                    return Some((c.from, c.to));
                }
            }
        }
        None
    }

    fn on_bg_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let state = AppState::global(cx);
        let wire = state
            .read(cx)
            .session(self.session)
            .and_then(|s| self.wire_at(s, ev.position));
        match wire {
            Some((a, b)) => self.select(Selection::Wire(a, b), cx),
            None => {
                self.select(Selection::None, cx);
                self.drag = Drag::Pan {
                    start: ev.position,
                    pan: self.pan,
                };
            }
        }
    }

    fn on_block_down(
        &mut self,
        id: BlockId,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        cx.stop_propagation();
        self.select(Selection::Block(id), cx);
        let state = AppState::global(cx);
        if let Some(b) = state.read(cx).session(self.session).and_then(|s| s.block(id)) {
            let g = self.to_graph(ev.position);
            self.drag = Drag::Move {
                block: id,
                grab: point(g.x - px(b.position[0]), g.y - px(b.position[1])),
            };
        }
    }

    fn on_port_down(
        &mut self,
        id: BlockId,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        cx.stop_propagation();
        self.drag = Drag::Connect {
            from: id,
            cursor: ev.position,
        };
        cx.notify();
    }

    fn on_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        match &mut self.drag {
            Drag::None => {}
            Drag::Pan { start, pan } => {
                self.pan = point(pan.x + ev.position.x - start.x, pan.y + ev.position.y - start.y);
                cx.notify();
            }
            Drag::Connect { cursor, .. } => {
                *cursor = ev.position;
                cx.notify();
            }
            Drag::Move { block, grab } => {
                let (block, grab) = (*block, *grab);
                let g = self.to_graph(ev.position);
                let pos = [f32::from(g.x - grab.x), f32::from(g.y - grab.y)];
                let session = self.session;
                AppState::global(cx).update(cx, |s, cx| {
                    s.update_session(session, cx, |sess| {
                        if let Some(b) = sess.block_mut(block) {
                            b.position = pos;
                        }
                    })
                });
            }
        }
    }

    fn on_up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        if let Drag::Connect { from, .. } = drag {
            let state = AppState::global(cx);
            let target = state
                .read(cx)
                .session(self.session)
                .and_then(|s| self.block_at(s, ev.position));
            if let Some(to) = target
                && to != from
            {
                let session = self.session;
                let result = state.update(cx, |s, cx| s.edit_graph(session, cx, |g| g.connect(from, to)));
                if let Err(e) = result {
                    window.push_notification(
                        (gpui_kit::component::notification::NotificationType::Warning, e.to_string()),
                        cx,
                    );
                }
            }
        }
        cx.notify();
    }

    fn delete_selection(&mut self, _: &DeleteSelection, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session;
        let sel = self.selection;
        let state = AppState::global(cx);
        let result = match sel {
            Selection::None => return,
            Selection::Block(id) => state.update(cx, |s, cx| {
                s.edit_graph(session, cx, |g| {
                    g.remove_block(id);
                    Ok(())
                })
            }),
            Selection::Wire(a, b) => state.update(cx, |s, cx| {
                s.edit_graph(session, cx, |g| {
                    g.disconnect(a, b);
                    Ok(())
                })
            }),
        };
        match result {
            Ok(()) => self.select(Selection::None, cx),
            Err(e) => window.push_notification(
                (gpui_kit::component::notification::NotificationType::Warning, e.to_string()),
                cx,
            ),
        }
    }

    fn clear_selection(&mut self, _: &ClearSelection, _: &mut Window, cx: &mut Context<Self>) {
        self.select(Selection::None, cx);
    }

    /// Adds a block; `at` is a window position, otherwise the view center.
    pub fn add_block(
        &mut self,
        kind: BlockKind,
        at: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pos = match at {
            Some(p) => {
                let g = self.to_graph(p);
                [f32::from(g.x) - BLOCK_W / 2.0, f32::from(g.y) - BLOCK_H / 2.0]
            }
            None => {
                let k = (self.added % 6) as f32 * 24.0;
                self.added += 1;
                [
                    f32::from(self.size.width / 2.0 - self.pan.x) - BLOCK_W / 2.0 + k,
                    f32::from(self.size.height / 2.0 - self.pan.y) - BLOCK_H / 2.0 + k,
                ]
            }
        };
        let session = self.session;
        let mut new_id = None;
        let result = AppState::global(cx).update(cx, |s, cx| {
            s.edit_graph(session, cx, |g| {
                new_id = Some(g.add_block(kind, pos));
                Ok(())
            })
        });
        match result {
            Ok(()) => {
                if let Some(id) = new_id {
                    self.select(Selection::Block(id), cx);
                }
            }
            Err(e) => window.push_notification(
                (gpui_kit::component::notification::NotificationType::Warning, e.to_string()),
                cx,
            ),
        }
    }

    fn render_block(
        &self,
        block: &Block,
        running: bool,
        session: &Session,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = block.id;
        let selected = self.selection == Selection::Block(id);
        let role = block.kind.role();
        let live = self.live.read(cx).block(id).cloned();
        let state = live.as_ref().and_then(|l| l.state);
        let active = block.enabled || role != BlockRole::Processor || matches!(block.kind, BlockKind::Meter);
        let color = ui::block_color(active);
        let header = ui::block_header_color(active);
        let theme = cx.theme();
        let ring = if selected { theme.ring } else { gpui_kit::transparent_black() };
        let x = block.position[0];
        let y = block.position[1];
        let warn = ui::static_warning(session, block);
        let status_color = match state {
            _ if !running => warn.as_ref().map(|_| ui::warn_color()),
            Some(BlockState::Running) => Some(ui::ok_color()),
            Some(BlockState::Waiting) | Some(BlockState::Warning) => Some(ui::warn_color()),
            Some(BlockState::Error) => Some(ui::error_color()),
            _ => None,
        };
        let subtitle: SharedString = ui::block_subtitle(block, cx).into();
        // A source that cannot deliver audio says why instead of showing
        // empty meters.
        let label = live
            .as_ref()
            .filter(|l| running && l.state != Some(BlockState::Running))
            .and_then(|l| l.label);
        let session_id = self.session;
        let footer: AnyElement = match role {
            BlockRole::Processor if !matches!(block.kind, BlockKind::Meter) => div()
                .id(("switch-wrap", id.as_u128() as u64))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Switch::new(("on", id.as_u128() as u64))
                        .small()
                        .checked(block.enabled)
                        .label(if block.enabled { "On" } else { "Off" })
                        .on_change(move |checked, _, cx| {
                            AppState::global(cx).update(cx, |s, cx| {
                                s.set_block_enabled(session_id, id, *checked, cx)
                            });
                        }),
                )
                .into_any_element(),
            _ => div().into_any_element(),
        };
        let meters = live.filter(|_| running && label.is_none()).map(|l| {
            v_flex()
                .w_full()
                .gap(px(2.))
                .children((0..2).map(|c| {
                    let w = meter_pos(l.peak[c]);
                    let fill = if l.clipping() {
                        ui::error_color()
                    } else if w > 0.9 {
                        ui::warn_color()
                    } else {
                        hsla(0.33, 0.8, 0.6, 1.)
                    };
                    LevelBar::new(w, fill).track(hsla(0., 0., 1., 0.25)).h(px(3.))
                }))
        });
        div()
            .id(("block", id.as_u128() as u64))
            .absolute()
            .left(self.pan.x + px(x))
            .top(self.pan.y + px(y))
            .w(px(BLOCK_W))
            .h(px(BLOCK_H))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev, window, cx| this.on_block_down(id, ev, window, cx)),
            )
            .child(
                v_flex()
                    .size_full()
                    .rounded_lg()
                    .overflow_hidden()
                    .bg(color)
                    .shadow_md()
                    .border_2()
                    .border_color(ring)
                    .text_color(gpui_kit::white())
                    .child(
                        h_flex()
                            .h(px(22.))
                            .px_2()
                            .bg(header)
                            .justify_center()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(block.kind.title()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .gap_1()
                            .px_2()
                            .child(ui::block_icon(block, cx))
                            .child(
                                div()
                                    .text_xs()
                                    .text_center()
                                    .line_clamp(2)
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        v_flex()
                            .h(px(22.))
                            .px_2()
                            .pb_1()
                            .justify_center()
                            .items_center()
                            .children(meters)
                            .when_some(label, |d, text| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(status_color.unwrap_or(gpui_kit::white()))
                                        .child(text),
                                )
                            })
                            .child(footer),
                    ),
            )
            .when_some(status_color, |d, c| {
                d.child(StatusDot::new(c).size(px(8.)).absolute().top(px(5.)).right(px(6.)))
            })
            .when(role.has_input(), |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(-PORT / 2.0))
                        .top(px(BLOCK_H / 2.0 - PORT / 2.0))
                        .size(px(PORT))
                        .rounded_full()
                        .bg(theme.background)
                        .border_2()
                        .border_color(header),
                )
            })
            .when(role.has_output(), |d| {
                d.child(
                    div()
                        .id(("out", id.as_u128() as u64))
                        .absolute()
                        .right(px(-PORT / 2.0))
                        .top(px(BLOCK_H / 2.0 - PORT / 2.0))
                        .size(px(PORT))
                        .rounded_full()
                        .bg(header)
                        .border_2()
                        .border_color(theme.background)
                        .cursor_crosshair()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev, window, cx| {
                                this.on_port_down(id, ev, window, cx)
                            }),
                        ),
                )
            })
    }
}

fn bezier_controls(a: Point<Pixels>, b: Point<Pixels>) -> [Point<Pixels>; 4] {
    let dx = px((f32::from(b.x - a.x).abs() / 2.0).max(40.0));
    [a, point(a.x + dx, a.y), point(b.x - dx, b.y), b]
}

fn bezier(p: [Point<Pixels>; 4], t: f32) -> Point<Pixels> {
    let u = 1.0 - t;
    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    let x = p.iter().zip(w).map(|(q, w)| f32::from(q.x) * w).sum::<f32>();
    let y = p.iter().zip(w).map(|(q, w)| f32::from(q.y) * w).sum::<f32>();
    point(px(x), px(y))
}

impl Render for GraphEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = AppState::global(cx);
        let (session, running) = {
            let st = state.read(cx);
            (st.session(self.session).cloned(), st.is_running(self.session))
        };
        let Some(session) = session else {
            return div().size_full().into_any_element();
        };
        let theme = cx.theme().clone();
        let phase = self.live.read(cx).phase;
        let wires: Vec<([Point<Pixels>; 4], bool)> = session
            .connections
            .iter()
            .filter_map(|c| {
                let a = session.block(c.from)?;
                let b = session.block(c.to)?;
                Some((
                    self.wire_points(a, b),
                    self.selection == Selection::Wire(c.from, c.to),
                ))
            })
            .collect();
        let pending = match &self.drag {
            Drag::Connect { from, cursor } => session.block(*from).map(|b| {
                let a = point(
                    self.origin.x + self.pan.x + px(b.position[0] + BLOCK_W),
                    self.origin.y + self.pan.y + px(b.position[1] + BLOCK_H / 2.0),
                );
                bezier_controls(a, *cursor)
            }),
            _ => None,
        };
        let wire_color = if running {
            ui::wire_running_color()
        } else {
            theme.muted_foreground.opacity(0.6)
        };
        let selected_color = theme.ring;
        let dot_color = ui::block_color(true);
        let blocks: Vec<AnyElement> = session
            .blocks
            .iter()
            .map(|b| self.render_block(b, running, &session, cx).into_any_element())
            .collect();
        let empty = session.blocks.is_empty();
        let entity = cx.entity().clone();

        div()
            .id("graph-editor")
            .key_context("GraphEditor")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme.muted.opacity(0.4))
            .on_action(cx.listener(Self::delete_selection))
            .on_action(cx.listener(Self::clear_selection))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_bg_down))
            .on_mouse_move(cx.listener(Self::on_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_up))
            .drag_over::<LibraryDrag>(|style, _, _, cx| style.bg(cx.theme().accent.opacity(0.3)))
            .on_drop(cx.listener(|this, drag: &LibraryDrag, window, cx| {
                let at = window.mouse_position();
                this.add_block(drag.0.clone(), Some(at), window, cx);
            }))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        entity.update(cx, |this, _| {
                            this.origin = bounds.origin;
                            this.size = bounds.size;
                        });
                    },
                    move |_, _, window, _| {
                        for (pts, selected) in &wires {
                            let mut path = PathBuilder::stroke(px(if *selected { 3.5 } else { 2.5 }));
                            path.move_to(pts[0]);
                            path.cubic_bezier_to(pts[3], pts[1], pts[2]);
                            if let Ok(p) = path.build() {
                                window.paint_path(p, if *selected { selected_color } else { wire_color });
                            }
                            if running {
                                for k in 0..6 {
                                    let t = (k as f32 / 6.0 + phase) % 1.0;
                                    let q = bezier(*pts, t);
                                    window.paint_quad(
                                        fill(
                                            Bounds::new(
                                                point(q.x - px(2.5), q.y - px(2.5)),
                                                size(px(5.), px(5.)),
                                            ),
                                            dot_color,
                                        )
                                        .corner_radii(px(2.5)),
                                    );
                                }
                            }
                        }
                        if let Some(pts) = pending {
                            let mut path = PathBuilder::stroke(px(2.)).dash_array(&[px(6.), px(4.)]);
                            path.move_to(pts[0]);
                            path.cubic_bezier_to(pts[3], pts[1], pts[2]);
                            if let Ok(p) = path.build() {
                                window.paint_path(p, selected_color);
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(blocks)
            .when(empty, |d| {
                d.child(
                    Empty::new()
                        .absolute()
                        .size_full()
                        .border_0()
                        .child(EmptyDescription::new().child("Drag blocks from the library to start")),
                )
            })
            .into_any_element()
    }
}

/// True when some path leads from an Input Device to an Output Device.
pub fn has_feedback_risk(session: &Session) -> bool {
    session.blocks.iter().any(|a| {
        matches!(a.kind, BlockKind::InputDevice(_))
            && session.blocks.iter().any(|b| {
                matches!(b.kind, BlockKind::OutputDevice(_)) && session.reaches(a.id, b.id)
            })
    })
}
