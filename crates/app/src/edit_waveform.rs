//! Timeline of the edited take. Cursor and selection are boundaries between
//! output frames, so the right edge of the recording is a valid endpoint.

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::components::Waveform;
use crate::live::format_clock;
use crate::theme;

const GRIP: Pixels = px(7.);
const RATE: u64 = ar_engine::SAMPLE_RATE as u64;

pub enum WaveEvent {
    Seek(u64),
    Select(Option<Range<u64>>),
    Zoom,
}

/// Keep frame arithmetic in double precision even for long recordings.
#[derive(Clone, Copy)]
struct Viewport {
    frames: u64,
    start: f64,
    scale: f64,
}

impl Viewport {
    fn new(frames: u64) -> Self {
        Self {
            frames,
            start: 0.,
            scale: 1.,
        }
    }

    fn span(self) -> f64 {
        self.frames.max(1) as f64 / self.scale
    }

    fn x(self, frame: u64) -> f64 {
        let x = (frame as f64 - self.start) / self.span();
        // Panning can put the plot boundary between frames. Keep handles
        // visible when a drag to that boundary rounds outwards.
        if (self.frame(0.)..=self.frame(1.)).contains(&frame) { x.clamp(0., 1.) } else { x }
    }

    fn frame(self, x: f64) -> u64 {
        ((self.start + x.clamp(0., 1.) * self.span()).round() as u64).min(self.frames)
    }

    fn move_to(&mut self, start: f64) {
        self.start = start.clamp(0., self.frames.max(1) as f64 - self.span());
    }

    fn zoom(&mut self, factor: f64, anchor: f64, x: f64) {
        // Keep at least one frame per ruler division.
        let limit = (self.frames as f64 / 8.).clamp(1., 256.);
        self.scale = (self.scale * factor).clamp(1., limit);
        self.move_to(anchor - x * self.span());
    }

    fn ruler_label(self, x: f64) -> String {
        let frame = self.frame(x);
        let clock = format_clock((frame / RATE) as f64);
        let millis = frame % RATE * 1000 / RATE;
        if self.span() < RATE as f64 * 0.008 {
            format!("{frame} fr")
        } else if self.span() < RATE as f64 * 8. {
            format!("{clock}.{millis:03}")
        } else if self.span() < RATE as f64 * 60. {
            format!("{clock}.{}", millis / 100)
        } else {
            clock
        }
    }
}

struct Drag {
    down: Pixels,
    anchor: u64,
    offset: Pixels,
    moved: bool,
}

impl Drag {
    /// X is relative to the plot. A handle keeps the opposite endpoint fixed
    /// and preserves the distance between the pointer and the grabbed edge.
    fn begin(view: Viewport, selection: Option<&Range<u64>>, down: Pixels, width: Pixels) -> Self {
        if let Some(range) = selection {
            let edges = [(range.start, range.end), (range.end, range.start)];
            let nearest = edges
                .into_iter()
                .filter(|(edge, _)| (0.0..=1.0).contains(&view.x(*edge)))
                .map(|(edge, anchor)| (down - width * view.x(edge) as f32, anchor))
                .min_by_key(|(offset, _)| offset.abs());
            if let Some((offset, anchor)) = nearest.filter(|(offset, _)| offset.abs() <= GRIP) {
                return Self {
                    down,
                    anchor,
                    offset,
                    moved: false,
                };
            }
        }
        let anchor = view.frame(f64::from(down) / f64::from(width));
        Self {
            down,
            anchor,
            offset: px(0.),
            moved: false,
        }
    }

    fn update(&mut self, view: Viewport, x: Pixels, width: Pixels) -> Range<u64> {
        self.moved |= (x - self.down).abs() >= px(2.);
        let frame = view.frame(f64::from(x - self.offset) / f64::from(width));
        self.anchor.min(frame)..self.anchor.max(frame)
    }
}

pub struct EditWaveform {
    peaks: Arc<Vec<(f32, f32)>>,
    view: Viewport,
    cursor: u64,
    selection: Option<Range<u64>>,
    bounds: Bounds<Pixels>,
    drag: Option<Drag>,
}

impl EventEmitter<WaveEvent> for EditWaveform {}

impl EditWaveform {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self {
            peaks: Arc::default(),
            view: Viewport::new(0),
            cursor: 0,
            selection: None,
            bounds: Bounds::default(),
            drag: None,
        }
    }

    pub fn set_audio(&mut self, frames: u64, peaks: Arc<Vec<(f32, f32)>>, cx: &mut Context<Self>) {
        if self.view.frames != frames {
            self.view = Viewport::new(frames);
            self.cursor = 0;
            self.selection = None;
        } else if Arc::ptr_eq(&self.peaks, &peaks) {
            return;
        }
        self.drag = None;
        self.peaks = peaks;
        cx.notify();
    }

    pub fn set_cursor(&mut self, frame: u64, cx: &mut Context<Self>) {
        let frame = frame.min(self.view.frames);
        let visible = |at| (0.0..=1.0).contains(&self.view.x(at));
        // A manual pan away from playback suspends following until the
        // playhead re-enters the plot or the user rewinds.
        if self.drag.is_none() && (visible(self.cursor) || frame == 0) && !visible(frame) {
            self.view.move_to(frame as f64 - self.view.span() / 2.);
        } else if self.cursor == frame {
            return;
        }
        self.cursor = frame;
        cx.notify();
    }

    pub fn set_selection(&mut self, range: Option<Range<u64>>, cx: &mut Context<Self>) {
        let range = range
            .map(|r| r.start..r.end.min(self.view.frames))
            .filter(|r| !r.is_empty());
        if self.selection != range {
            self.selection = range;
            cx.notify();
        }
    }

    pub fn zoom(&mut self, factor: f64, cx: &mut Context<Self>) {
        let view = self.view;
        let focus = self
            .selection
            .as_ref()
            .map_or(self.cursor, |r| r.start.midpoint(r.end));
        let anchor = if (0.0..=1.0).contains(&view.x(focus)) { focus as f64 } else { view.start + view.span() / 2. };
        self.view.zoom(factor, anchor, 0.5);
        cx.notify();
    }

    pub fn scale(&self) -> f64 {
        self.view.scale
    }

    fn on_down(&mut self, ev: &MouseDownEvent, _: &mut Window, _: &mut Context<Self>) {
        let width = self.bounds.size.width;
        if self.view.frames > 0 && width > px(0.) {
            let x = ev.position.x - self.bounds.left();
            let handles = self
                .selection
                .as_ref()
                .filter(|_| (self.bounds.top()..=self.bounds.bottom()).contains(&ev.position.y));
            self.drag = Some(Drag::begin(self.view, handles, x, width));
        }
    }

    fn drag_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.drag else { return };
        let range = drag.update(self.view, x - self.bounds.left(), self.bounds.size.width.max(px(1.)));
        if !drag.moved {
            return;
        }
        let range = (!range.is_empty()).then_some(range);
        if range != self.selection {
            self.selection.clone_from(&range);
            cx.emit(WaveEvent::Select(range));
            cx.notify();
        }
    }

    fn on_up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        // The last motion can be coalesced with the release, including a
        // release outside the plot.
        self.drag_to(ev.position.x, cx);
        let Some(drag) = self.drag.take() else { return };
        if !drag.moved {
            self.cursor = self
                .view
                .frame(f64::from(drag.down) / f64::from(self.bounds.size.width.max(px(1.))));
            self.selection = None;
            cx.emit(WaveEvent::Seek(self.cursor));
            cx.notify();
        }
    }

    fn on_scroll(&mut self, ev: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.scale() <= 1. || self.drag.is_some() {
            return;
        }
        let delta = ev.delta.pixel_delta(window.line_height());
        let by = if delta.x.abs() > delta.y.abs() { delta.x } else { delta.y };
        let pages = f64::from(by) / f64::from(self.bounds.size.width.max(px(1.)));
        self.view.move_to(self.view.start - pages * self.view.span());
        cx.stop_propagation();
        cx.notify();
    }

    fn on_pinch(&mut self, ev: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_some() || self.view.frames == 0 {
            return;
        }
        let x = f64::from((ev.position.x - self.bounds.left()) / self.bounds.size.width.max(px(1.))).clamp(0., 1.);
        let anchor = self.view.start + x * self.view.span();
        let old = self.scale();
        self.view.zoom(1. + f64::from(ev.delta), anchor, x);
        if (self.scale() - old).abs() > f64::EPSILON {
            cx.emit(WaveEvent::Zoom);
            cx.notify();
        }
        cx.stop_propagation();
    }
}

fn handle(x: f32, color: Hsla) -> Div {
    v_flex()
        .absolute()
        .left(relative(x))
        .top_0()
        .ml(-GRIP)
        .w(GRIP * 2.)
        .h_full()
        .cursor_col_resize()
        .items_center()
        .child(div().w(px(10.)).h(px(16.)).rounded_b_sm().bg(color))
        .child(div().w(px(2.)).flex_1().bg(color))
        .child(div().w(px(10.)).h(px(16.)).rounded_t_sm().bg(color))
}

impl Render for EditWaveform {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::console(cx);
        let view = self.view;
        let ruler = div()
            .relative()
            .w_full()
            .h(px(16.))
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(px(10.))
            .line_height(px(16.))
            .text_color(cx.theme().muted_foreground)
            .children((0..=8).map(|i| {
                div()
                    .absolute()
                    .map(|d| match i {
                        0 => d.left_0(),
                        8 => d.right_0(),
                        _ => d
                            .left(relative((i as f32 - 0.5) / 8.))
                            .w(relative(0.125))
                            .text_center(),
                    })
                    .child(view.ruler_label(f64::from(i) / 8.))
            }));

        let frames = view.frames.max(1) as f64;
        let wave = Waveform::new("edited-peaks", self.peaks.clone())
            .viewport((view.start / frames) as f32, ((view.start + view.span()) / frames) as f32)
            .progress((view.frames > 0).then_some((self.cursor as f64 / frames) as f32))
            .colors(cx.theme().foreground.opacity(0.72), c.led_amber)
            .size_full();
        let entity = cx.entity();
        let on_move = cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.drag_to(ev.position.x, cx));
        let mut plot = div().relative().flex_1().min_h_0().w_full().child(
            canvas(
                move |bounds, _, cx| entity.update(cx, |this, _| this.bounds = bounds),
                move |bounds, (), window, _| {
                    // Continue selecting when the pointer leaves the plot.
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                        if phase.capture() && ev.dragging() {
                            on_move(ev, window, cx);
                        }
                    });
                    for i in 0..=32 {
                        let x = bounds.left() + bounds.size.width * (i as f32 / 32.);
                        let height = if i % 4 == 0 { bounds.size.height } else { px(7.) };
                        let tick = Bounds::new(point(x, bounds.top()), size(px(1.), height));
                        window.paint_quad(fill(tick, c.module_line));
                    }
                    let mid = point(bounds.left(), bounds.center().y);
                    window.paint_quad(fill(Bounds::new(mid, size(bounds.size.width, px(1.))), c.module_line));
                },
            )
            .absolute()
            .size_full(),
        );
        if let Some(range) = &self.selection {
            let left = view.x(range.start).max(0.);
            let right = view.x(range.end).min(1.);
            if left < right {
                plot = plot.child(
                    div()
                        .absolute()
                        .left(relative(left as f32))
                        .w(relative((right - left) as f32))
                        .h_full()
                        .bg(c.led_green.opacity(0.18))
                        .border_t_2()
                        .border_b_2()
                        .border_color(c.led_green),
                );
            }
        }
        plot = plot.child(wave);
        if let Some(range) = &self.selection {
            for x in [view.x(range.start), view.x(range.end)] {
                if (0.0..=1.0).contains(&x) {
                    plot = plot.child(handle(x as f32, c.led_green));
                }
            }
        }
        let cursor = view.x(self.cursor);
        if view.frames > 0 && (0.0..=1.0).contains(&cursor) {
            plot = plot.child(
                div().absolute().left(relative(cursor as f32)).top_0().child(
                    div()
                        .relative()
                        .left(px(-5.))
                        .w(px(10.))
                        .h(px(7.))
                        .rounded_b_sm()
                        .bg(c.led_amber),
                ),
            );
        }

        v_flex()
            .id("edit-waveform")
            .size_full()
            .min_h_0()
            .rounded(px(6.))
            .border_1()
            .border_color(c.module_line)
            .bg(c.canvas)
            .px(px(12.))
            .py(px(10.))
            .gap(px(6.))
            .cursor_crosshair()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_up))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_pinch(cx.listener(Self::on_pinch))
            .child(ruler)
            .child(plot)
    }
}

#[cfg(test)]
mod tests {
    use super::{Drag, RATE, Viewport, px};

    #[test]
    fn zoom_preserves_anchor_pan_clamps_and_reset_fits_the_take() {
        let mut view = Viewport::new(480_000);
        view.zoom(4., 120_000., 0.25);
        assert_eq!(view.frame(0.25), 120_000);
        view.move_to(-100.);
        assert_eq!(view.frame(0.), 0);
        view.move_to(1_000_000.);
        assert_eq!(view.frame(0.), 360_000);
        assert_eq!(view.frame(1.), view.frames);
        view.zoom(0., 400_000., 0.5);
        assert_eq!(view.frame(0.), 0);
        assert_eq!(view.frame(1.), view.frames);
    }

    #[test]
    fn drag_in_either_direction_clamps_to_visible_frame_boundaries() {
        let mut view = Viewport::new(4_000);
        view.zoom(2., 2_000., 0.5);
        let mut drag = Drag::begin(view, None, px(50.), px(100.));
        drag.update(view, px(51.), px(100.));
        assert!(!drag.moved);
        assert_eq!(drag.update(view, px(-10.), px(100.)), 1_000..2_000);
        assert!(drag.moved);
        assert_eq!(drag.update(view, px(120.), px(100.)), 2_000..3_000);
    }

    #[test]
    fn handle_drag_preserves_grab_offset_and_can_cross_the_opposite_edge() {
        let view = Viewport::new(1_000);
        let mut left = Drag::begin(view, Some(&(200..600)), px(23.), px(100.));
        assert_eq!(left.update(view, px(43.), px(100.)), 400..600);
        assert_eq!(left.update(view, px(73.), px(100.)), 600..700);
        let mut right = Drag::begin(view, Some(&(200..600)), px(58.), px(100.));
        assert_eq!(right.update(view, px(88.), px(100.)), 200..900);
    }

    #[test]
    fn fractional_pan_keeps_rounded_endpoints_visible_without_grabbing_hidden_handles() {
        let mut view = Viewport::new(1_001);
        view.zoom(2., 200.25, 0.);
        assert!(view.x(view.frame(0.)).abs() < f64::EPSILON);
        assert!((view.x(view.frame(1.)) - 1.).abs() < f64::EPSILON);
        let mut drag = Drag::begin(view, Some(&(199..500)), px(0.), px(100.));
        assert_eq!(drag.update(view, px(100.), px(100.)), 200..701);
    }

    #[test]
    fn ruler_uses_output_time_at_subsecond_precision() {
        let mut view = Viewport::new(120 * RATE);
        assert_eq!(view.ruler_label(1.), "2:00");
        view.zoom(120., (60 * RATE) as f64, 0.);
        assert_eq!(view.ruler_label(0.125), "1:00.125");
    }
}
