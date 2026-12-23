//! What is selected: how much of each pixel (0..=255) belongs to the selection.
//! Any shape works the same way, so painting, filling and deleting only ever ask
//! "how selected is this pixel?". Only the bounding box is stored.
//!
//! How the modes combine (largest / smallest coverage) and the wand's softened
//! fringe follow PhotoCraft's `algo::selection` (MIT, see NOTICE).

use serde::{Deserialize, Serialize};

use crate::canvas::{Raster, Rect};
use crate::color::{Rgba, mul_255};
use crate::error::Result;
use crate::mask::Mask;

/// Most outline pieces kept for drawing; the shortest specks are dropped first.
const MAX_EDGES: usize = 10_000;
/// Widest soft edge, in pixels.
pub const MAX_FEATHER: u32 = 100;

/// Most pixels a selection grows or shrinks at once.
pub const MAX_GROWTH: u32 = 100;

/// One straight piece of the outline, relative to the top-left of the bounds.
pub type Edge = [(i32, i32); 2];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SelectMode {
    #[default]
    Replace,
    Add,
    Subtract,
    Intersect,
}

impl SelectMode {
    pub const ALL: [SelectMode; 4] = [
        SelectMode::Replace,
        SelectMode::Add,
        SelectMode::Subtract,
        SelectMode::Intersect,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SelectMode::Replace => "New",
            SelectMode::Add => "Add",
            SelectMode::Subtract => "Subtract",
            SelectMode::Intersect => "Intersect",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    bounds: Rect,
    /// Coverage of `bounds`, row by row. Never empty, never all zero.
    cov: Vec<u8>,
    edges: Vec<Edge>,
}

impl Selection {
    /// `None` when nothing is selected. Trims empty borders.
    fn build(bounds: Rect, cov: Vec<u8>) -> Option<Self> {
        let w = bounds.w as usize;
        if w == 0 || cov.len() != w * bounds.h as usize {
            return None;
        }
        let (mut x0, mut x1, mut y0, mut y1) = (w, 0, usize::MAX, 0);
        for (y, row) in cov.chunks_exact(w).enumerate() {
            if let Some(first) = row.iter().position(|&c| c > 0) {
                let last = row.iter().rposition(|&c| c > 0).unwrap_or(first);
                x0 = x0.min(first);
                x1 = x1.max(last + 1);
                y0 = y0.min(y);
                y1 = y + 1;
            }
        }
        if x1 <= x0 {
            return None;
        }
        let trimmed = Rect::new(
            bounds.x + x0 as u32,
            bounds.y + y0 as u32,
            (x1 - x0) as u32,
            (y1 - y0) as u32,
        );
        let cov = if trimmed == bounds {
            cov
        } else {
            cov.chunks_exact(w)
                .skip(y0)
                .take(y1 - y0)
                .flat_map(|row| row.get(x0..x1).unwrap_or(&[]))
                .copied()
                .collect()
        };
        let edges = trace_edges(&cov, trimmed.w as usize);
        Some(Self {
            bounds: trimmed,
            cov,
            edges,
        })
    }

    pub fn from_rect(rect: Rect) -> Option<Self> {
        Self::build(rect, vec![255; rect.area() as usize])
    }

    /// The covered part of `mask` inside `rect`.
    pub fn from_mask(mask: &Mask, rect: Rect) -> Option<Self> {
        let r = rect.clip(mask.width(), mask.height());
        let mut cov = Vec::with_capacity(r.area() as usize);
        for y in r.y..r.bottom() {
            cov.extend_from_slice(mask.row(y, r.x, r.w));
        }
        Self::build(r, cov)
    }

    /// The inside of a closed outline (lasso, oval), clipped to the picture.
    pub fn from_polygon(points: &[(f32, f32)], w: u32, h: u32, aliased: bool) -> Option<Self> {
        let mut mask = Mask::new(w, h);
        let rect = mask.fill_polygon(points, aliased);
        Self::from_mask(&mask, rect)
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    pub fn bytes(&self) -> usize {
        self.cov.len() + std::mem::size_of_val(self.edges.as_slice())
    }

    pub fn get(&self, x: u32, y: u32) -> u8 {
        if !self.bounds.contains(x, y) {
            return 0;
        }
        let i =
            (y - self.bounds.y) as usize * self.bounds.w as usize + (x - self.bounds.x) as usize;
        self.cov.get(i).copied().unwrap_or(0)
    }

    /// Whether all of a `w` × `h` picture is selected.
    pub fn is_everything(&self, w: u32, h: u32) -> bool {
        self.bounds == Rect::new(0, 0, w, h) && self.cov.iter().all(|&c| c == 255)
    }

    fn rows(&self) -> impl Iterator<Item = (u32, &[u8])> {
        (self.bounds.y..).zip(self.cov.chunks_exact(self.bounds.w.max(1) as usize))
    }

    // ---- Changing the shape --------------------------------------------------------

    pub fn combine(
        old: Option<&Selection>,
        new: Option<Selection>,
        mode: SelectMode,
    ) -> Option<Selection> {
        let (Some(o), Some(n)) = (old, new.as_ref()) else {
            return match mode {
                SelectMode::Replace | SelectMode::Add => new.or_else(|| old.cloned()),
                SelectMode::Subtract => old.cloned(),
                SelectMode::Intersect => None,
            };
        };
        let area = match mode {
            SelectMode::Replace => return new,
            SelectMode::Add => o.bounds.union(n.bounds),
            SelectMode::Subtract => o.bounds,
            SelectMode::Intersect => o.bounds.intersect(n.bounds),
        };
        let mut cov = Vec::with_capacity(area.area() as usize);
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let (a, b) = (o.get(x, y), n.get(x, y));
                cov.push(match mode {
                    SelectMode::Subtract => a.min(255 - b),
                    SelectMode::Intersect => a.min(b),
                    _ => a.max(b),
                });
            }
        }
        Self::build(area, cov)
    }

    /// Everything in a `w` × `h` picture that isn't selected now.
    pub fn inverted(&self, w: u32, h: u32) -> Option<Self> {
        let mut cov = Vec::with_capacity(w as usize * h as usize);
        for y in 0..h {
            for x in 0..w {
                cov.push(255 - self.get(x, y));
            }
        }
        Self::build(Rect::new(0, 0, w, h), cov)
    }

    /// Fades the edge over about `radius` pixels each way. Edges along the picture's
    /// border stay solid.
    pub fn feathered(&self, radius: u32, w: u32, h: u32) -> Option<Self> {
        let radius = radius.min(MAX_FEATHER);
        if radius == 0 {
            return Some(self.clone());
        }
        let b = self.bounds;
        let area = Rect::new(
            b.x.saturating_sub(radius),
            b.y.saturating_sub(radius),
            b.right() + radius - b.x.saturating_sub(radius),
            b.bottom() + radius - b.y.saturating_sub(radius),
        )
        .clip(w, h);
        let mut cov = Vec::with_capacity(area.area() as usize);
        for y in area.y..area.bottom() {
            cov.extend((area.x..area.right()).map(|x| self.get(x, y)));
        }
        // Three box blurs look like a smooth (Gaussian) fade and cost the same for any radius.
        let reach = radius.div_ceil(3) as usize;
        for _ in 0..3 {
            box_blur(&mut cov, area.w as usize, area.h as usize, reach);
        }
        Self::build(area, cov)
    }

    /// The shape made bigger, or smaller if `by` is negative, by that many pixels all
    /// around. Soft edges stay soft. Edges along the picture's border stay there.
    pub fn grown(&self, by: i32, w: u32, h: u32) -> Option<Self> {
        let steps = by.unsigned_abs().min(MAX_GROWTH);
        // Shrinking is growing what isn't selected; one pixel of that around is enough.
        let (margin, flip) = if by < 0 { (1, 255) } else { (steps, 0) };
        let b = self.bounds;
        let (x, y) = (b.x.saturating_sub(margin), b.y.saturating_sub(margin));
        let (right, bottom) = (b.right() + margin, b.bottom() + margin);
        let area = Rect::new(x, y, right - x, bottom - y).clip(w, h);
        let mut cov = Vec::with_capacity(area.area() as usize);
        for y in area.y..area.bottom() {
            cov.extend((area.x..area.right()).map(|x| self.get(x, y) ^ flip));
        }
        for step in 0..steps {
            // Taking turns with and without the corners keeps round things round.
            spread(&mut cov, area.w as usize, step % 2 == 1);
        }
        cov.iter_mut().for_each(|c| *c ^= flip);
        Self::build(area, cov)
    }

    /// The same shape after an image operation such as a rotation, at (0, 0).
    pub fn transformed(&self, f: impl Fn(&Raster) -> Result<Raster>) -> Result<Option<Self>> {
        let mut r = Raster::new(self.bounds.w, self.bounds.h, Rgba::TRANSPARENT)?;
        for (p, &c) in r.pixels_mut().iter_mut().zip(&self.cov) {
            p.a = c;
        }
        let out = f(&r)?;
        let cov = out.pixels().iter().map(|p| p.a).collect();
        Ok(Self::build(out.bounds(), cov))
    }

    /// The shape with its top-left moved to (`x`, `y`), clipped to a `w` × `h` picture.
    pub fn placed(&self, x: i64, y: i64, w: u32, h: u32) -> Option<Self> {
        let r = placed_rect(x, y, self.bounds.w, self.bounds.h, w, h);
        let mut cov = Vec::with_capacity(r.area() as usize);
        for ty in r.y..r.bottom() {
            for tx in r.x..r.right() {
                let sx = i64::from(tx) - x + i64::from(self.bounds.x);
                let sy = i64::from(ty) - y + i64::from(self.bounds.y);
                cov.push(match (u32::try_from(sx), u32::try_from(sy)) {
                    (Ok(sx), Ok(sy)) => self.get(sx, sy),
                    _ => 0,
                });
            }
        }
        Self::build(r, cov)
    }

    // ---- Pixels --------------------------------------------------------------------

    /// A copy of the selected pixels; partly selected ones are partly see-through.
    pub fn extract(&self, src: &Raster) -> Result<Raster> {
        let mut out = src.crop(self.bounds)?;
        for (p, &c) in out.pixels_mut().iter_mut().zip(&self.cov) {
            *p = p.scaled(c);
        }
        Ok(out)
    }

    /// Replaces the selected pixels with `f(pixel)`, partly where partly selected.
    /// Fills the selected part of `dst` with `new`, which covers the bounds; partly
    /// selected pixels stay partly like `old`.
    pub fn blend(&self, dst: &mut Raster, old: &Raster, new: &[Rgba]) {
        let w = self.bounds.w.max(1) as usize;
        for ((y, row), new) in self.rows().zip(new.chunks_exact(w)) {
            let old = old.row(y, self.bounds.x, self.bounds.w);
            let line = dst.row_mut(y, self.bounds.x, self.bounds.w);
            for (((d, &o), &n), &c) in line.iter_mut().zip(old).zip(new).zip(row) {
                *d = match c {
                    0 => o,
                    255 => n,
                    _ => o.lerp(n, c),
                };
            }
        }
    }

    pub fn recolour(&self, dst: &mut Raster, f: impl Fn(Rgba) -> Rgba) {
        for (y, row) in self.rows() {
            let line = dst.row_mut(y, self.bounds.x, self.bounds.w);
            for (p, &c) in line.iter_mut().zip(row) {
                if c > 0 {
                    *p = p.lerp(f(*p), c);
                }
            }
        }
    }

    /// Softens a magic-wand selection: pixels just outside it are partly selected,
    /// less the further their colour is from `target`.
    pub fn soften_fringe(&self, src: &Raster, target: Rgba, tolerance: u8) -> Option<Self> {
        let b = self.bounds;
        let area = Rect::new(
            b.x.saturating_sub(1),
            b.y.saturating_sub(1),
            b.right() + 1 - b.x.saturating_sub(1),
            b.bottom() + 1 - b.y.saturating_sub(1),
        )
        .clip(src.width(), src.height());
        let mut cov = Vec::with_capacity(area.area() as usize);
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let here = self.get(x, y);
                let touches = || {
                    (y.saturating_sub(1)..=y + 1)
                        .any(|ny| (x.saturating_sub(1)..=x + 1).any(|nx| self.get(nx, ny) > 0))
                };
                cov.push(if here > 0 || !touches() {
                    here
                } else {
                    let p = src.get(x, y).unwrap_or_default();
                    let opaque = p.with_alpha(target.a);
                    let over = opaque.distance(target).saturating_sub(tolerance);
                    let k = (1.0 - f32::from(over) / 216.0).max(0.0);
                    mul_255((k * 255.0).round() as u8, p.a.min(target.a))
                });
            }
        }
        Self::build(area, cov)
    }
}

/// Where a `w`×`h` piece at (`x`, `y`) lands on a `cw`×`ch` canvas.
pub fn placed_rect(x: i64, y: i64, w: u32, h: u32, cw: u32, ch: u32) -> Rect {
    let x0 = x.clamp(0, i64::from(cw));
    let y0 = y.clamp(0, i64::from(ch));
    let x1 = (x + i64::from(w)).clamp(0, i64::from(cw));
    let y1 = (y + i64::from(h)).clamp(0, i64::from(ch));
    Rect::new(x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32)
}

/// Every pixel takes the largest value of itself and its four neighbours, or all eight
/// with `corners`.
fn spread(cov: &mut Vec<u8>, w: usize, corners: bool) {
    // Plain slices, so that the compiler handles many pixels at once.
    fn raise(to: &mut [u8], from: &[u8]) {
        for (t, &f) in to.iter_mut().zip(from) {
            *t = (*t).max(f);
        }
    }
    if w == 0 {
        return;
    }
    let mut out = cov.clone();
    for (to, from) in out.chunks_exact_mut(w).zip(cov.chunks_exact(w)) {
        raise(to.get_mut(1..).unwrap_or_default(), from);
        raise(to, from.get(1..).unwrap_or_default());
    }
    if corners {
        cov.clone_from(&out);
    }
    raise(out.get_mut(w..).unwrap_or_default(), cov);
    raise(&mut out, cov.get(w..).unwrap_or_default());
    *cov = out;
}

fn box_blur(cov: &mut [u8], w: usize, h: usize, reach: usize) {
    if w == 0 || h == 0 {
        return;
    }
    let mut line = Vec::with_capacity(w.max(h));
    for row in cov.chunks_exact_mut(w) {
        line.clear();
        line.extend_from_slice(row);
        blur_line(&line, row.iter_mut(), reach);
    }
    for x in 0..w {
        line.clear();
        line.extend(cov.iter().skip(x).step_by(w));
        blur_line(&line, cov.iter_mut().skip(x).step_by(w), reach);
    }
}

/// A running average; the ends repeat their last value.
fn blur_line<'a>(src: &[u8], out: impl Iterator<Item = &'a mut u8>, reach: usize) {
    let last = src.len().saturating_sub(1);
    let at = |i: usize| u32::from(src.get(i.min(last)).copied().unwrap_or(0));
    let size = 2 * reach as u32 + 1;
    let mut sum = at(0) * (reach as u32 + 1) + (1..=reach).map(at).sum::<u32>();
    for (i, o) in out.enumerate() {
        *o = ((sum + size / 2) / size) as u8;
        sum = sum + at(i + reach + 1) - at(i.saturating_sub(reach));
    }
}

/// The border between selected and unselected pixels, as long straight pieces.
fn trace_edges(cov: &[u8], w: usize) -> Vec<Edge> {
    let half = cov.iter().copied().max().unwrap_or(0).min(128);
    let blank = vec![0u8; w];
    let mut edges = Vec::new();
    let mut open: Vec<Option<usize>> = vec![None; w + 1];
    let mut above = blank.as_slice();
    let h = cov.len() / w.max(1);
    for (y, row) in cov.chunks_exact(w).chain([blank.as_slice()]).enumerate() {
        // Horizontal pieces between this row and the one above.
        let mut start = None;
        for x in 0..=w {
            let inside = |r: &[u8]| r.get(x).is_some_and(|&c| c >= half);
            let edge = x < w && inside(row) != inside(above);
            match (edge, start) {
                (true, None) => start = Some(x),
                (false, Some(s)) => {
                    edges.push([(s as i32, y as i32), (x as i32, y as i32)]);
                    start = None;
                }
                _ => {}
            }
        }
        // Vertical pieces, continued from row to row.
        for (x, slot) in open.iter_mut().enumerate() {
            let inside = |i: Option<usize>| i.and_then(|i| row.get(i)).is_some_and(|&c| c >= half);
            let edge = y < h && inside(Some(x)) != inside(x.checked_sub(1));
            match (edge, *slot) {
                (true, None) => *slot = Some(y),
                (false, Some(s)) => {
                    edges.push([(x as i32, s as i32), (x as i32, y as i32)]);
                    *slot = None;
                }
                _ => {}
            }
        }
        above = row;
    }
    if edges.len() > MAX_EDGES {
        edges.sort_by_key(|[a, b]| std::cmp::Reverse((b.0 - a.0) + (b.1 - a.1)));
        edges.truncate(MAX_EDGES);
    }
    edges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u32, y: u32, w: u32, h: u32) -> Selection {
        Selection::from_rect(Rect::new(x, y, w, h)).unwrap()
    }

    #[test]
    fn rectangle_has_four_edges_and_exact_bounds() {
        let s = rect(3, 4, 5, 6);
        assert_eq!(s.bounds(), Rect::new(3, 4, 5, 6));
        assert_eq!(s.edges().len(), 4);
        assert_eq!((s.get(3, 4), s.get(7, 9)), (255, 255));
        assert_eq!((s.get(2, 4), s.get(8, 9), s.get(7, 10)), (0, 0, 0));
        assert!(Selection::from_rect(Rect::new(1, 1, 0, 5)).is_none());
    }

    #[test]
    fn modes_combine() {
        let a = rect(0, 0, 10, 10);
        let b = || Some(rect(5, 0, 10, 10));
        let add = Selection::combine(Some(&a), b(), SelectMode::Add).unwrap();
        assert_eq!(add.bounds(), Rect::new(0, 0, 15, 10));
        let sub = Selection::combine(Some(&a), b(), SelectMode::Subtract).unwrap();
        assert_eq!(sub.bounds(), Rect::new(0, 0, 5, 10));
        let and = Selection::combine(Some(&a), b(), SelectMode::Intersect).unwrap();
        assert_eq!(and.bounds(), Rect::new(5, 0, 5, 10));
        let new = Selection::combine(Some(&a), b(), SelectMode::Replace);
        assert_eq!(new, b());
        assert_eq!(Selection::combine(None, b(), SelectMode::Subtract), None);
        assert_eq!(
            Selection::combine(Some(&a), Some(a.clone()), SelectMode::Subtract),
            None
        );
    }

    #[test]
    fn invert_leaves_a_hole_with_two_outlines() {
        let s = rect(2, 2, 3, 3).inverted(10, 10).unwrap();
        assert_eq!(s.bounds(), Rect::new(0, 0, 10, 10));
        assert_eq!((s.get(3, 3), s.get(0, 0)), (0, 255));
        assert_eq!(s.edges().len(), 8);
        assert!(rect(0, 0, 10, 10).inverted(10, 10).is_none());
    }

    #[test]
    fn feather_fades_but_not_at_the_picture_border() {
        let s = rect(0, 0, 50, 100).feathered(10, 100, 100).unwrap();
        assert_eq!(s.get(0, 50), 255);
        assert_eq!(s.get(49, 0), s.get(49, 50));
        assert!((100..=155).contains(&s.get(49, 50)), "{}", s.get(49, 50));
        assert_eq!(s.get(75, 50), 0);
        // A tiny area with a huge radius fades away completely.
        assert!(rect(1, 1, 2, 2).feathered(100, 5, 5).is_none());
    }

    #[test]
    fn placing_clips_and_keeps_the_shape() {
        let tri = Selection::from_polygon(&[(0., 0.), (10., 0.), (0., 10.)], 20, 20, true).unwrap();
        let moved = tri.placed(5, 5, 20, 20).unwrap();
        assert_eq!((moved.get(6, 6), moved.get(14, 14)), (255, 0));
        assert!(tri.placed(-4, -4, 20, 20).unwrap().get(0, 0) > 0);
        assert!(tri.placed(500, 0, 20, 20).is_none());
    }

    #[test]
    fn noisy_selection_keeps_a_bounded_outline() {
        let mut mask = Mask::new(400, 400);
        for y in (0..400).step_by(3) {
            for x in (0..400).step_by(3) {
                mask.raise(x, y, 255);
            }
        }
        let s = Selection::from_mask(&mask, Rect::new(0, 0, 400, 400)).unwrap();
        assert_eq!(s.edges().len(), MAX_EDGES);
    }
}
