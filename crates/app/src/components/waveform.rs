//! Waveform overview of a recording with the playback position.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::StyledExt;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

type OnSeek = Rc<dyn Fn(f32, &mut Window, &mut App)>;

/// Min/max columns of `peaks`, the played part in `played_color`. Clicking
/// seeks: `on_seek` receives the position as a fraction 0..1. The size is
/// set by the caller.
#[derive(IntoElement)]
pub struct Waveform {
    id: ElementId,
    peaks: Arc<Vec<(f32, f32)>>,
    viewport: (f32, f32),
    progress: Option<f32>,
    color: Hsla,
    played_color: Hsla,
    on_seek: Option<OnSeek>,
    style: StyleRefinement,
}

impl Waveform {
    pub fn new(id: impl Into<ElementId>, peaks: Arc<Vec<(f32, f32)>>) -> Self {
        Self {
            id: id.into(),
            peaks,
            viewport: (0.0, 1.0),
            progress: None,
            color: white(),
            played_color: white(),
            on_seek: None,
            style: StyleRefinement::default(),
        }
    }

    /// Played fraction 0..1, or `None` when not playing.
    pub fn progress(mut self, progress: Option<f32>) -> Self {
        self.progress = progress;
        self
    }

    pub fn colors(mut self, color: Hsla, played: Hsla) -> Self {
        self.color = color;
        self.played_color = played;
        self
    }

    /// Show a subrange of the take. Progress and seeks still use the full duration.
    pub fn viewport(mut self, start: f32, end: f32) -> Self {
        if start >= 0.0 && end <= 1.0 && start < end {
            self.viewport = (start, end);
        }
        self
    }

    pub fn on_seek(mut self, f: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_seek = Some(Rc::new(f));
        self
    }
}

impl Styled for Waveform {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Waveform {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        // Bounds from the last paint, for mapping clicks to positions.
        let bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
        let bounds_paint = bounds_cell.clone();
        let Self {
            id,
            peaks,
            viewport: (start, end),
            progress,
            color,
            played_color,
            on_seek,
            style,
        } = self;
        div()
            .id(id)
            .refine_style(&style)
            .when_some(on_seek, |d, f| {
                d.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                        let Some(b) = bounds_cell.get() else { return };
                        let frac = (f32::from(ev.position.x - b.origin.x) / f32::from(b.size.width)).clamp(0.0, 1.0);
                        f(start + frac * (end - start), window, cx);
                    })
            })
            .child(
                canvas(
                    move |bounds, _, _| {
                        bounds_paint.set(Some(bounds));
                        bounds
                    },
                    move |_, bounds, window, _| {
                        let position = progress.map(|p| (p - start) / (end - start));
                        paint(&peaks, (start, end), position, color, played_color, bounds, window);
                    },
                )
                .size_full(),
            )
    }
}

#[expect(
    clippy::many_single_char_names,
    reason = "x, w and h of the drawing, a and b of a peak"
)]
fn paint(
    peaks: &[(f32, f32)],
    viewport: (f32, f32),
    progress: Option<f32>,
    color: Hsla,
    played_color: Hsla,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height);
    let mid = f32::from(bounds.origin.y) + h / 2.0;
    let cols = (w / 2.0) as usize;
    if peaks.is_empty() {
        window.paint_quad(fill(Bounds::new(point(bounds.origin.x, px(mid)), size(bounds.size.width, px(1.))), color));
    } else {
        // Keep partial peaks at the edges proportional when zoomed in.
        let (start, end) = viewport;
        let index = |col: usize| {
            let fraction = start + (end - start) * (col as f32 / cols as f32);
            (fraction * peaks.len() as f32) as usize
        };
        for c in 0..cols {
            let a = index(c).min(peaks.len() - 1);
            let b = index(c + 1).max(a + 1).min(peaks.len());
            let (lo, hi) = peaks[a..b]
                .iter()
                .fold((0.0f32, 0.0f32), |acc, p| (acc.0.min(p.0), acc.1.max(p.1)));
            let top = mid - hi.min(1.0) * h / 2.0;
            let bottom = mid - lo.max(-1.0) * h / 2.0;
            let x = f32::from(bounds.origin.x) + c as f32 * 2.0;
            let played = progress.is_some_and(|p| (c as f32 / cols as f32) < p);
            window.paint_quad(fill(
                Bounds::new(point(px(x), px(top)), size(px(1.5), px((bottom - top).max(1.0)))),
                if played { played_color } else { color },
            ));
        }
    }
    if let Some(p) = progress.filter(|p| (0.0..=1.0).contains(p)) {
        let x = f32::from(bounds.origin.x) + (p * w).min(w - 1.5);
        window.paint_quad(fill(
            Bounds::new(point(px(x), bounds.origin.y), size(px(1.5), bounds.size.height)),
            played_color,
        ));
    }
}
