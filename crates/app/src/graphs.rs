//! Response graphs of the Compressor, Limiter and 5-Band EQ: the transfer
//! curve with the live operating point and gain reduction, and the EQ's
//! frequency response. They are drawn as a dark display in both themes,
//! like the tape counter, and follow the parameters as they change.

use ar_graph::{BlockKind, CompressorParams, Eq5Params, LimiterParams};
use gpui_kit::component::{ActiveTheme, StyledExt};
use gpui_kit::*;

use crate::live::BlockLiveView;
use crate::theme::{self, Console};

/// Level range of the transfer graphs.
const DB_MIN: f32 = -60.0;
/// Gain range of the EQ graph, either way.
const EQ_RANGE: f32 = 24.0;
const F_MIN: f32 = 20.0;
const F_MAX: f32 = 20_000.0;
/// Gain reduction at the bottom of the reduction bar.
const REDUCTION_MAX: f32 = 24.0;

pub fn has_graph(kind: &BlockKind) -> bool {
    matches!(kind, BlockKind::Compressor(_) | BlockKind::Limiter(_) | BlockKind::Eq5(_))
}

/// Output level of the Compressor's static curve for an input level (dB).
fn compressor_out(p: &CompressorParams, x: f32) -> f32 {
    let t = p.threshold_db.clamp(-60.0, 0.0);
    let ratio = p.ratio.clamp(1.0, 20.0);
    let below = if x > t { t + (x - t) / ratio } else { x };
    below + p.makeup_db.clamp(0.0, 24.0)
}

/// The Limiter raises by Ceiling minus Threshold and never passes the
/// Ceiling.
fn limiter_out(p: &LimiterParams, x: f32) -> f32 {
    let ceiling = p.ceiling_db.clamp(-12.0, 0.0);
    (x + ceiling - p.threshold_db.clamp(-30.0, 0.0)).min(ceiling)
}

fn lin_db(v: f32) -> f32 {
    20.0 * v.max(1e-6).log10()
}

enum Plot {
    Transfer {
        curve: Vec<(f32, f32)>,
        threshold: f32,
        /// Current input and output level.
        live: Option<(f32, f32)>,
        reduction: Option<f32>,
    },
    Eq {
        curve: Vec<(f32, f32)>,
        bands: Vec<(f32, f32)>,
    },
}

/// Graph of a module's response; its size is set by the caller.
#[derive(IntoElement)]
pub struct ResponseGraph {
    plot: Plot,
    labels: bool,
    style: StyleRefinement,
}

impl ResponseGraph {
    /// `None` for modules without a graph. `live` adds the operating point
    /// while the session runs.
    pub fn new(kind: &BlockKind, live: Option<&BlockLiveView>) -> Option<Self> {
        let steps = (0..=120).map(|i| DB_MIN + i as f32 * (-DB_MIN / 120.0));
        let plot = match kind {
            BlockKind::Compressor(p) => Plot::Transfer {
                curve: steps.map(|x| (x, compressor_out(p, x))).collect(),
                threshold: p.threshold_db,
                live: live.filter(|l| l.dyn_level > 1e-4).map(|l| {
                    let x = lin_db(l.dyn_level);
                    (x, x - l.reduction_db + p.makeup_db)
                }),
                reduction: live.map(|l| l.reduction_db),
            },
            BlockKind::Limiter(p) => Plot::Transfer {
                curve: steps.map(|x| (x, limiter_out(p, x))).collect(),
                threshold: p.threshold_db,
                live: live.filter(|l| l.dyn_level > 1e-4).map(|l| {
                    let x = lin_db(l.dyn_level);
                    let gain = p.ceiling_db - p.threshold_db;
                    (x, (x + gain - l.reduction_db).min(p.ceiling_db))
                }),
                reduction: live.map(|l| l.reduction_db),
            },
            BlockKind::Eq5(p) => eq_plot(p),
            _ => return None,
        };
        Some(Self {
            plot,
            labels: false,
            style: StyleRefinement::default(),
        })
    }

    /// Axis values along the edges, for the larger graphs.
    pub fn labels(mut self, on: bool) -> Self {
        self.labels = on;
        self
    }
}

fn eq_plot(p: &Eq5Params) -> Plot {
    let freqs: Vec<f32> = (0..=160)
        .map(|i| F_MIN * (F_MAX / F_MIN).powf(i as f32 / 160.0))
        .collect();
    let gains = ar_dsp::response_db(p, &freqs);
    Plot::Eq {
        curve: freqs.into_iter().zip(gains).collect(),
        bands: p.bands.iter().map(|b| (b.freq_hz, b.gain_db)).collect(),
    }
}

impl Styled for ResponseGraph {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// A label at fractions of the graph's width and height.
fn label(text: impl Into<SharedString>, x: f32, y: f32, mono: &SharedString) -> Div {
    div()
        .absolute()
        .left(relative(x))
        .top(relative(y))
        .font_family(mono.clone())
        .text_size(px(9.))
        .line_height(px(10.))
        .text_color(white().opacity(0.4))
        .child(text.into())
}

impl RenderOnce for ResponseGraph {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = theme::console(cx);
        let mono = cx.theme().mono_font_family.clone();
        let labels: Vec<Div> = if self.labels {
            match &self.plot {
                Plot::Transfer { .. } => (1..6)
                    .flat_map(|i| {
                        let db = -(i as f32) * 10.0;
                        let f = (db - DB_MIN) / -DB_MIN;
                        [
                            label(format!("{db:.0}"), 0.012, 1.0 - f - 0.03, &mono),
                            label(format!("{db:.0}"), f - 0.03, 0.93, &mono),
                        ]
                    })
                    .collect(),
                Plot::Eq { .. } => {
                    let mut v: Vec<Div> = [(100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")]
                        .into_iter()
                        .map(|(f, t)| label(t, freq_x(f) + 0.01, 0.93, &mono))
                        .collect();
                    v.extend([(12.0, "+12"), (0.0, "0"), (-12.0, "-12")].into_iter().map(|(g, t)| {
                        label(t, 0.012, eq_y(g) - 0.035, &mono)
                    }));
                    v
                }
            }
        } else {
            Vec::new()
        };
        let plot = self.plot;
        div()
            .relative()
            .w_full()
            .rounded(px(6.))
            .overflow_hidden()
            .bg(c.counter_bg)
            .border_1()
            .border_color(black())
            .refine_style(&self.style)
            .child(
                canvas(|_, _, _| {}, move |bounds, (), window, _| paint(&plot, bounds, &c, window))
                    .size_full(),
            )
            .children(labels)
    }
}

fn freq_x(f: f32) -> f32 {
    (f / F_MIN).log10() / (F_MAX / F_MIN).log10()
}

fn eq_y(gain: f32) -> f32 {
    0.5 - gain.clamp(-EQ_RANGE, EQ_RANGE) / EQ_RANGE / 2.0
}

fn paint(plot: &Plot, bounds: Bounds<Pixels>, c: &Console, window: &mut Window) {
    let (x0, y0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    // Fractions of the area to window coordinates.
    let at = |fx: f32, fy: f32| point(px(x0 + fx * w), px(y0 + fy * h));
    let grid = white().opacity(0.07);
    let strong = white().opacity(0.16);
    let vline = |fx: f32, color: Hsla, window: &mut Window| {
        window.paint_quad(fill(Bounds::new(at(fx, 0.0), size(px(1.), px(h))), color));
    };
    let hline = |fy: f32, color: Hsla, window: &mut Window| {
        window.paint_quad(fill(Bounds::new(at(0.0, fy), size(px(w), px(1.))), color));
    };
    let stroke = |points: &[Point<Pixels>], width: f32, color: Hsla, dashed: bool, window: &mut Window| {
        if points.len() < 2 {
            return;
        }
        let mut path = PathBuilder::stroke(px(width));
        if dashed {
            path = path.dash_array(&[px(3.), px(3.)]);
        }
        path.move_to(points[0]);
        for q in &points[1..] {
            path.line_to(*q);
        }
        if let Ok(p) = path.build() {
            window.paint_path(p, color);
        }
    };
    let dot = |q: Point<Pixels>, r: f32, color: Hsla, window: &mut Window| {
        window.paint_quad(
            fill(Bounds::new(point(q.x - px(r), q.y - px(r)), size(px(2. * r), px(2. * r))), color)
                .corner_radii(px(r)),
        );
    };
    match plot {
        Plot::Transfer { curve, threshold, live, reduction } => {
            let fx = |db: f32| ((db - DB_MIN) / -DB_MIN).clamp(0.0, 1.0);
            let fy = |db: f32| 1.0 - ((db - DB_MIN) / -DB_MIN).clamp(0.0, 1.0);
            for i in 1..6 {
                let f = i as f32 / 6.0;
                vline(f, grid, window);
                hline(f, grid, window);
            }
            stroke(&[at(0.0, 1.0), at(1.0, 0.0)], 1.0, strong, false, window);
            stroke(&[at(fx(*threshold), 0.0), at(fx(*threshold), 1.0)], 1.0, c.led_amber.opacity(0.35), true, window);
            let points: Vec<_> = curve.iter().map(|(x, y)| at(fx(*x), fy(*y))).collect();
            stroke(&points, 2.0, c.led_amber, false, window);
            if let Some((x, y)) = live {
                let q = at(fx(*x), fy(*y));
                dot(q, 7.0, c.led_green.opacity(0.25), window);
                dot(q, 3.5, c.led_green, window);
            }
            if let Some(r) = reduction {
                // Gain reduction hangs from the top right corner.
                let bar_w = (w * 0.025).clamp(3.0, 6.0);
                let x = x0 + w - bar_w - 4.0;
                window.paint_quad(fill(
                    Bounds::new(point(px(x), px(y0 + 4.0)), size(px(bar_w), px(h - 8.0))),
                    white().opacity(0.06),
                ));
                let len = (r / REDUCTION_MAX).clamp(0.0, 1.0) * (h - 8.0);
                window.paint_quad(fill(
                    Bounds::new(point(px(x), px(y0 + 4.0)), size(px(bar_w), px(len))),
                    if *r > 12.0 { c.led_red } else { c.led_amber },
                ));
            }
        }
        Plot::Eq { curve, bands } => {
            for f in [50.0, 200.0, 500.0, 2000.0, 5000.0] {
                vline(freq_x(f), grid, window);
            }
            for f in [100.0, 1000.0, 10_000.0] {
                vline(freq_x(f), strong.opacity(0.6), window);
            }
            for g in [-18.0, -12.0, -6.0, 6.0, 12.0, 18.0] {
                hline(eq_y(g), grid, window);
            }
            hline(eq_y(0.0), strong, window);
            let points: Vec<_> = curve.iter().map(|(f, g)| at(freq_x(*f), eq_y(*g))).collect();
            // Area between the curve and 0 dB.
            let mut area = PathBuilder::fill();
            area.move_to(at(0.0, eq_y(0.0)));
            for q in &points {
                area.line_to(*q);
            }
            area.line_to(at(1.0, eq_y(0.0)));
            area.close();
            if let Ok(p) = area.build() {
                window.paint_path(p, c.led_amber.opacity(0.14));
            }
            stroke(&points, 2.0, c.led_amber, false, window);
            for (f, g) in bands {
                let q = at(freq_x(*f), eq_y(*g));
                let on = g.abs() > 0.01;
                dot(q, 4.5, if on { c.led_amber } else { white().opacity(0.45) }, window);
                dot(q, 2.5, c.counter_bg, window);
            }
        }
    }
}

/// Small graph shown inside an expanded module on the canvas.
pub fn preview(kind: &BlockKind, live: Option<&BlockLiveView>) -> Option<ResponseGraph> {
    ResponseGraph::new(kind, live).map(|g| g.labels(false))
}

/// Gain reduction readout for the inspector, while the session runs.
pub fn reduction_text(kind: &BlockKind, live: Option<&BlockLiveView>) -> Option<String> {
    matches!(kind, BlockKind::Compressor(_) | BlockKind::Limiter(_))
        .then_some(())
        .and(live)
        .map(|l| {
            if l.reduction_db < 0.05 {
                "0.0 dB".to_string()
            } else {
                format!("-{:.1} dB", l.reduction_db)
            }
        })
}
