//! Whole-image transforms: rotate, flip, invert, resize, canvas size.

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

use crate::canvas::{Raster, Rect, check_size};
use crate::color::{Rgba, to_u8};
use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotation {
    Right90,
    Left90,
    Half,
}

pub fn rotate(src: &Raster, rotation: Rotation) -> Result<Raster> {
    let (w, h) = (src.width(), src.height());
    let (nw, nh) = match rotation {
        Rotation::Half => (w, h),
        _ => (h, w),
    };
    let mut out = Raster::new(nw, nh, Rgba::TRANSPARENT)?;
    for y in 0..h {
        for (x, &c) in (0..w).zip(src.row(y, 0, w)) {
            let (nx, ny) = match rotation {
                Rotation::Right90 => (h - 1 - y, x),
                Rotation::Left90 => (y, w - 1 - x),
                Rotation::Half => (w - 1 - x, h - 1 - y),
            };
            out.set(nx, ny, c);
        }
    }
    Ok(out)
}

pub fn flip(src: &Raster, horizontal: bool) -> Result<Raster> {
    let (w, h) = (src.width(), src.height());
    let mut out = Raster::new(w, h, Rgba::TRANSPARENT)?;
    for y in 0..h {
        let ty = if horizontal { y } else { h - 1 - y };
        let row = out.row_mut(ty, 0, w);
        row.copy_from_slice(src.row(y, 0, w));
        if horizontal {
            row.reverse();
        }
    }
    Ok(out)
}

pub fn invert(raster: &mut Raster) {
    for p in raster.pixels_mut() {
        *p = p.inverted();
    }
}

/// Scales to `width` × `height`: averaged when `smooth` (so shrinking doesn't leave
/// jagged lines), nearest-neighbour otherwise (pixel art stays crisp).
pub fn resize(src: &Raster, width: u32, height: u32, smooth: bool) -> Result<Raster> {
    let (w, h) = check_size(u64::from(width), u64::from(height))?;
    let algorithm = if smooth {
        ResizeAlg::Convolution(FilterType::CatmullRom)
    } else {
        ResizeAlg::Nearest
    };
    let failed = |e: String| Error::Format(format!("the picture could not be resized: {e}"));
    let bytes = src.to_rgba8();
    let from = ImageRef::new(src.width(), src.height(), &bytes, PixelType::U8x4)
        .map_err(|e| failed(e.to_string()))?;
    let mut to = Image::new(w, h, PixelType::U8x4);
    // See-through pixels don't tint their neighbours: the library weighs by opacity.
    Resizer::new()
        .resize(&from, &mut to, &ResizeOptions::new().resize_alg(algorithm))
        .map_err(|e| failed(e.to_string()))?;
    Raster::from_rgba8(w, h, to.buffer())
}

/// A mix of four neighbours (left/right, then the row below), weighted by opacity so
/// see-through pixels don't darken edges.
pub(crate) fn blend4(c: [Rgba; 4], tx: f32, ty: f32) -> Rgba {
    let [c0, c1, c2, c3] = c;
    if c0 == c1 && c0 == c2 && c0 == c3 {
        return c0;
    }
    let w = [
        (1.0 - tx) * (1.0 - ty),
        tx * (1.0 - ty),
        (1.0 - tx) * ty,
        tx * ty,
    ];
    let alpha: f32 = c.iter().zip(w).map(|(c, w)| f32::from(c.a) * w).sum();
    if alpha <= f32::EPSILON {
        return Rgba::TRANSPARENT;
    }
    let ch = |f: fn(&Rgba) -> u8| -> u8 {
        let v: f32 = c
            .iter()
            .zip(w)
            .map(|(c, w)| f32::from(f(c)) * f32::from(c.a) * w)
            .sum();
        to_u8(v / alpha)
    };
    Rgba::new(ch(|c| c.r), ch(|c| c.g), ch(|c| c.b), to_u8(alpha))
}

/// Changes the canvas size, keeping the picture at the top-left. New area is `fill`.
pub fn canvas_size(src: &Raster, width: u32, height: u32, fill: Rgba) -> Result<Raster> {
    let (nw, nh) = check_size(u64::from(width), u64::from(height))?;
    let mut out = Raster::new(nw, nh, fill)?;
    out.draw(src, 0, 0, false, None);
    Ok(out)
}

/// What is left without the empty borders: rows and columns at the edges that are
/// see-through or, give or take some noise, in the background colour.
pub fn content_area(r: &Raster) -> Option<Rect> {
    const NOISE: u8 = 10;
    let (w, h) = (r.width(), r.height());
    let corner = |x, y| r.get(x, y).unwrap_or_default();
    let (right, bottom) = (w.saturating_sub(1), h.saturating_sub(1));
    let corners = [
        corner(0, 0),
        corner(right, 0),
        corner(0, bottom),
        corner(right, bottom),
    ];
    // An object may cover a corner, so the most common colour there counts.
    let alike = |a: Rgba, b: Rgba| (a.a == 0 && b.a == 0) || a.distance(b) <= NOISE;
    let votes = |c: Rgba| corners.iter().filter(|o| alike(c, **o)).count();
    let empty = corners.into_iter().rev().max_by_key(|c| votes(*c))?;
    let used = |p: &Rgba| {
        if empty.a == 0 {
            p.a > 0
        } else {
            !alike(*p, empty)
        }
    };
    let mut area: Option<Rect> = None;
    for y in 0..h {
        let row = r.row(y, 0, w);
        if let (Some(first), Some(last)) = (row.iter().position(used), row.iter().rposition(used)) {
            let part = Rect::new(first as u32, y, (last - first) as u32 + 1, 1);
            area = Some(area.map_or(part, |a| a.union(part)));
        }
    }
    area
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Rect;

    fn sample() -> Raster {
        // 3×2:  A B C
        //       D E F
        let mut r = Raster::new(3, 2, Rgba::WHITE).unwrap();
        for (i, (x, y)) in [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1), (2, 1)]
            .into_iter()
            .enumerate()
        {
            r.set(x, y, Rgba::rgb(i as u8, 0, 0));
        }
        r
    }

    #[test]
    fn rotations_move_corners_correctly() {
        let r = sample();
        let right = rotate(&r, Rotation::Right90).unwrap();
        assert_eq!((right.width(), right.height()), (2, 3));
        assert_eq!(right.get(1, 0), Some(Rgba::rgb(0, 0, 0))); // A goes top-right
        assert_eq!(right.get(0, 0), Some(Rgba::rgb(3, 0, 0))); // D goes top-left
        let left = rotate(&r, Rotation::Left90).unwrap();
        assert_eq!(left.get(0, 0), Some(Rgba::rgb(2, 0, 0))); // C goes top-left
        let half = rotate(&r, Rotation::Half).unwrap();
        assert_eq!(half.get(0, 0), Some(Rgba::rgb(5, 0, 0)));
        // Four right turns are the identity.
        let mut back = r.clone();
        for _ in 0..4 {
            back = rotate(&back, Rotation::Right90).unwrap();
        }
        assert_eq!(back, r);
    }

    #[test]
    fn flips_and_invert() {
        let r = sample();
        assert_eq!(flip(&r, true).unwrap().get(0, 0), Some(Rgba::rgb(2, 0, 0)));
        assert_eq!(flip(&r, false).unwrap().get(0, 0), Some(Rgba::rgb(3, 0, 0)));
        let mut i = r.clone();
        invert(&mut i);
        invert(&mut i);
        assert_eq!(i, r);
    }

    #[test]
    fn resize_keeps_solid_colours_and_checks_size() {
        let r = Raster::new(4, 4, Rgba::rgb(10, 20, 30)).unwrap();
        for smooth in [true, false] {
            let big = resize(&r, 9, 7, smooth).unwrap();
            assert_eq!(big.get(8, 6), Some(Rgba::rgb(10, 20, 30)));
        }
        assert!(resize(&r, 0, 5, true).is_err());
        assert!(resize(&r, 99_999, 5, true).is_err());
    }

    #[test]
    fn canvas_size_pads_with_fill() {
        let r = sample();
        let big = canvas_size(&r, 5, 5, Rgba::WHITE).unwrap();
        assert_eq!(big.get(0, 0), Some(Rgba::rgb(0, 0, 0)));
        assert_eq!(big.get(4, 4), Some(Rgba::WHITE));
        let small = canvas_size(&r, 1, 1, Rgba::WHITE).unwrap();
        assert_eq!(small.get(0, 0), Some(Rgba::rgb(0, 0, 0)));
    }

    #[test]
    fn shrinking_averages_and_keeps_edges_clean() {
        // Fine stripes become an even grey instead of random black and white lines.
        let mut r = Raster::new(100, 100, Rgba::WHITE).unwrap();
        for x in (0..100).step_by(2) {
            r.fill_rect(Rect::new(x, 0, 1, 100), Rgba::BLACK);
        }
        let small = resize(&r, 10, 10, true).unwrap();
        let grey = small.get(5, 5).unwrap().r;
        assert!((118..=137).contains(&grey), "{grey}");
        // Colour hidden in see-through pixels must not leak out.
        let mut r = Raster::new(8, 8, Rgba::new(0, 255, 0, 0)).unwrap();
        r.fill_rect(Rect::new(0, 0, 4, 8), Rgba::rgb(255, 0, 0));
        let half = resize(&r, 5, 5, true).unwrap();
        assert!(half.pixels().iter().all(|p| p.a == 0 || p.g < 8));
    }
}
