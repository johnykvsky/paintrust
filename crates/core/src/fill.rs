//! Finding areas of similar colour, for Fill and the magic wand. The connected search
//! uses an explicit span stack (no recursion, so huge areas can't overflow the stack).

use crate::canvas::{Raster, Rect, add_dirty};
use crate::color::{Rgba, to_u8};
use crate::mask::Mask;
use crate::selection::Selection;

/// The area connected to (`x`, `y`) whose colour is within `tolerance` of the starting
/// pixel. With `everywhere`, every matching pixel in the picture. `within` limits the
/// search to a selection, which also acts as a wall.
pub fn region(
    raster: &Raster,
    x: u32,
    y: u32,
    tolerance: u8,
    everywhere: bool,
    within: Option<&Selection>,
) -> Option<Selection> {
    let target = raster.get(x, y)?;
    let (w, h) = (raster.width(), raster.height());
    let limit = within.map_or(raster.bounds(), Selection::bounds);
    let mut mask = Mask::new(w, h);
    let mut found: Option<Rect> = None;
    let matches = |px: u32, py: u32, c: Rgba| {
        c.distance(target) <= tolerance && within.is_none_or(|s| s.get(px, py) > 0)
    };

    if everywhere {
        for py in limit.y..limit.bottom() {
            for (px, &c) in (limit.x..).zip(raster.row(py, limit.x, limit.w)) {
                if matches(px, py, c) {
                    mask.raise(px, py, 255);
                    add_dirty(&mut found, Rect::new(px, py, 1, 1));
                }
            }
        }
        return Selection::from_mask(&mask, found?);
    }

    let mut stack = vec![(x, y)];
    while let Some((sx, sy)) = stack.pop() {
        let open = |m: &Mask, px: u32, py: u32| {
            m.get(px, py) == 0 && raster.get(px, py).is_some_and(|c| matches(px, py, c))
        };
        if !open(&mask, sx, sy) {
            continue;
        }
        // Grow the span left and right along this row.
        let mut left = sx;
        while left > 0 && open(&mask, left - 1, sy) {
            left -= 1;
        }
        let mut right = sx;
        while right + 1 < w && open(&mask, right + 1, sy) {
            right += 1;
        }
        for px in left..=right {
            mask.raise(px, sy, 255);
        }
        add_dirty(&mut found, Rect::new(left, sy, right - left + 1, 1));
        // Queue the neighbouring rows, one seed per run of matching pixels.
        for ny in [sy.checked_sub(1), sy.checked_add(1).filter(|&n| n < h)]
            .into_iter()
            .flatten()
        {
            let mut in_run = false;
            for px in left..=right {
                let ok = open(&mask, px, ny);
                if ok && !in_run {
                    stack.push((px, ny));
                }
                in_run = ok;
            }
        }
    }
    Selection::from_mask(&mask, found?)
}

/// The pixels where a filled area meets a smooth line: a mix of the old colour and the
/// line's. Gives them the same mix with the new colour, so no pale halo stays behind.
/// Neighbouring areas of one flat colour are left alone.
pub fn fringe(
    raster: &Raster,
    area: &Selection,
    target: Rgba,
    tolerance: u8,
    color: Rgba,
) -> Vec<(u32, u32, Rgba)> {
    /// How far a pixel may be from an exact mix of the two colours.
    const SLACK: f32 = 24.0;
    let (w, h) = (raster.width(), raster.height());
    let Some(ring) = area.grown(2, w, h) else {
        return Vec::new();
    };
    let filled = color.over(target);
    let around = |v: u32, end: u32| v.saturating_sub(1)..(v + 2).min(end);
    let mix = |x: u32, y: u32| -> Option<Rgba> {
        let p = raster.get(x, y)?;
        let far = p.distance(target);
        if far <= tolerance {
            return None;
        }
        let near = || around(y, h).flat_map(|ny| around(x, w).map(move |nx| (nx, ny)));
        if !near().any(|(nx, ny)| area.get(nx, ny) == 255) {
            return None;
        }
        if target.a == 0 {
            return (p.a < 255).then(|| p.over(color));
        }
        let line = near()
            .filter(|&(nx, ny)| area.get(nx, ny) == 0)
            .filter_map(|(nx, ny)| raster.get(nx, ny))
            .max_by_key(|c| c.distance(target))?;
        let k = f32::from(far) / f32::from(line.distance(target).max(1));
        if k >= 1.0 || p.a != 255 || target.a != 255 || line.a != 255 {
            return None;
        }
        let blend = |to: Rgba, from: Rgba| {
            let ch = |a: u8, b: u8| f32::from(a) + (f32::from(b) - f32::from(a)) * k;
            [ch(from.r, to.r), ch(from.g, to.g), ch(from.b, to.b)]
        };
        let expected = blend(line, target);
        let exact = expected
            .iter()
            .zip([p.r, p.g, p.b])
            .all(|(e, c)| (e - f32::from(c)).abs() <= SLACK);
        let [r, g, b] = blend(line, filled).map(to_u8);
        exact.then_some(Rgba::rgb(r, g, b))
    };
    let b = ring.bounds();
    (b.y..b.bottom())
        .flat_map(|y| (b.x..b.right()).map(move |x| (x, y)))
        .filter(|&(x, y)| area.get(x, y) == 0 && ring.get(x, y) > 0)
        .filter_map(|(x, y)| Some((x, y, mix(x, y)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(r: &mut Raster, x: u32, y: u32, c: Rgba, tolerance: u8, all: bool) -> Rect {
        let Some(area) = region(r, x, y, tolerance, all, None) else {
            return Rect::default();
        };
        area.recolour(r, |_| c);
        area.bounds()
    }

    fn boxed() -> Raster {
        // A 10×10 white image with a black square outline from (2,2) to (7,7).
        let mut r = Raster::new(10, 10, Rgba::WHITE).unwrap();
        for i in 2..=7 {
            r.set(i, 2, Rgba::BLACK);
            r.set(i, 7, Rgba::BLACK);
            r.set(2, i, Rgba::BLACK);
            r.set(7, i, Rgba::BLACK);
        }
        r
    }

    #[test]
    fn fills_inside_only() {
        let mut r = boxed();
        let red = Rgba::rgb(255, 0, 0);
        let dirty = fill(&mut r, 4, 4, red, 0, false);
        assert_eq!(r.get(4, 4), Some(red));
        assert_eq!(r.get(6, 6), Some(red));
        assert_eq!(r.get(0, 0), Some(Rgba::WHITE));
        assert_eq!(r.get(2, 2), Some(Rgba::BLACK));
        assert_eq!(dirty, Rect::new(3, 3, 4, 4));
    }

    #[test]
    fn everywhere_replaces_disconnected_matches() {
        let mut r = boxed();
        let red = Rgba::rgb(255, 0, 0);
        fill(&mut r, 0, 0, red, 0, true);
        assert_eq!(r.get(0, 0), Some(red));
        assert_eq!(r.get(4, 4), Some(red)); // inside the box too
    }

    #[test]
    fn tolerance_includes_near_colours() {
        let mut r = Raster::new(3, 1, Rgba::WHITE).unwrap();
        r.set(1, 0, Rgba::rgb(250, 250, 250));
        r.set(2, 0, Rgba::rgb(200, 200, 200));
        fill(&mut r, 0, 0, Rgba::BLACK, 10, false);
        assert_eq!(r.get(1, 0), Some(Rgba::BLACK));
        assert_eq!(r.get(2, 0), Some(Rgba::rgb(200, 200, 200)));
    }

    #[test]
    fn huge_fill_does_not_overflow_and_outside_is_noop() {
        let mut r = Raster::new(2048, 2048, Rgba::WHITE).unwrap();
        let d = fill(&mut r, 1000, 1000, Rgba::BLACK, 0, false);
        assert_eq!(d, r.bounds());
        assert_eq!(
            fill(&mut r, 99_999, 0, Rgba::WHITE, 0, false),
            Rect::default()
        );
    }

    #[test]
    fn a_selection_is_a_wall() {
        let r = Raster::new(10, 10, Rgba::WHITE).unwrap();
        let sel = Selection::from_rect(Rect::new(2, 2, 3, 3)).unwrap();
        let inside = region(&r, 3, 3, 0, false, Some(&sel)).unwrap();
        assert_eq!(inside.bounds(), sel.bounds());
        assert!(region(&r, 8, 8, 0, false, Some(&sel)).is_none());
        let all = region(&r, 3, 3, 0, true, Some(&sel)).unwrap();
        assert_eq!(all.bounds(), sel.bounds());
    }
}
