//! Module graph editor: modules positioned on a pannable canvas, connected
//! by Bézier wires drawn with GPUI paths.

use std::collections::HashMap;

use ar_engine::BlockState;
use ar_graph::{Block, BlockId, BlockKind, BlockRole, Session, SessionId};
use ar_library::WireStyle;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::empty::{Empty, EmptyDescription};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Icon, Selectable, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::graphs;
use crate::layout::{self, Grid};
use crate::live::{SessionLive, meter_pos};
use crate::motion::{self, Tween};
use crate::state::AppState;
use crate::theme::{self, Console};
use crate::ui;
use crate::wires::Wire;

pub const BLOCK_W: f32 = 176.0;
pub const BLOCK_H: f32 = 70.0;
const PORT: f32 = 12.0;
/// Segments of the LED ladder meter on a module.
const LEDS: usize = 12;
/// Spacing of the canvas dot grid; snapped modules sit on its dots.
const GRID: f32 = 20.0;
/// Column and row pitch of automatic arrangement, in whole grid steps.
const ARRANGE: Grid = Grid {
    column: 13.0 * GRID,
    gap: 30.0,
    step: GRID,
};
/// Extra height of a module that shows its response graph.
const PREVIEW_H: f32 = 100.0;
/// Space kept around the modules when they do not fit the view.
const VIEW_MARGIN: f32 = 40.0;
/// How far the pointer travels before a press on a module becomes a move.
const DRAG_START: f32 = 3.0;

/// Height of a module on the canvas.
fn block_h(block: &Block) -> f32 {
    if block.expanded && graphs::has_graph(&block.kind) {
        BLOCK_H + PREVIEW_H
    } else {
        BLOCK_H
    }
}

fn snap(v: f32) -> f32 {
    (v / GRID).round() * GRID
}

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
        /// Where the press started, and whether it has become a move.
        start: Point<Pixels>,
        moved: bool,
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
        theme::tape(self.0.clone(), false, &theme::console(cx)).shadow_lg()
    }
}

/// LED ladder: green up to two thirds, then amber, the top segment red.
/// `level` is a meter position 0..1, `None` when idle.
fn ladder(level: Option<(f32, bool)>, c: &Console) -> Div {
    let lit = level.map_or(0, |(pos, _)| {
        if pos < 0.02 { 0 } else { (pos * LEDS as f32).ceil() as usize }
    });
    let clipping = level.is_some_and(|(_, clip)| clip);
    h_flex().w_full().gap(px(2.)).children((0..LEDS).map(|i| {
        let on = i < lit || (clipping && i == LEDS - 1);
        let color = if !on {
            c.led_off
        } else if i < LEDS * 2 / 3 {
            c.led_green
        } else if i < LEDS - 1 {
            c.led_amber
        } else {
            c.led_red
        };
        div().flex_1().h(px(4.)).rounded(px(1.)).bg(color)
    }))
}

pub enum EditorEvent {
    SelectionChanged,
    /// A module was clicked or added: show its settings.
    Inspect,
}

impl EventEmitter<EditorEvent> for GraphEditor {}

/// Modules gliding to the places Arrange chose (card resize timing).
struct Moving {
    from: HashMap<BlockId, [f32; 2]>,
    to: HashMap<BlockId, [f32; 2]>,
    tween: Tween,
}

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
    moving: Option<Moving>,
    /// The view is centered on the modules once the canvas has its size;
    /// until then nothing is drawn, so they do not jump into place.
    centered: bool,
    /// The view gliding from one pan offset to another.
    gliding: Option<(Point<Pixels>, Point<Pixels>, Tween)>,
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
            moving: None,
            centered: false,
            gliding: None,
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

    /// Pan offset that puts the modules in the middle of the view; along
    /// an axis where they do not fit, their start is kept near the edge.
    fn centered_pan(&self, session: &Session) -> Option<Point<Pixels>> {
        let first = session.blocks.first()?;
        let mut lo = first.position;
        let mut hi = first.position;
        for b in &session.blocks {
            lo = [lo[0].min(b.position[0] - PORT), lo[1].min(b.position[1])];
            hi = [hi[0].max(b.position[0] + BLOCK_W + PORT), hi[1].max(b.position[1] + block_h(b))];
        }
        let axis = |lo: f32, hi: f32, view: Pixels| {
            let view = f32::from(view);
            let pan = if hi - lo + 2.0 * VIEW_MARGIN <= view { (view - (hi - lo)) / 2.0 - lo } else { VIEW_MARGIN - lo };
            // Whole pixels keep the grid dots sharp.
            px(pan.round())
        };
        Some(point(axis(lo[0], hi[0], self.size.width), axis(lo[1], hi[1], self.size.height)))
    }

    /// Glides the view to the modules (card resize timing).
    fn center(&mut self, cx: &mut Context<Self>) {
        let Some(to) = AppState::global(cx).read(cx).session(self.session).and_then(|s| self.centered_pan(s)) else {
            return;
        };
        let mut tween = Tween::at(0.0);
        tween.go(1.0, motion::RESIZE, motion::smooth_out, cx);
        self.gliding = Some((self.pan, to, tween));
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
                    && y <= b.position[1] + block_h(b)
            })
            .map(|b| b.id)
            .next()
    }

    /// Where a module is drawn: on its way while Arrange moves it, else at
    /// its position. A module moved since then is drawn where it is.
    fn shown(&self, block: &Block) -> [f32; 2] {
        if let Some(m) = &self.moving
            && m.tween.is_running()
            && let (Some(from), Some(to)) = (m.from.get(&block.id), m.to.get(&block.id))
            && *to == block.position
        {
            let t = m.tween.value();
            return [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t];
        }
        block.position
    }

    /// Window position of a module's output port.
    fn output_port(&self, block: &Block) -> Point<Pixels> {
        let [x, y] = self.shown(block);
        point(
            self.origin.x + self.pan.x + px(x + BLOCK_W),
            self.origin.y + self.pan.y + px(y + BLOCK_H / 2.0),
        )
    }

    /// Window position of a module's input port.
    fn input_port(&self, block: &Block) -> Point<Pixels> {
        let [x, y] = self.shown(block);
        point(
            self.origin.x + self.pan.x + px(x),
            self.origin.y + self.pan.y + px(y + BLOCK_H / 2.0),
        )
    }

    fn wire_at(&self, session: &Session, p: Point<Pixels>, style: WireStyle) -> Option<(BlockId, BlockId)> {
        for c in &session.connections {
            let (Some(a), Some(b)) = (session.block(c.from), session.block(c.to)) else {
                continue;
            };
            if Wire::new(style, self.output_port(a), self.input_port(b)).distance_to(p) < 7.0 {
                return Some((c.from, c.to));
            }
        }
        None
    }

    fn on_bg_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let state = AppState::global(cx);
        let st = state.read(cx);
        let wire = st
            .session(self.session)
            .and_then(|s| self.wire_at(s, ev.position, st.settings.wire_style));
        match wire {
            Some((a, b)) => self.select(Selection::Wire(a, b), cx),
            None => {
                self.select(Selection::None, cx);
                self.gliding = None;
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
        self.moving = None;
        self.select(Selection::Block(id), cx);
        let state = AppState::global(cx);
        if let Some(b) = state.read(cx).session(self.session).and_then(|s| s.block(id)) {
            let g = self.to_graph(ev.position);
            self.drag = Drag::Move {
                block: id,
                grab: point(g.x - px(b.position[0]), g.y - px(b.position[1])),
                start: ev.position,
                moved: false,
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
            Drag::Move { block, grab, start, moved } => {
                let d = ev.position - *start;
                if !*moved && f32::from(d.x).hypot(f32::from(d.y)) < DRAG_START {
                    return;
                }
                *moved = true;
                let (block, grab) = (*block, *grab);
                let g = self.to_graph(ev.position);
                let mut pos = [f32::from(g.x - grab.x), f32::from(g.y - grab.y)];
                if AppState::global(cx).read(cx).settings.snap_to_grid {
                    pos = pos.map(snap);
                }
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
        // A press without a move is a click: open the module's settings.
        if let Drag::Move { moved: false, .. } = drag {
            cx.emit(EditorEvent::Inspect);
        }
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
        let mut pos = match at {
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
        if AppState::global(cx).read(cx).settings.snap_to_grid {
            pos = pos.map(snap);
        }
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
                    cx.emit(EditorEvent::Inspect);
                }
            }
            Err(e) => window.push_notification(
                (gpui_kit::component::notification::NotificationType::Warning, e.to_string()),
                cx,
            ),
        }
    }

    /// Lays the modules out in columns, starting at the top left of the view.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let state = AppState::global(cx);
        let Some(session) = state.read(cx).session(self.session).cloned() else {
            return;
        };
        let origin = [snap(40.0 - f32::from(self.pan.x)), snap(40.0 - f32::from(self.pan.y))];
        let positions = layout::arrange(&session, origin, &ARRANGE, block_h);
        // Start from where the modules are drawn now, in case an earlier
        // Arrange is still moving them.
        let from = session.blocks.iter().map(|b| (b.id, self.shown(b))).collect();
        let mut tween = Tween::at(0.0);
        tween.go(1.0, motion::RESIZE, motion::smooth_out, cx);
        self.moving = Some(Moving {
            from,
            to: positions.iter().copied().collect(),
            tween,
        });
        let id = self.session;
        state.update(cx, |s, cx| {
            s.update_session(id, cx, |sess| {
                for (block, pos) in positions {
                    if let Some(b) = sess.block_mut(block) {
                        b.position = pos;
                    }
                }
            })
        });
    }

    /// Snap, Arrange and the wire style, in the bottom left corner.
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = theme::console(cx);
        let (snapping, style) = {
            let s = &AppState::global(cx).read(cx).settings;
            (s.snap_to_grid, s.wire_style)
        };
        h_flex()
            .id("canvas-tools")
            .absolute()
            .left(px(12.))
            .bottom(px(12.))
            .gap_1()
            .p_1()
            .rounded(px(8.))
            .bg(c.module)
            .border_1()
            .border_color(c.module_line)
            .shadow_md()
            // Clicks here must not pan the canvas.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("snap")
                    .icon(Icon::new(Lucide::Magnet))
                    .small()
                    .ghost()
                    .selected(snapping)
                    .tooltip(if snapping { "Snap to grid: on" } else { "Snap to grid: off" })
                    .on_click(|_, _, cx| {
                        AppState::global(cx).update(cx, |s, cx| {
                            s.settings.snap_to_grid = !s.settings.snap_to_grid;
                            s.save_settings(cx);
                        });
                    }),
            )
            .child(
                Button::new("arrange")
                    .icon(Icon::new(Lucide::Workflow))
                    .label("Arrange")
                    .small()
                    .ghost()
                    .tooltip("Arrange modules in columns, sources first")
                    .on_click(cx.listener(|this, _, _, cx| this.arrange(cx))),
            )
            .child(
                Button::new("center")
                    .icon(Icon::new(Lucide::Focus))
                    .small()
                    .ghost()
                    .tooltip("Center the modules in view")
                    .on_click(cx.listener(|this, _, _, cx| this.center(cx))),
            )
            .child(div().w(px(1.)).h(px(18.)).bg(theme.border))
            .child(
                Button::new("wire-style")
                    .icon(Icon::new(Lucide::Spline))
                    .label(style.label())
                    .small()
                    .ghost()
                    .tooltip("Shape of the connections")
                    .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                        WireStyle::ALL.into_iter().fold(menu, |menu, s| {
                            menu.item(PopupMenuItem::new(s.label()).checked(s == style).on_click(move |_, _, cx| {
                                AppState::global(cx).update(cx, |st, cx| {
                                    st.settings.wire_style = s;
                                    st.save_settings(cx);
                                });
                            }))
                        })
                    }),
            )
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
        let bypassable = role == BlockRole::Processor && !matches!(block.kind, BlockKind::Meter);
        let bypassed = bypassable && !block.enabled;
        let c = theme::console(cx);
        let theme = cx.theme();
        let [x, y] = self.shown(block);
        let warn = ui::static_warning(session, block);
        let led = match state {
            _ if !running => warn.as_ref().map(|_| c.led_amber),
            Some(BlockState::Running) if bypassed => None,
            Some(BlockState::Running) => Some(c.led_green),
            Some(BlockState::Waiting) | Some(BlockState::Warning) => Some(c.led_amber),
            Some(BlockState::Error) => Some(c.led_red),
            _ => None,
        };
        // A source that cannot deliver audio says why in place of its
        // subtitle.
        let status = live
            .as_ref()
            .filter(|l| running && l.state != Some(BlockState::Running))
            .and_then(|l| l.label);
        let subtitle: SharedString = match status {
            Some(s) => s.into(),
            None if bypassed => "Bypassed".into(),
            None => ui::block_subtitle(block, cx).into(),
        };
        let subtitle_color = match (status, led) {
            (Some(_), Some(color)) => color,
            _ => theme.muted_foreground,
        };
        let level = live
            .as_ref()
            .filter(|_| running && !bypassed)
            .map(|l| (meter_pos(l.peak[0].max(l.peak[1])), l.clipping()));
        let expanded = block.expanded && graphs::has_graph(&block.kind);
        // Room left for the label next to the header buttons and the LED.
        let buttons = bypassable as u8 + graphs::has_graph(&block.kind) as u8;
        let tape_w = BLOCK_W - 16.0 - 13.0 - 24.0 * buttons as f32;
        let preview = expanded
            .then(|| graphs::preview(&block.kind, live.as_ref().filter(|_| running)))
            .flatten();
        let expand = graphs::has_graph(&block.kind).then(|| {
            let session_id = self.session;
            div()
                .id(("expand", id.as_u128() as u64))
                .size(px(18.))
                .flex_none()
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|d| d.bg(theme.accent))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    AppState::global(cx).update(cx, |s, cx| {
                        s.update_session(session_id, cx, |sess| {
                            if let Some(b) = sess.block_mut(id) {
                                b.expanded = !b.expanded;
                            }
                        })
                    });
                })
                .tooltip(move |window, cx| {
                    Tooltip::new(if expanded { "Hide graph" } else { "Show graph" }).build(window, cx)
                })
                .child(
                    Icon::new(if expanded { Lucide::FoldVertical } else { Lucide::UnfoldVertical })
                        .xsmall()
                        .text_color(theme.muted_foreground),
                )
        });
        let session_id = self.session;
        let enabled = block.enabled;
        let bypass = bypassable.then(|| {
            div()
                .id(("bypass", id.as_u128() as u64))
                .size(px(18.))
                .flex_none()
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|d| d.bg(theme.accent))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    AppState::global(cx).update(cx, |s, cx| s.set_block_enabled(session_id, id, !enabled, cx));
                })
                .tooltip(move |window, cx| {
                    Tooltip::new(if enabled { "Bypass" } else { "Turn on" }).build(window, cx)
                })
                .child(
                    Icon::new(Lucide::Power)
                        .xsmall()
                        .text_color(if enabled { c.value } else { theme.muted_foreground }),
                )
        });
        let ring = theme.ring;
        let port_ring = c.port;
        let canvas_color = c.canvas;
        div()
            .id(("block", id.as_u128() as u64))
            .absolute()
            .left(self.pan.x + px(x))
            .top(self.pan.y + px(y))
            .w(px(BLOCK_W))
            .h(px(block_h(block)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev, window, cx| this.on_block_down(id, ev, window, cx)),
            )
            .child(
                v_flex()
                    .size_full()
                    .rounded(px(6.))
                    .bg(c.module)
                    .border_1()
                    .border_color(if selected { ring } else { c.module_line })
                    .map(|d| {
                        if selected {
                            d.shadow(vec![BoxShadow {
                                color: ring,
                                offset: point(px(0.), px(0.)),
                                blur_radius: px(0.),
                                spread_radius: px(1.),
                                inset: false,
                            }])
                        } else {
                            d.shadow_sm()
                        }
                    })
                    .child(
                        // The top part keeps the module's normal height, so the
                        // ports stay where the wires expect them.
                        v_flex()
                            .h(px(BLOCK_H - 2.0))
                            .flex_none()
                            .px(px(8.))
                            .pt(px(7.))
                            .pb(px(7.))
                            .gap(px(4.))
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .items_start()
                            .child(theme::tape(ui::block_label(block), bypassed, &c).max_w(px(tape_w)))
                            .child(div().flex_1())
                            .children(expand)
                            .children(bypass)
                            .child(
                                div()
                                    .mt(px(5.))
                                    .size(px(7.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(led.unwrap_or(c.led_off)),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(5.))
                            .text_xs()
                            .text_color(subtitle_color)
                            .when_some(ui::app_icon(block, cx), |d, i| d.child(img(i).size(px(14.)).flex_none()))
                            .child(div().flex_1().min_w_0().truncate().child(subtitle)),
                    )
                    .child(div().flex_1())
                    .child(ladder(level, &c)),
                    )
                    .when_some(preview, |d, g| {
                        d.child(div().px(px(8.)).pb(px(8.)).child(g.h(px(PREVIEW_H - 8.))))
                    }),
            )
            .when(role.has_input(), |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(-PORT / 2.0))
                        .top(px(BLOCK_H / 2.0 - PORT / 2.0))
                        .size(px(PORT))
                        .rounded_full()
                        .bg(canvas_color)
                        .border_2()
                        .border_color(port_ring),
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
                        .bg(canvas_color)
                        .border_2()
                        .border_color(port_ring)
                        .hover(|d| d.border_color(ring))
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

impl Render for GraphEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.moving {
            Some(m) if m.tween.is_running() => window.request_animation_frame(),
            Some(_) => self.moving = None,
            None => {}
        }
        if let Some((from, to, tween)) = &self.gliding {
            let t = tween.value();
            self.pan = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
            if tween.is_running() {
                window.request_animation_frame();
            } else {
                self.gliding = None;
            }
        }
        let state = AppState::global(cx);
        let (session, running) = {
            let st = state.read(cx);
            (st.session(self.session).cloned(), st.is_running(self.session))
        };
        let Some(session) = session else {
            return div().size_full().into_any_element();
        };
        let theme = cx.theme().clone();
        let style = state.read(cx).settings.wire_style;
        // A cable carries the level of the module it leaves, on the meter
        // scale, so it warms up with the audio and cools in silence.
        let live = self.live.read(cx);
        let heat = |from: BlockId| {
            live.block(from)
                .filter(|_| running)
                .map_or(0.0, |l| meter_pos(l.peak[0].max(l.peak[1])))
        };
        let wires: Vec<(Wire, bool, f32)> = session
            .connections
            .iter()
            .filter(|_| self.centered)
            .filter_map(|c| {
                let a = session.block(c.from)?;
                let b = session.block(c.to)?;
                Some((
                    Wire::new(style, self.output_port(a), self.input_port(b)),
                    self.selection == Selection::Wire(c.from, c.to),
                    heat(c.from),
                ))
            })
            .collect();
        let pending = match &self.drag {
            Drag::Connect { from, cursor } => session
                .block(*from)
                .map(|b| Wire::new(style, self.output_port(b), *cursor)),
            _ => None,
        };
        let toolbar = self.render_toolbar(cx).into_any_element();
        let c = theme::console(cx);
        let wire_color = c.wire;
        let hot_color = c.led_amber;
        let glow_alpha = if theme.is_dark() { 0.35 } else { 0.28 };
        let selected_color = theme.ring;
        let grid_color = c.grid_dot;
        let pan = self.pan;
        let blocks: Vec<AnyElement> = session
            .blocks
            .iter()
            .filter(|_| self.centered)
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
            .bg(c.canvas)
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
                        entity.update(cx, |this, cx| {
                            this.origin = bounds.origin;
                            this.size = bounds.size;
                            // The first frame with the canvas size: centered
                            // from the next one on.
                            if !this.centered && bounds.size.width > px(0.) && bounds.size.height > px(0.) {
                                this.centered = true;
                                if let Some(pan) =
                                    AppState::global(cx).read(cx).session(this.session).and_then(|s| this.centered_pan(s))
                                {
                                    this.pan = pan;
                                }
                                cx.notify();
                            }
                        });
                    },
                    move |bounds, _, window, _| {
                        paint_grid(bounds, pan, grid_color, window);
                        for (wire, selected, heat) in &wires {
                            if *heat > 0.01 {
                                wire.paint(px(8.), hot_color.opacity(glow_alpha * heat), false, window);
                            }
                            let color = if *selected {
                                selected_color
                            } else {
                                theme::mix(wire_color, hot_color, *heat)
                            };
                            wire.paint(px(if *selected { 3.5 } else { 2.5 }), color, false, window);
                        }
                        if let Some(wire) = &pending {
                            wire.paint(px(2.), selected_color, true, window);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(blocks)
            .child(toolbar)
            .when(empty, |d| {
                d.child(
                    Empty::new()
                        .absolute()
                        .size_full()
                        .border_0()
                        .child(EmptyDescription::new().child("Drag modules from the palette to start")),
                )
            })
            .into_any_element()
    }
}

/// Dots every `GRID` pixels, moving with the pan offset.
fn paint_grid(bounds: Bounds<Pixels>, pan: Point<Pixels>, color: Hsla, window: &mut Window) {
    let offset = |o: Pixels| f32::from(o).rem_euclid(GRID);
    let (x0, y0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let mut y = offset(pan.y);
    while y < h {
        let mut x = offset(pan.x);
        while x < w {
            window.paint_quad(fill(
                Bounds::new(point(px(x0 + x - 0.75), px(y0 + y - 0.75)), size(px(1.5), px(1.5))),
                color,
            ));
            x += GRID;
        }
        y += GRID;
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
