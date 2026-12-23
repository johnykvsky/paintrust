//! Text tool rendering. The caller supplies the font files' bytes (the app reads
//! fonts the computer already has), so no fonts ship inside Paintrust.

use ab_glyph::{
    Font, FontRef, GlyphId, Outline, OutlineCurve, OutlinedGlyph, Point, PxScale, ScaleFont,
    VariableFont, point,
};

use crate::canvas::{Rect, add_dirty};
use crate::error::{Error, Result};
use crate::mask::Mask;

/// Longest text one placement may contain.
pub const MAX_CHARS: usize = 10_000;
pub const MIN_SIZE: f32 = 4.0;
pub const MAX_SIZE: f32 = 1000.0;

/// How far slanted letters lean when a font has no italics of its own.
const SLANT: f32 = 0.21;

/// A font file, and which styles are already part of its letters.
#[derive(Debug, Clone, Copy)]
pub struct Face<'a> {
    pub data: &'a [u8],
    /// Which font of a collection (`.ttc`) to use.
    pub index: u32,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub aliased: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Layout {
    /// The pixels that got ink.
    pub painted: Rect,
    /// Width and height of all lines, also outside the picture.
    pub size: (f32, f32),
}

/// One usable font, with what has to be added to get the wanted style.
struct Loaded<'a> {
    font: FontRef<'a>,
    embolden: bool,
    slant: bool,
}

fn load<'a>(face: &Face<'a>, style: &Style) -> Option<Loaded<'a>> {
    let mut font = FontRef::try_from_slice_and_index(face.data, face.index).ok()?;
    // Variable fonts have every weight in one file.
    let variable = font.set_variation(b"wght", if style.bold { 700.0 } else { 400.0 });
    Some(Loaded {
        font,
        embolden: style.bold && !face.bold && !variable,
        slant: style.italic && !face.italic,
    })
}

/// Draws `text` with its top-left at `origin` into `mask`. Lines break on `\n`.
/// Letters missing from the first font come from the next one that has them.
pub fn render(
    mask: &mut Mask,
    faces: &[Face<'_>],
    text: &str,
    origin: (f32, f32),
    style: &Style,
) -> Result<Layout> {
    let fonts: Vec<_> = faces.iter().filter_map(|f| load(f, style)).collect();
    let main = fonts
        .first()
        .ok_or_else(|| Error::Format("that font file could not be read".into()))?;
    let size = if style.size.is_finite() {
        style.size.clamp(MIN_SIZE, MAX_SIZE)
    } else {
        24.0
    };
    let scale = PxScale::from(size);
    let metrics = main.font.as_scaled(scale);
    let line_height = metrics.height() + metrics.line_gap();
    // Fake bold: the letter again, slightly to the right.
    let thicken = (size / 24.0).max(1.0);
    let mut painted = None;
    let mut width = 0.0_f32;
    let mut lines = 0;

    let text: String = text.chars().take(MAX_CHARS).collect();
    for (row, line) in text.split('\n').enumerate() {
        lines = row + 1;
        // On a whole pixel, so letters stand sharp.
        let baseline = (origin.1 + metrics.ascent() + line_height * row as f32).round();
        let mut x = origin.0;
        let mut prev: Option<(usize, GlyphId)> = None;
        for c in line.chars().filter(|c| !c.is_control()) {
            let found = fonts
                .iter()
                .enumerate()
                .map(|(i, f)| (i, f, f.font.glyph_id(c)))
                .find(|(_, _, id)| id.0 != 0);
            let (i, used, id) = found.unwrap_or((0, main, GlyphId(0)));
            let scaled = used.font.as_scaled(scale);
            if let Some((_, p)) = prev.filter(|(font, _)| *font == i) {
                x += scaled.kern(p, id);
            }
            let start = x;
            x += scaled.h_advance(id);
            let extra = if used.embolden { thicken } else { 0.0 };
            x += extra;
            prev = Some((i, id));
            let Some(mut outline) = used.font.outline(id) else {
                continue; // a space
            };
            if used.slant {
                slant(&mut outline);
            }
            let copies = extra.ceil() as u32 + 1;
            for n in 0..copies {
                let shift = extra * n as f32 / (copies - 1).max(1) as f32;
                let glyph = id.with_scale_and_position(scale, point(start + shift, baseline));
                let shape = OutlinedGlyph::new(glyph, outline.clone(), scaled.scale_factor());
                if let Some(r) = stamp(mask, &shape, style.aliased) {
                    add_dirty(&mut painted, r);
                }
            }
        }
        width = width.max(x - origin.0);
    }
    Ok(Layout {
        painted: painted.unwrap_or_default(),
        size: (width, line_height * lines as f32),
    })
}

/// Raises the mask where the letter covers it and returns that area.
fn stamp(mask: &mut Mask, shape: &OutlinedGlyph, aliased: bool) -> Option<Rect> {
    let (w, h) = (mask.width(), mask.height());
    let b = shape.px_bounds();
    let area = Rect::from_bounds(b.min.x, b.min.y, b.max.x, b.max.y, w, h);
    if b.max.x <= 0.0 || b.max.y <= 0.0 || b.min.x >= w as f32 || b.min.y >= h as f32 {
        return None;
    }
    let (left, top) = (b.min.x as i64, b.min.y as i64);
    shape.draw(|gx, gy, cover| {
        let (x, y) = (left + i64::from(gx), top + i64::from(gy));
        if x < 0 || y < 0 || x >= i64::from(w) || y >= i64::from(h) {
            return;
        }
        let value = match aliased {
            true if cover >= 0.5 => 255,
            true => 0,
            false => (cover.clamp(0.0, 1.0) * 255.0).round() as u8,
        };
        if value > 0 {
            mask.raise(x as u32, y as u32, value);
        }
    });
    Some(area)
}

fn slant(outline: &mut Outline) {
    let lean = |p: &mut Point| p.x += p.y * SLANT;
    for curve in &mut outline.curves {
        match curve {
            OutlineCurve::Line(a, b) => [a, b].into_iter().for_each(lean),
            OutlineCurve::Quad(a, b, c) => [a, b, c].into_iter().for_each(lean),
            OutlineCurve::Cubic(a, b, c, d) => [a, b, c, d].into_iter().for_each(lean),
        }
    }
    let b = &mut outline.bounds;
    let (low, high) = (b.min.y.min(b.max.y), b.min.y.max(b.max.y));
    b.min.x += low * SLANT;
    b.max.x += high * SLANT;
}

#[cfg(test)]
mod tests {
    use super::*;
    use epaint_default_fonts::{HACK_REGULAR, NOTO_EMOJI_REGULAR};

    const PLAIN: Style = Style {
        size: 40.0,
        bold: false,
        italic: false,
        aliased: false,
    };

    fn face(data: &[u8]) -> Face<'_> {
        Face {
            data,
            index: 0,
            bold: false,
            italic: false,
        }
    }

    fn draw(text: &str, faces: &[Face<'_>], style: Style) -> (Mask, Layout) {
        let mut m = Mask::new(400, 120);
        let layout = render(&mut m, faces, text, (20.0, 5.0), &style).unwrap();
        (m, layout)
    }

    fn ink(m: &Mask) -> u64 {
        (0..m.height())
            .flat_map(|y| m.row(y, 0, m.width()))
            .map(|v| u64::from(*v))
            .sum()
    }

    /// Average x of the ink in the rows `from..to`.
    fn middle(m: &Mask, from: u32, to: u32) -> f64 {
        let (mut sum, mut total) = (0.0, 0.0);
        for y in from..to {
            for (x, v) in m.row(y, 0, m.width()).iter().enumerate() {
                sum += x as f64 * f64::from(*v);
                total += f64::from(*v);
            }
        }
        sum / total
    }

    #[test]
    fn lines_size_and_clipping() {
        let hack = [face(HACK_REGULAR)];
        let (_, one) = draw("Hi", &hack, PLAIN);
        let (m, two) = draw("Hi\nżółw", &hack, PLAIN);
        assert!((two.size.1 - one.size.1 * 2.0).abs() < 0.01);
        assert!(two.size.0 > one.size.0 && two.painted.bottom() > one.painted.bottom());
        // Everything with ink lies in the reported area.
        for y in 0..m.height() {
            for x in 0..m.width() {
                let r = two.painted;
                let inside = x >= r.x && x < r.right() && y >= r.y && y < r.bottom();
                assert!(inside || m.get(x, y) == 0);
            }
        }
        let mut m = Mask::new(50, 50);
        for at in [(-500.0, 5000.0), (-20.0, -20.0), (45.0, 45.0)] {
            render(&mut m, &hack, "off", at, &PLAIN).unwrap();
        }
        let empty = render(&mut m, &hack, "", (0.0, 0.0), &PLAIN).unwrap();
        assert!(empty.painted.is_empty() && empty.size.1 > 0.0);
    }

    #[test]
    fn bold_and_italic_work_without_special_fonts() {
        let hack = [face(HACK_REGULAR)];
        let (plain, _) = draw("III", &hack, PLAIN);
        let bold = Style {
            bold: true,
            ..PLAIN
        };
        assert!(ink(&draw("III", &hack, bold).0) > ink(&plain) * 5 / 4);
        let italic = Style {
            italic: true,
            ..PLAIN
        };
        let (leaning, layout) = draw("III", &hack, italic);
        let r = layout.painted;
        let lean = |m: &Mask| middle(m, r.y, r.y + 6) - middle(m, r.bottom() - 6, r.bottom());
        assert!(lean(&plain).abs() < 1.0, "{}", lean(&plain));
        assert!(lean(&leaning) > 3.0, "{}", lean(&leaning));
        // Fonts that already have the style are left alone.
        let ready = Face {
            bold: true,
            ..face(HACK_REGULAR)
        };
        assert_eq!(ink(&draw("III", &[ready], bold).0), ink(&plain));
    }

    #[test]
    fn missing_letters_come_from_the_next_font() {
        let (alone, _) = draw("😀", &[face(HACK_REGULAR)], PLAIN);
        let both = [face(HACK_REGULAR), face(NOTO_EMOJI_REGULAR)];
        let (helped, _) = draw("😀", &both, PLAIN);
        let (emoji, _) = draw("😀", &[face(NOTO_EMOJI_REGULAR)], PLAIN);
        assert_ne!(ink(&helped), ink(&alone));
        assert_eq!(ink(&helped), ink(&emoji));
    }

    #[test]
    fn bad_font_is_an_error() {
        let mut m = Mask::new(10, 10);
        let bad = [face(b"not a font")];
        assert!(render(&mut m, &bad, "x", (0.0, 0.0), &PLAIN).is_err());
        assert!(render(&mut m, &[], "x", (0.0, 0.0), &PLAIN).is_err());
    }
}
