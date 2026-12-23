//! Shapes as outlines (point lists). Everything, even ellipses and hearts, becomes
//! a polygon, so one rasterizer draws them all.

use serde::{Deserialize, Serialize};

use std::f32::consts::{PI, TAU};

/// A straight piece of a line, from one point to another.
pub type Segment = ((f32, f32), (f32, f32));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ShapeKind {
    #[default]
    Line,
    /// A line with a head at the end.
    LineArrow,
    Rectangle,
    RoundedRectangle,
    Ellipse,
    Triangle,
    RightTriangle,
    Diamond,
    Pentagon,
    Hexagon,
    Arrow,
    Star,
    Heart,
}

impl ShapeKind {
    pub const ALL: [ShapeKind; 13] = [
        ShapeKind::Line,
        ShapeKind::LineArrow,
        ShapeKind::Rectangle,
        ShapeKind::RoundedRectangle,
        ShapeKind::Ellipse,
        ShapeKind::Triangle,
        ShapeKind::RightTriangle,
        ShapeKind::Diamond,
        ShapeKind::Pentagon,
        ShapeKind::Hexagon,
        ShapeKind::Arrow,
        ShapeKind::Star,
        ShapeKind::Heart,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ShapeKind::Line => "Line",
            ShapeKind::LineArrow => "Arrow",
            ShapeKind::Rectangle => "Rectangle",
            ShapeKind::RoundedRectangle => "Rounded rectangle",
            ShapeKind::Ellipse => "Oval",
            ShapeKind::Triangle => "Triangle",
            ShapeKind::RightTriangle => "Right triangle",
            ShapeKind::Diamond => "Diamond",
            ShapeKind::Pentagon => "Pentagon",
            ShapeKind::Hexagon => "Hexagon",
            ShapeKind::Arrow => "Block arrow",
            ShapeKind::Star => "Star",
            ShapeKind::Heart => "Heart",
        }
    }

    /// Lines are open paths; everything else is closed.
    pub fn is_closed(self) -> bool {
        !matches!(self, ShapeKind::Line | ShapeKind::LineArrow)
    }
}

/// How a closed shape is painted: outline with colour 1, fill with colour 2, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ShapeStyle {
    #[default]
    Outline,
    Fill,
    Both,
}

impl ShapeStyle {
    pub fn label(self) -> &'static str {
        match self {
            ShapeStyle::Outline => "Outline",
            ShapeStyle::Fill => "Fill",
            ShapeStyle::Both => "Outline + fill",
        }
    }
}

/// The outline of `kind` dragged from `a` to `b`. With `constrain` (Shift held),
/// the box is square and lines snap to 45°.
pub fn outline(kind: ShapeKind, a: (f32, f32), b: (f32, f32), constrain: bool) -> Vec<(f32, f32)> {
    let b = if constrain {
        constrained(kind, a, b)
    } else {
        b
    };
    if !kind.is_closed() {
        return vec![a, b];
    }
    let (x0, y0) = (a.0.min(b.0), a.1.min(b.1));
    let (w, h) = ((b.0 - a.0).abs(), (b.1 - a.1).abs());
    let (cx, cy) = (x0 + w / 2.0, y0 + h / 2.0);
    // Unit-box points scaled into the drag box.
    let fit = |pts: &[(f32, f32)]| -> Vec<(f32, f32)> {
        pts.iter().map(|&(u, v)| (x0 + u * w, y0 + v * h)).collect()
    };
    let regular = |n: u32, start: f32| -> Vec<(f32, f32)> {
        (0..n)
            .map(|i| {
                let t = start + TAU * i as f32 / n as f32;
                (cx + w / 2.0 * t.cos(), cy + h / 2.0 * t.sin())
            })
            .collect()
    };
    match kind {
        ShapeKind::Line | ShapeKind::LineArrow => vec![a, b],
        ShapeKind::Rectangle => fit(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        ShapeKind::RoundedRectangle => rounded_rect(x0, y0, w, h),
        ShapeKind::Ellipse => {
            let n = (((w + h) * 0.75) as u32).clamp(24, 360);
            regular(n, 0.0)
        }
        ShapeKind::Triangle => fit(&[(0.5, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        ShapeKind::RightTriangle => fit(&[(0.0, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        ShapeKind::Diamond => fit(&[(0.5, 0.0), (1.0, 0.5), (0.5, 1.0), (0.0, 0.5)]),
        ShapeKind::Pentagon => regular(5, -PI / 2.0),
        ShapeKind::Hexagon => regular(6, 0.0),
        ShapeKind::Arrow => fit(&[
            (0.0, 0.3),
            (0.6, 0.3),
            (0.6, 0.0),
            (1.0, 0.5),
            (0.6, 1.0),
            (0.6, 0.7),
            (0.0, 0.7),
        ]),
        ShapeKind::Star => (0..10)
            .map(|i| {
                let t = -PI / 2.0 + PI * i as f32 / 5.0;
                let r = if i % 2 == 0 { 1.0 } else { 0.4 };
                (cx + w / 2.0 * r * t.cos(), cy + h / 2.0 * r * t.sin())
            })
            .collect(),
        ShapeKind::Heart => heart(x0, y0, w, h),
    }
}

/// Cuts a line through `path` into dashes, in proportion to its `thickness`. They are
/// stretched a little so that lines end with a whole dash and closed shapes have no seam.
/// A dash around a corner comes in several pieces.
pub fn dashes(path: &[(f32, f32)], closed: bool, thickness: f32) -> Vec<Segment> {
    const MOST: f32 = 10_000.0;
    let next = path.iter().skip(1).chain(path.first().filter(|_| closed));
    let sides: Vec<Segment> = path.iter().zip(next).map(|(&a, &b)| (a, b)).collect();
    let length = |(a, b): Segment| ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
    let total: f32 = sides.iter().map(|&s| length(s)).sum();
    if !total.is_finite() {
        return Vec::new();
    }
    // Round ends make every dash longer, and every gap shorter, by the thickness.
    let (dash, gap) = (thickness * 2.0 + 2.0, thickness * 2.5 + 2.0);
    let last_gap = if closed { 0.0 } else { gap };
    let count = ((total + last_gap) / (dash + gap)).round().clamp(1.0, MOST);
    let stretch = total / (count * (dash + gap) - last_gap);
    if stretch <= 0.0 {
        return sides;
    }
    let (dash, period) = (dash * stretch, (dash + gap) * stretch);
    let mut out = Vec::new();
    let mut from = 0.0; // how far along the path this side starts
    for side in sides {
        let ((a, b), len) = (side, length(side));
        let at = |d: f32| {
            let t = (d - from) / len;
            (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
        };
        let to = from + len;
        let first = (from / period).floor() as u32;
        for i in first..count as u32 {
            let start = i as f32 * period;
            if start >= to {
                break;
            }
            let (s, e) = (start.max(from), (start + dash).min(to));
            if e > s {
                out.push((at(s), at(e)));
            }
        }
        from = to;
    }
    out
}

/// The head of an arrow from `a` to `b`, in proportion to its line, and where the line
/// ends inside it.
pub fn arrow_head(a: (f32, f32), b: (f32, f32), thickness: f32) -> ([(f32, f32); 3], (f32, f32)) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = (dx * dx + dy * dy).sqrt();
    if length < 1e-3 {
        return ([b; 3], b);
    }
    let (ux, uy) = (dx / length, dy / length);
    let head = (thickness * 3.0 + 6.0).min(length);
    let half = head * 0.45;
    let (x, y) = (b.0 - ux * head, b.1 - uy * head);
    let points = [
        b,
        (x - uy * half, y + ux * half),
        (x + uy * half, y - ux * half),
    ];
    (points, (b.0 - ux * head * 0.9, b.1 - uy * head * 0.9))
}

fn constrained(kind: ShapeKind, a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    if !kind.is_closed() {
        // Snap to the nearest multiple of 45°.
        let len = (dx * dx + dy * dy).sqrt();
        let angle = (dy.atan2(dx) / (PI / 4.0)).round() * (PI / 4.0);
        return (a.0 + len * angle.cos(), a.1 + len * angle.sin());
    }
    let side = dx.abs().max(dy.abs());
    (a.0 + side.copysign(dx), a.1 + side.copysign(dy))
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32) -> Vec<(f32, f32)> {
    let r = (w.min(h) * 0.18).max(0.0);
    let corners = [
        (x + w - r, y + r, -PI / 2.0),
        (x + w - r, y + h - r, 0.0),
        (x + r, y + h - r, PI / 2.0),
        (x + r, y + r, PI),
    ];
    let mut pts = Vec::with_capacity(4 * 9);
    for (cx, cy, start) in corners {
        for i in 0..=8 {
            let t = start + PI / 2.0 * i as f32 / 8.0;
            pts.push((cx + r * t.cos(), cy + r * t.sin()));
        }
    }
    pts
}

fn heart(x: f32, y: f32, w: f32, h: f32) -> Vec<(f32, f32)> {
    // The classic parametric heart, normalised into the box.
    let raw: Vec<(f32, f32)> = (0..120)
        .map(|i| {
            let t = TAU * i as f32 / 120.0;
            let hx = 16.0 * t.sin().powi(3);
            let hy =
                13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
            (hx, -hy)
        })
        .collect();
    let (mut minx, mut miny, mut maxx, mut maxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for &(px, py) in &raw {
        minx = minx.min(px);
        miny = miny.min(py);
        maxx = maxx.max(px);
        maxy = maxy.max(py);
    }
    let (sw, sh) = (
        (maxx - minx).max(f32::EPSILON),
        (maxy - miny).max(f32::EPSILON),
    );
    raw.iter()
        .map(|&(px, py)| (x + (px - minx) / sw * w, y + (py - miny) / sh * h))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shape_stays_inside_its_box() {
        for kind in ShapeKind::ALL {
            let pts = outline(kind, (10.0, 20.0), (110.0, 70.0), false);
            assert!(pts.len() >= 2, "{kind:?}");
            for &(x, y) in &pts {
                assert!(
                    (9.9..=110.1).contains(&x) && (19.9..=70.1).contains(&y),
                    "{kind:?} {x},{y}"
                );
            }
        }
    }

    #[test]
    fn shift_makes_squares_and_45_degree_lines() {
        let sq = outline(ShapeKind::Rectangle, (0.0, 0.0), (50.0, 20.0), true);
        assert!(sq.contains(&(50.0, 50.0)));
        let line = outline(ShapeKind::Line, (0.0, 0.0), (10.0, 9.0), true);
        let end = line[1];
        assert!((end.0 - end.1).abs() < 1e-3);
    }

    #[test]
    fn zero_size_drags_do_not_produce_nan() {
        for kind in ShapeKind::ALL {
            for (x, y) in outline(kind, (5.0, 5.0), (5.0, 5.0), true) {
                assert!(x.is_finite() && y.is_finite(), "{kind:?}");
            }
        }
    }
}
