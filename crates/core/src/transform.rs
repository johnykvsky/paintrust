//! Scaling and turning a floating piece. The box says where the piece goes; the
//! pixels are always made from the original ones, so trying sizes never adds blur.

use crate::canvas::{MAX_PIXELS, MAX_SIDE, Raster};
use crate::color::Rgba;
use crate::error::Result;
use crate::image_ops;

/// A box handle: which way it lies from the middle (-1, 0 or 1 on each axis).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    Scale(i8, i8),
    Rotate,
}

impl Handle {
    pub const SCALE: [Handle; 8] = [
        Handle::Scale(-1, -1),
        Handle::Scale(0, -1),
        Handle::Scale(1, -1),
        Handle::Scale(1, 0),
        Handle::Scale(1, 1),
        Handle::Scale(0, 1),
        Handle::Scale(-1, 1),
        Handle::Scale(-1, 0),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformBox {
    pub centre: (f64, f64),
    pub size: (u32, u32),
    /// Clockwise degrees, -180 to 180.
    pub angle: f64,
}

impl TransformBox {
    /// A box that isn't turned, with its top-left at (`x`, `y`).
    pub fn at(x: i64, y: i64, w: u32, h: u32) -> Self {
        Self {
            centre: (x as f64 + f64::from(w) / 2.0, y as f64 + f64::from(h) / 2.0),
            size: (w, h),
            angle: 0.0,
        }
    }

    fn turn(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let (sin, cos) = self.angle.to_radians().sin_cos();
        (x * cos - y * sin, x * sin + y * cos)
    }

    fn unturn(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let (sin, cos) = self.angle.to_radians().sin_cos();
        (x * cos + y * sin, y * cos - x * sin)
    }

    /// The point `dx`, `dy` half-sizes away from the middle: (1, 1) is a corner.
    pub fn point(&self, dx: f64, dy: f64) -> (f64, f64) {
        let (w, h) = (f64::from(self.size.0), f64::from(self.size.1));
        let (x, y) = self.turn((dx * w / 2.0, dy * h / 2.0));
        (self.centre.0 + x, self.centre.1 + y)
    }

    /// Whether a picture position is inside the box.
    pub fn holds(&self, p: (f32, f32)) -> bool {
        let away = (
            f64::from(p.0) - self.centre.0,
            f64::from(p.1) - self.centre.1,
        );
        let (x, y) = self.unturn(away);
        x.abs() * 2.0 <= f64::from(self.size.0) && y.abs() * 2.0 <= f64::from(self.size.1)
    }

    /// Dragging a scale handle from `from` to `to`; the opposite side stays put.
    pub fn scaled(&self, handle: (i8, i8), from: Point, to: Point, keep_ratio: bool) -> Self {
        let (hx, hy) = (f64::from(handle.0), f64::from(handle.1));
        let (dx, dy) = self.unturn((to.0 - from.0, to.1 - from.1));
        let (w0, h0) = (f64::from(self.size.0), f64::from(self.size.1));
        let (mut w, mut h) = ((w0 + hx * dx).max(1.0), (h0 + hy * dy).max(1.0));
        if keep_ratio && handle.0 != 0 && handle.1 != 0 {
            let scale = (w / w0).max(h / h0);
            (w, h) = (w0 * scale, h0 * scale);
        }
        let size = limit(w, h);
        let anchor = self.point(-hx, -hy);
        let (x, y) = self.turn((hx * f64::from(size.0) / 2.0, hy * f64::from(size.1) / 2.0));
        Self {
            centre: (anchor.0 + x, anchor.1 + y),
            size,
            ..*self
        }
    }

    /// Dragging the turn handle from `from` to `to`; `snap` stops every 15°.
    pub fn rotated(&self, from: Point, to: Point, snap: bool) -> Self {
        let direction = |p: Point| (p.1 - self.centre.1).atan2(p.0 - self.centre.0);
        let angle = self.angle + (direction(to) - direction(from)).to_degrees();
        let step = if snap { 15.0 } else { 0.1 };
        self.with_angle((angle / step).round() * step)
    }

    pub fn with_angle(self, angle: f64) -> Self {
        let angle = if angle.is_finite() { angle } else { 0.0 };
        Self {
            angle: (angle + 180.0).rem_euclid(360.0) - 180.0,
            ..self
        }
    }

    /// Another size, with the top-left corner staying put.
    pub fn with_size(self, w: u32, h: u32) -> Self {
        let size = limit(f64::from(w), f64::from(h));
        let corner = self.point(-1.0, -1.0);
        let (x, y) = self.turn((f64::from(size.0) / 2.0, f64::from(size.1) / 2.0));
        Self {
            centre: (corner.0 + x, corner.1 + y),
            size,
            ..self
        }
    }

    /// `source` drawn into this box: the pixels, and where their top-left goes.
    pub fn render(&self, source: &Raster, smooth: bool) -> Result<(Raster, (i64, i64))> {
        let (w, h) = self.size;
        let scaled = if (w, h) == (source.width(), source.height()) {
            source.clone()
        } else {
            image_ops::resize(source, w, h, smooth)?
        };
        if self.angle == 0.0 {
            let corner = self.point(-1.0, -1.0);
            return Ok((scaled, (corner.0.round() as i64, corner.1.round() as i64)));
        }
        let corners =
            [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|c| self.point(c.0, c.1));
        let low = |f: fn(&Point) -> f64| corners.iter().map(f).fold(f64::MAX, f64::min);
        let high = |f: fn(&Point) -> f64| corners.iter().map(f).fold(f64::MIN, f64::max);
        // A hair of tolerance, so quarter turns don't gain an empty row.
        let (x0, y0) = ((low(|c| c.0) + 1e-6).floor(), (low(|c| c.1) + 1e-6).floor());
        let (x1, y1) = ((high(|c| c.0) - 1e-6).ceil(), (high(|c| c.1) - 1e-6).ceil());
        let mut out = Raster::new((x1 - x0) as u32, (y1 - y0) as u32, Rgba::TRANSPARENT)?;
        let width = out.width() as usize;
        let rows = (out.height() as usize)
            .div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get()))
            .max(16);
        let step = self.unturn((1.0, 0.0));
        std::thread::scope(|scope| {
            for (part, chunk) in out.pixels_mut().chunks_mut(rows * width).enumerate() {
                let scaled = &scaled;
                scope.spawn(move || {
                    for (i, row) in chunk.chunks_mut(width).enumerate() {
                        let y = y0 + (part * rows + i) as f64 + 0.5;
                        let start = self.unturn((x0 + 0.5 - self.centre.0, y - self.centre.1));
                        for (j, p) in row.iter_mut().enumerate() {
                            let u = start.0 + step.0 * j as f64 + f64::from(w) / 2.0;
                            let v = start.1 + step.1 * j as f64 + f64::from(h) / 2.0;
                            *p = sample(scaled, u, v, smooth);
                        }
                    }
                });
            }
        });
        Ok((out, (x0 as i64, y0 as i64)))
    }
}

pub type Point = (f64, f64);

/// The nearest allowed whole size with about the same proportions.
fn limit(w: f64, h: f64) -> (u32, u32) {
    let side = f64::from(MAX_SIDE);
    let k = (side / w)
        .min(side / h)
        .min((MAX_PIXELS as f64 / (w * h)).sqrt())
        .min(1.0);
    let whole = |v: f64| {
        let v = if k < 1.0 { (v * k).floor() } else { v.round() };
        v.clamp(1.0, side) as u32
    };
    (whole(w), whole(h))
}

/// The colour at (`u`, `v`); outside is see-through, which smooths turned edges.
fn sample(src: &Raster, u: f64, v: f64, smooth: bool) -> Rgba {
    let get = |x: f64, y: f64| {
        if x < 0.0 || y < 0.0 {
            return Rgba::TRANSPARENT;
        }
        src.get(x as u32, y as u32).unwrap_or(Rgba::TRANSPARENT)
    };
    if !smooth {
        return get(u.floor(), v.floor());
    }
    let (u, v) = (u - 0.5, v - 0.5);
    let (x, y) = (u.floor(), v.floor());
    if x < -1.0 || y < -1.0 || x >= f64::from(src.width()) || y >= f64::from(src.height()) {
        return Rgba::TRANSPARENT;
    }
    let (tx, ty) = ((u - x) as f32, (v - y) as f32);
    image_ops::blend4(
        [
            get(x, y),
            get(x + 1.0, y),
            get(x, y + 1.0),
            get(x + 1.0, y + 1.0),
        ],
        tx,
        ty,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgba = Rgba::rgb(255, 0, 0);

    #[test]
    fn scaling_keeps_the_opposite_side_still() {
        let b = TransformBox::at(10, 20, 100, 50);
        let wide = b.scaled((1, 0), (110.0, 45.0), (160.0, 99.0), true);
        assert_eq!(wide, TransformBox::at(10, 20, 150, 50));
        let corner = b.scaled((-1, -1), (10.0, 20.0), (-90.0, 20.0), true);
        assert_eq!(corner, TransformBox::at(-90, -30, 200, 100));
        let free = b.scaled((1, 1), (110.0, 70.0), (120.0, 90.0), false);
        assert_eq!(free, TransformBox::at(10, 20, 110, 70));
        // Dragging past the other side stops at one pixel.
        assert_eq!(
            b.scaled((1, 0), (110.0, 0.0), (-500.0, 0.0), true).size,
            (1, 50)
        );
        let turned = b.with_angle(30.0);
        let grown = turned.scaled((1, 1), (0.0, 0.0), (40.0, 40.0), true);
        let (a, z) = (turned.point(-1.0, -1.0), grown.point(-1.0, -1.0));
        assert!((a.0 - z.0).abs() < 1e-6 && (a.1 - z.1).abs() < 1e-6);
    }

    #[test]
    fn sizes_stay_within_the_limits() {
        let b = TransformBox::at(0, 0, 100, 100);
        let huge = b.scaled((1, 1), (100.0, 100.0), (1e9, 1e9), true).size;
        assert!(u64::from(huge.0) * u64::from(huge.1) <= MAX_PIXELS);
        assert_eq!(huge.0, huge.1);
        assert_eq!(b.with_size(0, 5), TransformBox::at(0, 0, 1, 5));
        assert_eq!(b.with_angle(f64::NAN).angle, 0.0);
        assert_eq!(b.with_angle(270.0).angle, -90.0);
    }

    #[test]
    fn quarter_turn_matches_the_exact_one() {
        let mut r = Raster::new(5, 3, Rgba::WHITE).unwrap();
        r.set(0, 0, RED);
        r.set(4, 2, Rgba::BLACK);
        let b = TransformBox::at(10, 10, 5, 3).with_angle(90.0);
        for smooth in [false, true] {
            let (out, at) = b.render(&r, smooth).unwrap();
            // The middle is (12.5, 11.5), so a 3 x 5 result starts at (11, 9).
            assert_eq!(at, (11, 9));
            let exact = image_ops::rotate(&r, image_ops::Rotation::Right90).unwrap();
            assert_eq!(out, exact);
        }
    }

    #[test]
    fn turned_edges_are_smooth_and_keep_their_colour() {
        let r = Raster::new(40, 40, RED).unwrap();
        let (out, _) = TransformBox::at(0, 0, 40, 40)
            .with_angle(45.0)
            .render(&r, true)
            .unwrap();
        assert_eq!(out.get(out.width() / 2, out.height() / 2), Some(RED));
        assert_eq!(out.get(0, 0).unwrap().a, 0);
        let soft = out.pixels().iter().filter(|p| p.a > 0 && p.a < 255);
        assert!(soft.clone().count() > 50);
        assert!(soft.clone().all(|p| (p.r, p.g, p.b) == (255, 0, 0)));
    }
}
