//! Adjustments and effects: brightness, colours, levels, blur, sharpen, pixelate.
//! They read the original pixels and return new ones, so a preview never piles up.

use crate::canvas::{Raster, Rect};
use crate::color::{Rgba, to_u8};
use crate::parallel::{bands, cores};

pub const MAX_RADIUS: u32 = 100;
pub const MAX_BLOCK: u32 = 200;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Filter {
    /// Both −100 to 100.
    Brightness {
        brightness: i32,
        contrast: i32,
    },
    /// Hue in degrees (−180 to 180), the others −100 to 100.
    Hue {
        hue: i32,
        saturation: i32,
        lightness: i32,
    },
    /// `black` and darker becomes black, `white` and lighter white. `middle` above 1
    /// lightens what is between them.
    Levels {
        black: u8,
        white: u8,
        middle: f32,
    },
    Blur {
        radius: u32,
    },
    /// `amount` in percent.
    Sharpen {
        amount: u32,
        radius: u32,
    },
    Pixelate {
        size: u32,
    },
}

impl Filter {
    pub const BRIGHTNESS: Filter = Filter::Brightness {
        brightness: 0,
        contrast: 0,
    };
    pub const HUE: Filter = Filter::Hue {
        hue: 0,
        saturation: 0,
        lightness: 0,
    };
    pub const LEVELS: Filter = Filter::Levels {
        black: 0,
        white: 255,
        middle: 1.0,
    };
    pub const BLUR: Filter = Filter::Blur { radius: 5 };
    pub const SHARPEN: Filter = Filter::Sharpen {
        amount: 100,
        radius: 2,
    };
    pub const PIXELATE: Filter = Filter::Pixelate { size: 10 };

    pub fn label(self) -> &'static str {
        match self {
            Filter::Brightness { .. } => "Brightness and contrast",
            Filter::Hue { .. } => "Hue and saturation",
            Filter::Levels { .. } => "Levels",
            Filter::Blur { .. } => "Blur",
            Filter::Sharpen { .. } => "Sharpen",
            Filter::Pixelate { .. } => "Pixelate",
        }
    }

    /// The same filter with the values its window starts with.
    #[must_use]
    pub fn reset(self) -> Filter {
        match self {
            Filter::Brightness { .. } => Filter::BRIGHTNESS,
            Filter::Hue { .. } => Filter::HUE,
            Filter::Levels { .. } => Filter::LEVELS,
            Filter::Blur { .. } => Filter::BLUR,
            Filter::Sharpen { .. } => Filter::SHARPEN,
            Filter::Pixelate { .. } => Filter::PIXELATE,
        }
    }

    /// The new pixels of `area`, row by row.
    pub fn apply(self, src: &Raster, area: Rect) -> Vec<Rgba> {
        let area = area.clip(src.width(), src.height());
        match self {
            Filter::Brightness {
                brightness,
                contrast,
            } => {
                let slope =
                    (contrast.clamp(-100, 99) as f32 / 100.0 + 1.0) * std::f32::consts::FRAC_PI_4;
                let shift = brightness as f32 / 200.0;
                by_table(src, area, |v| (v - 0.5) * slope.tan() + 0.5 + shift)
            }
            Filter::Levels {
                black,
                white,
                middle,
            } => {
                let low = f32::from(black) / 255.0;
                let range = (f32::from(white) / 255.0 - low).max(1.0 / 255.0);
                let power = 1.0 / middle.clamp(0.1, 10.0);
                by_table(src, area, |v| {
                    ((v - low) / range).clamp(0.0, 1.0).powf(power)
                })
            }
            Filter::Hue {
                hue,
                saturation,
                lightness,
            } => by_colour(src, area, |c| {
                shift_colour(c, hue as f32, saturation, lightness)
            }),
            Filter::Blur { radius } => blurred(src, area, radius, |_, b| b),
            Filter::Sharpen { amount, radius } => {
                let k = amount as f32 / 100.0;
                blurred(src, area, radius, |s, b| {
                    let ch = |s: u8, b: u8| {
                        let s = f32::from(s);
                        (s + (s - f32::from(b)) * k).round().clamp(0.0, 255.0) as u8
                    };
                    Rgba {
                        r: ch(s.r, b.r),
                        g: ch(s.g, b.g),
                        b: ch(s.b, b.b),
                        a: s.a,
                    }
                })
            }
            Filter::Pixelate { size } => pixelated(src, area, size),
        }
    }
}

/// How often each brightness occurs, all three colours counted together.
pub fn histogram(src: &Raster, area: Rect) -> [u32; 256] {
    let mut counts = [0u32; 256];
    for y in area.y..area.bottom() {
        for p in src.row(y, area.x, area.w).iter().filter(|p| p.a > 0) {
            for v in [p.r, p.g, p.b] {
                if let Some(n) = counts.get_mut(usize::from(v)) {
                    *n += 1;
                }
            }
        }
    }
    counts
}

/// Levels that use the full range, ignoring the most extreme 0.1 %.
pub fn auto_levels(counts: &[u32; 256]) -> Filter {
    let total: u64 = counts.iter().map(|&n| u64::from(n)).sum();
    let all = || (0..=255u8).zip(counts.iter().copied());
    match (edge(all(), total), edge(all().rev(), total)) {
        (Some(black), Some(white)) if black < white => Filter::Levels {
            black,
            white,
            middle: 1.0,
        },
        _ => Filter::LEVELS, // a single colour has nothing to stretch
    }
}

/// The first value that isn't among the outermost 0.1 %.
fn edge(mut values: impl Iterator<Item = (u8, u32)>, total: u64) -> Option<u8> {
    let mut seen = 0;
    values
        .find(|(_, n)| {
            seen += u64::from(*n);
            seen > total / 1000
        })
        .map(|(v, _)| v)
}

fn by_colour(src: &Raster, area: Rect, f: impl Fn(Rgba) -> Rgba + Sync) -> Vec<Rgba> {
    let mut out = vec![Rgba::TRANSPARENT; area.area() as usize];
    let w = area.w.max(1) as usize;
    bands(&mut out, w, 32, |first, rows| {
        for (y, row) in (area.y + first as u32..).zip(rows.chunks_exact_mut(w)) {
            for (o, &s) in row.iter_mut().zip(src.row(y, area.x, area.w)) {
                *o = if s.a == 0 { s } else { f(s) };
            }
        }
    });
    out
}

/// For changes that treat every channel alike; `f` maps 0.0–1.0.
fn by_table(src: &Raster, area: Rect, f: impl Fn(f32) -> f32) -> Vec<Rgba> {
    let table: [u8; 256] = std::array::from_fn(|v| to_u8(f(v as f32 / 255.0) * 255.0));
    let look = |v: u8| table.get(usize::from(v)).copied().unwrap_or(v);
    by_colour(src, area, |c| Rgba {
        r: look(c.r),
        g: look(c.g),
        b: look(c.b),
        a: c.a,
    })
}

fn shift_colour(c: Rgba, hue: f32, saturation: i32, lightness: i32) -> Rgba {
    let turned = if hue == 0.0 {
        c
    } else {
        let (h, s, v) = c.to_hsv();
        Rgba::from_hsv((h + hue).rem_euclid(360.0), s, v)
    };
    let grey = (f32::from(turned.r.max(turned.g).max(turned.b))
        + f32::from(turned.r.min(turned.g).min(turned.b)))
        / 2.0;
    let s = saturation as f32 / 100.0;
    let strength = if s > 0.0 { 1.0 + 2.0 * s } else { 1.0 + s };
    let l = lightness as f32 / 100.0;
    let ch = |v: u8| {
        let v = (grey + (f32::from(v) - grey) * strength).clamp(0.0, 255.0);
        let v = if l > 0.0 {
            v + (255.0 - v) * l
        } else {
            v * (1.0 + l)
        };
        v.round() as u8
    };
    Rgba {
        r: ch(turned.r),
        g: ch(turned.g),
        b: ch(turned.b),
        a: c.a,
    }
}

// ---- Blur ---------------------------------------------------------------------------

/// Colour times alpha and alpha times 255, so see-through pixels don't bleed colour.
type Heavy = [u16; 4];

fn heavy(c: Rgba) -> Heavy {
    let a = u16::from(c.a);
    [
        u16::from(c.r) * a,
        u16::from(c.g) * a,
        u16::from(c.b) * a,
        a * 255,
    ]
}

fn light([r, g, b, a]: Heavy) -> Rgba {
    let a = u32::from(a);
    if a < 128 {
        return Rgba::TRANSPARENT;
    }
    let ch = |v: u16| ((u32::from(v) * 255 + a / 2) / a).min(255) as u8;
    Rgba {
        r: ch(r),
        g: ch(g),
        b: ch(b),
        a: ((a + 127) / 255) as u8,
    }
}

/// Three running averages in each direction look like a true (Gaussian) blur and take
/// the same time for any radius. `f` gets the original and the blurred pixel.
fn blurred(
    src: &Raster,
    area: Rect,
    radius: u32,
    f: impl Fn(Rgba, Rgba) -> Rgba + Sync,
) -> Vec<Rgba> {
    let radius = radius.min(MAX_RADIUS);
    let reaches = [radius.div_ceil(3), (radius + 1) / 3, radius / 3];
    let mut out = vec![Rgba::TRANSPARENT; area.area() as usize];
    let w = area.w.max(1) as usize;
    // Every band is blurred on its own, with enough around it to be exact.
    let band = (area.h as usize).div_ceil(cores()).clamp(32, 256);
    let x0 = area.x.saturating_sub(radius);
    let x1 = (area.right() + radius).min(src.width());
    let (wide, skip) = ((x1 - x0) as usize, (area.x - x0) as usize);
    bands(&mut out, w, band, |first, rows| {
        let top = area.y + first as u32;
        let end = top + (rows.len() / w) as u32;
        let y0 = top.saturating_sub(radius);
        let y1 = (end + radius).min(src.height());
        let mut now: Vec<Heavy> = Vec::with_capacity(wide * (y1 - y0) as usize);
        let (mut line, mut padded) = (Vec::with_capacity(wide), Vec::new());
        for y in y0..y1 {
            line.clear();
            line.extend(src.row(y, x0, x1 - x0).iter().map(|&c| heavy(c)));
            for reach in reaches {
                blur_row(&mut line, &mut padded, reach as usize);
            }
            now.extend_from_slice(&line);
        }
        let mut next = vec![[0; 4]; now.len()];
        for reach in reaches.into_iter().filter(|&r| r > 0) {
            blur_columns(&now, &mut next, wide, reach as usize);
            std::mem::swap(&mut now, &mut next);
        }
        let done = now.chunks_exact(wide.max(1)).skip((top - y0) as usize);
        for ((y, row), soft) in (top..).zip(rows.chunks_exact_mut(w)).zip(done) {
            let sharp = src.row(y, area.x, area.w);
            for ((o, &s), &b) in row.iter_mut().zip(sharp).zip(soft.iter().skip(skip)) {
                *o = f(s, light(b));
            }
        }
    });
    out
}

fn average(sum: [u32; 4], share: f32) -> Heavy {
    sum.map(|v| (v as f32 * share + 0.5) as u16)
}

fn slide(sum: &mut [u32; 4], add: Heavy, sub: Heavy) {
    for ((s, a), b) in sum.iter_mut().zip(add).zip(sub) {
        *s = *s + u32::from(a) - u32::from(b);
    }
}

/// The ends repeat their last pixel.
fn blur_row(line: &mut [Heavy], padded: &mut Vec<Heavy>, reach: usize) {
    let (Some(&first), Some(&last)) = (line.first(), line.last()) else {
        return;
    };
    if reach == 0 {
        return;
    }
    padded.clear();
    padded.resize(reach, first);
    padded.extend_from_slice(line);
    padded.resize(padded.len() + reach + 1, last);
    let size = 2 * reach + 1;
    let mut sum = [0; 4];
    for &p in padded.iter().take(size) {
        slide(&mut sum, p, [0; 4]);
    }
    let share = 1.0 / size as f32;
    for ((o, &add), &sub) in line.iter_mut().zip(padded.iter().skip(size)).zip(&*padded) {
        *o = average(sum, share);
        slide(&mut sum, add, sub);
    }
}

fn blur_columns(src: &[Heavy], out: &mut [Heavy], width: usize, reach: usize) {
    let width = width.max(1);
    let last = (src.len() / width).saturating_sub(1);
    let row = |y: usize| src.chunks_exact(width).nth(y.min(last)).unwrap_or_default();
    let mut sums = vec![[0u32; 4]; width];
    for y in 0..=2 * reach {
        for (s, &p) in sums.iter_mut().zip(row(y.saturating_sub(reach))) {
            slide(s, p, [0; 4]);
        }
    }
    let share = 1.0 / (2 * reach + 1) as f32;
    for (y, line) in out.chunks_exact_mut(width).enumerate() {
        let (add, sub) = (row(y + reach + 1), row(y.saturating_sub(reach)));
        for (((o, s), &a), &b) in line.iter_mut().zip(&mut sums).zip(add).zip(sub) {
            *o = average(*s, share);
            slide(s, a, b);
        }
    }
}

fn pixelated(src: &Raster, area: Rect, size: u32) -> Vec<Rgba> {
    let size = size.clamp(1, MAX_BLOCK) as usize;
    let mut out = vec![Rgba::TRANSPARENT; area.area() as usize];
    let w = area.w.max(1) as usize;
    bands(&mut out, w, size, |first, rows| {
        let mut sums = vec![[0u64; 4]; w.div_ceil(size)];
        let count = rows.len() / w;
        for y in (area.y + first as u32..).take(count) {
            let line = src.row(y, area.x, area.w);
            for (sum, block) in sums.iter_mut().zip(line.chunks(size)) {
                for &p in block {
                    for (s, v) in sum.iter_mut().zip(heavy(p)) {
                        *s += u64::from(v);
                    }
                }
            }
        }
        for row in rows.chunks_exact_mut(w) {
            for (sum, block) in sums.iter().zip(row.chunks_mut(size)) {
                let n = (block.len() * count) as u64;
                block.fill(light(sum.map(|v| ((v + n / 2) / n) as u16)));
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Something busy, with see-through parts.
    fn busy(w: u32, h: u32) -> Raster {
        let mut r = Raster::new(w, h, Rgba::WHITE).unwrap();
        for (i, p) in r.pixels_mut().iter_mut().enumerate() {
            let n = (i as u32).wrapping_mul(2_654_435_761) >> 8;
            *p = Rgba {
                r: n as u8,
                g: (n >> 5) as u8,
                b: (n >> 10) as u8,
                a: if n.is_multiple_of(5) { 0 } else { 255 },
            };
        }
        r
    }

    #[test]
    fn neutral_values_change_nothing() {
        let r = busy(64, 48);
        for f in [Filter::BRIGHTNESS, Filter::HUE, Filter::LEVELS] {
            assert!(f.apply(&r, r.bounds()) == r.pixels(), "{f:?}");
        }
        let still = Filter::Sharpen {
            amount: 0,
            radius: 3,
        };
        assert!(still.apply(&r, r.bounds()) == r.pixels());
    }

    #[test]
    fn one_colour_stays_that_colour() {
        let c = Rgba::rgb(200, 100, 3);
        let r = Raster::new(50, 40, c).unwrap();
        for radius in [1, 2, 3, 30, 100] {
            let blur = Filter::Blur { radius }.apply(&r, r.bounds());
            assert!(blur.iter().all(|&p| p == c), "radius {radius}");
        }
        for f in [Filter::SHARPEN, Filter::PIXELATE] {
            assert!(f.apply(&r, r.bounds()).iter().all(|&p| p == c), "{f:?}");
        }
    }

    #[test]
    fn part_of_a_picture_comes_out_like_the_whole() {
        // Large enough for several cores and bands.
        let r = busy(700, 600);
        let part = Rect::new(90, 70, 400, 500);
        for f in [
            Filter::BLUR,
            Filter::Blur { radius: 40 },
            Filter::SHARPEN,
            Filter::HUE,
        ] {
            let mut whole = Raster::new(700, 600, Rgba::WHITE).unwrap();
            whole.write_rect(r.bounds(), &f.apply(&r, r.bounds()));
            assert!(f.apply(&r, part) == whole.read_rect(part), "{f:?}");
        }
    }

    #[test]
    fn blur_spreads_evenly_and_ignores_the_colour_of_nothing() {
        let mut r = Raster::new(41, 41, Rgba::rgb(255, 0, 0).with_alpha(0)).unwrap();
        r.set(20, 20, Rgba::rgb(0, 0, 255));
        r.set(21, 20, Rgba::rgb(0, 0, 255));
        let out = Filter::Blur { radius: 2 }.apply(&r, r.bounds());
        let at = |x: usize, y: usize| out[y * 41 + x];
        assert_eq!(at(20, 20).with_alpha(255), Rgba::rgb(0, 0, 255));
        assert!(at(20, 20).a > at(20, 21).a && at(20, 21).a > 0);
        assert_eq!(at(20, 19), at(20, 21));
        assert_eq!(at(18, 20), at(23, 20));
        assert_eq!(at(20, 23).a, 0); // not further than the radius
    }

    #[test]
    fn colours_change_as_the_names_say() {
        let one =
            |c: Rgba, f: Filter| f.apply(&Raster::new(1, 1, c).unwrap(), Rect::new(0, 0, 1, 1))[0];
        let red = Rgba::rgb(255, 0, 0);
        let hue = |hue, saturation, lightness| Filter::Hue {
            hue,
            saturation,
            lightness,
        };
        assert_eq!(one(red, hue(120, 0, 0)), Rgba::rgb(0, 255, 0));
        assert_eq!(one(red, hue(0, -100, 0)), Rgba::rgb(128, 128, 128));
        assert_eq!(one(red, hue(0, 0, 100)), Rgba::WHITE);
        let light = |brightness, contrast| Filter::Brightness {
            brightness,
            contrast,
        };
        let grey = Rgba::rgb(100, 100, 100);
        assert!(one(grey, light(20, 0)).r > 100);
        assert!(one(grey, light(0, 50)).r < 100);
        assert_eq!(one(grey, light(0, -100)).r, 128);
        assert_eq!(one(grey, light(0, 100)).r, 0);
        let levels = Filter::Levels {
            black: 100,
            white: 200,
            middle: 1.0,
        };
        assert_eq!(one(grey, levels).r, 0);
        assert_eq!(
            one(Rgba::rgb(200, 150, 220), levels),
            Rgba::rgb(255, 128, 255)
        );
    }

    #[test]
    fn automatic_levels_use_the_whole_range() {
        let mut r = Raster::new(100, 100, Rgba::rgb(60, 60, 60)).unwrap();
        r.fill_rect(Rect::new(0, 0, 50, 100), Rgba::rgb(180, 180, 180));
        r.set(99, 99, Rgba::WHITE); // a speck
        let found = auto_levels(&histogram(&r, r.bounds()));
        let expected = Filter::Levels {
            black: 60,
            white: 180,
            middle: 1.0,
        };
        assert_eq!(found, expected);
        let plain = Raster::new(9, 9, Rgba::WHITE).unwrap();
        assert_eq!(
            auto_levels(&histogram(&plain, plain.bounds())),
            Filter::LEVELS
        );
    }

    #[test]
    fn pixelate_averages_blocks_also_at_the_edges() {
        let mut r = Raster::new(5, 3, Rgba::BLACK).unwrap();
        r.set(0, 0, Rgba::WHITE);
        r.set(4, 2, Rgba::WHITE);
        let out = Filter::Pixelate { size: 2 }.apply(&r, r.bounds());
        assert_eq!(out[0], Rgba::rgb(64, 64, 64));
        assert_eq!(out[6], out[0]);
        assert_eq!(out[14], Rgba::WHITE); // a block of its own
        assert_eq!(out[2], Rgba::BLACK);
    }
}
