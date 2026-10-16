//! Shapes of the connections between modules, for drawing and hit testing.

use ar_library::WireStyle;
use gpui_kit::*;

/// Corner radius of `Rounded` wires.
const RADIUS: f32 = 14.0;
/// How far a right-angled wire runs out of a port before it turns, when it
/// has to go back to the left.
const STUB: f32 = 20.0;
/// Points sampled per curved section, for hit testing.
const STEPS: usize = 24;

type P = Point<Pixels>;

fn p(x: f32, y: f32) -> P {
    point(px(x), px(y))
}

fn xy(q: P) -> (f32, f32) {
    (f32::from(q.x), f32::from(q.y))
}

/// A wire from an output port `a` to an input port `b`.
pub struct Wire {
    style: WireStyle,
    a: P,
    b: P,
    /// The wire as a polyline.
    samples: Vec<P>,
}

impl Wire {
    pub fn new(style: WireStyle, a: P, b: P) -> Self {
        let samples = match style {
            WireStyle::Curved => {
                let c = curve_controls(a, b);
                (0..=STEPS).map(|i| bezier(c, i as f32 / STEPS as f32)).collect()
            }
            WireStyle::Straight => vec![a, b],
            WireStyle::Angled => corners(a, b),
            WireStyle::Rounded => rounded_samples(&corners(a, b)),
        };
        Self { style, a, b, samples }
    }

    pub fn paint(&self, width: Pixels, color: Hsla, dashed: bool, window: &mut Window) {
        let mut path = PathBuilder::stroke(width);
        if dashed {
            path = path.dash_array(&[px(6.), px(4.)]);
        }
        path.move_to(self.a);
        match self.style {
            WireStyle::Curved => {
                let c = curve_controls(self.a, self.b);
                path.cubic_bezier_to(self.b, c[1], c[2]);
            }
            WireStyle::Straight => path.line_to(self.b),
            WireStyle::Angled => {
                for q in corners(self.a, self.b).into_iter().skip(1) {
                    path.line_to(q);
                }
            }
            WireStyle::Rounded => {
                let pts = corners(self.a, self.b);
                for w in pts.windows(3) {
                    let (p1, c, p2) = corner(w[0], w[1], w[2]);
                    path.line_to(p1);
                    path.curve_to(p2, c);
                }
                path.line_to(self.b);
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }

    /// Shortest distance from `q` to the wire, in pixels.
    pub fn distance_to(&self, q: P) -> f32 {
        let (qx, qy) = xy(q);
        self.samples
            .windows(2)
            .map(|w| {
                let ((x0, y0), (x1, y1)) = (xy(w[0]), xy(w[1]));
                let (dx, dy) = (x1 - x0, y1 - y0);
                let len2 = dx * dx + dy * dy;
                let t = if len2 > 0.0 {
                    (((qx - x0) * dx + (qy - y0) * dy) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (ex, ey) = (x0 + t * dx - qx, y0 + t * dy - qy);
                (ex * ex + ey * ey).sqrt()
            })
            .fold(f32::INFINITY, f32::min)
    }
}

fn curve_controls(a: P, b: P) -> [P; 4] {
    let dx = px((f32::from(b.x - a.x).abs() / 2.0).max(40.0));
    [a, point(a.x + dx, a.y), point(b.x - dx, b.y), b]
}

#[expect(clippy::many_single_char_names, reason = "the usual names of the Bézier formula")]
fn bezier(c: [P; 4], t: f32) -> P {
    let u = 1.0 - t;
    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    let x = c.iter().zip(w).map(|(q, w)| f32::from(q.x) * w).sum::<f32>();
    let y = c.iter().zip(w).map(|(q, w)| f32::from(q.y) * w).sum::<f32>();
    p(x, y)
}

/// Vertices of a right-angled route: across at the midpoint when `b` is to
/// the right, otherwise out of the port, round between the modules and in.
fn corners(a: P, b: P) -> Vec<P> {
    let ((ax, ay), (bx, by)) = (xy(a), xy(b));
    let pts = if bx - ax >= 2.0 * STUB {
        let mid = f32::midpoint(ax, bx);
        vec![a, p(mid, ay), p(mid, by), b]
    } else {
        let (x1, x2, ym) = (ax + STUB, bx - STUB, f32::midpoint(ay, by));
        vec![a, p(x1, ay), p(x1, ym), p(x2, ym), p(x2, by), b]
    };
    // Aligned ports give zero-length segments; drop their duplicate points.
    let mut out: Vec<P> = Vec::with_capacity(pts.len());
    for q in pts {
        if out.last().is_none_or(|l| (f32::from(l.x - q.x)).abs() + (f32::from(l.y - q.y)).abs() > 0.01) {
            out.push(q);
        }
    }
    out
}

/// Where the rounded corner at `c` starts and ends, with `c` as control point.
fn corner(prev: P, c: P, next: P) -> (P, P, P) {
    let ((px0, py0), (cx, cy), (nx, ny)) = (xy(prev), xy(c), xy(next));
    let (l1, l2) = (((cx - px0).hypot(cy - py0)), ((nx - cx).hypot(ny - cy)));
    let r = RADIUS.min(l1 / 2.0).min(l2 / 2.0);
    let (d1x, d1y) = if l1 > 0.0 { ((cx - px0) / l1, (cy - py0) / l1) } else { (0.0, 0.0) };
    let (d2x, d2y) = if l2 > 0.0 { ((nx - cx) / l2, (ny - cy) / l2) } else { (0.0, 0.0) };
    (p(cx - d1x * r, cy - d1y * r), c, p(cx + d2x * r, cy + d2y * r))
}

/// The polyline of a rounded route, with each corner sampled as a curve.
fn rounded_samples(pts: &[P]) -> Vec<P> {
    let mut out = vec![pts[0]];
    for w in pts.windows(3) {
        let (p1, c, p2) = corner(w[0], w[1], w[2]);
        out.push(p1);
        let ((x1, y1), (cx, cy), (x2, y2)) = (xy(p1), xy(c), xy(p2));
        for i in 1..=6 {
            let t = i as f32 / 6.0;
            let u = 1.0 - t;
            out.push(p(
                u * u * x1 + 2.0 * u * t * cx + t * t * x2,
                u * u * y1 + 2.0 * u * t * cy + t * t * y2,
            ));
        }
    }
    out.push(*pts.last().expect("route has points"));
    out
}
