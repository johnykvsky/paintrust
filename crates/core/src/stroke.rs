//! One brush, eraser, spray, shape or text stroke. Coverage is drawn into a mask, then
//! the layer is recomputed from how it was before, so a stroke never darkens itself.

use std::sync::Arc;

use crate::canvas::{Raster, Rect, add_dirty};
use crate::color::{Rgba, mul_255};
use crate::mask::Mask;
use crate::selection::Selection;
use crate::session::pixel;
use crate::shapes::{self, ShapeKind, ShapeStyle};
use crate::stabilizer::Stabilizer;
use crate::toolbox::{MAX_BRUSH, Settings, Tool};

/// Colours and start of a new stroke.
pub(crate) struct Start {
    pub tool: Tool,
    pub layer: usize,
    pub color: Rgba,
    pub other: Rgba,
    /// Eraser with the right button: swap colour 1 for colour 2 (Paint's colour replace).
    pub replace: bool,
    /// What the eraser leaves behind; see-through colours clear the pixels.
    pub erase_to: Rgba,
    pub at: (f32, f32),
    pub seed: u64,
}

pub(crate) struct Stroke {
    pub label: &'static str,
    pub layer: usize,
    /// The layer before the stroke.
    pub before: Raster,
    /// Everything touched so far.
    pub area: Option<Rect>,
    tool: Tool,
    mask: Mask,
    fill_mask: Option<Mask>,
    color: Rgba,
    fill_color: Rgba,
    replace: Option<(Rgba, Rgba, u8)>,
    erase_to: Rgba,
    /// Opacity of the whole stroke, 0..=255.
    strength: u8,
    /// Painting stays inside the selection.
    within: Option<Arc<Selection>>,
    stabilizer: Stabilizer,
    last: Option<(f32, f32)>,
    start: (f32, f32),
    rng: u64,
}

impl Stroke {
    pub fn new(start: Start, before: Raster, within: Option<Arc<Selection>>, s: &Settings) -> Self {
        let (w, h) = (before.width(), before.height());
        let shape = start.tool == Tool::Shape;
        Self {
            label: if shape {
                s.shape.label()
            } else {
                start.tool.label()
            },
            layer: start.layer,
            before,
            area: None,
            tool: start.tool,
            mask: Mask::new(w, h),
            fill_mask: shape.then(|| Mask::new(w, h)),
            color: start.color,
            fill_color: start.other,
            replace: start
                .replace
                .then_some((s.color1, s.color2, s.tolerance.max(8))),
            erase_to: start.erase_to,
            strength: s.strength(),
            within,
            stabilizer: Stabilizer::new(if shape { 0 } else { s.stabilizer }),
            last: None,
            start: start.at,
            rng: 0x9E37_79B9_7F4A_7C15 ^ start.seed,
        }
    }

    /// Continues to `p` and returns the areas of `layer` that changed.
    pub fn extend(
        &mut self,
        layer: &mut Raster,
        p: (f32, f32),
        constrain: bool,
        s: &Settings,
    ) -> [Rect; 2] {
        let touched = if self.tool == Tool::Shape {
            // Shapes are redrawn from scratch on every move.
            let old = self.area.take().unwrap_or_default();
            self.mask.clear_rect(old);
            if let Some(f) = self.fill_mask.as_mut() {
                f.clear_rect(old);
            }
            [old, self.draw_shape(p, constrain, s)]
        } else {
            let to = self.stabilizer.update(p);
            let from = self.last.replace(to).unwrap_or(to);
            [self.draw_segment(from, to, s), Rect::default()]
        };
        for r in touched {
            self.apply(layer, r);
        }
        touched
    }

    /// Replaces everything drawn so far with coverage made elsewhere (text), and
    /// returns the areas of `layer` that changed.
    pub fn restamp(
        &mut self,
        layer: &mut Raster,
        mask: Mask,
        rect: Rect,
        s: &Settings,
    ) -> [Rect; 2] {
        let touched = [self.area.replace(rect).unwrap_or_default(), rect];
        self.mask = mask;
        self.color = s.color1;
        self.strength = s.strength();
        for r in touched {
            self.apply(layer, r);
        }
        touched
    }

    pub fn is_text(&self) -> bool {
        self.tool == Tool::Text
    }

    fn draw_shape(&mut self, p: (f32, f32), constrain: bool, s: &Settings) -> Rect {
        let radius = s.size.clamp(1, MAX_BRUSH) as f32 / 2.0;
        let mut outline = shapes::outline(s.shape, self.start, p, constrain);
        let closed = s.shape.is_closed();
        let mut area = None;
        if let (ShapeKind::LineArrow, [start, end]) = (s.shape, outline.as_mut_slice()) {
            let (head, neck) = shapes::arrow_head(*start, *end, radius * 2.0);
            add_dirty(&mut area, self.mask.fill_polygon(&head, s.pixel_art));
            *end = neck;
        }
        if closed
            && s.shape_style != ShapeStyle::Outline
            && let Some(f) = self.fill_mask.as_mut()
        {
            add_dirty(&mut area, f.fill_polygon(&outline, s.pixel_art));
        }
        if !closed || s.shape_style != ShapeStyle::Fill {
            let next = outline
                .iter()
                .skip(1)
                .chain(outline.first().filter(|_| closed));
            let lines = if s.dashed {
                shapes::dashes(&outline, closed, radius * 2.0)
            } else {
                outline.iter().zip(next).map(|(&a, &b)| (a, b)).collect()
            };
            for (a, b) in lines {
                add_dirty(&mut area, self.mask.capsule(a, b, radius, 1.0, s.pixel_art));
            }
        }
        self.area = area;
        area.unwrap_or_default()
    }

    fn draw_segment(&mut self, a: (f32, f32), b: (f32, f32), s: &Settings) -> Rect {
        let size = s.size.clamp(1, MAX_BRUSH);
        let radius = size as f32 / 2.0;
        let aliased = s.pixel_art || self.tool == Tool::Pencil;
        let r = match self.tool {
            Tool::Pencil if size <= 1 => self.mask.pixel_line(
                (a.0.floor() as i64, a.1.floor() as i64),
                (b.0.floor() as i64, b.1.floor() as i64),
            ),
            Tool::Eraser => {
                let steps = ((b.0 - a.0).abs().max((b.1 - a.1).abs()).ceil() as u32).min(20_000);
                let mut r = None;
                for i in 0..=steps {
                    let t = i as f32 / steps.max(1) as f32;
                    let q = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                    add_dirty(&mut r, self.mask.square(q.0, q.1, size.max(2)));
                }
                r.unwrap_or_default()
            }
            Tool::Spray => self.spray(b, size),
            _ => {
                let hardness = if aliased { 1.0 } else { s.hardness };
                self.mask.capsule(a, b, radius, hardness, aliased)
            }
        };
        add_dirty(&mut self.area, r);
        r
    }

    fn spray(&mut self, at: (f32, f32), size: u32) -> Rect {
        let spread = size as f32 * 1.5 + 2.0;
        let mut r = None;
        for _ in 0..(size / 2).clamp(3, 40) {
            let dist = spread * self.next_random().sqrt();
            let angle = std::f32::consts::TAU * self.next_random();
            let (x, y) = (at.0 + dist * angle.cos(), at.1 + dist * angle.sin());
            if let (Some(x), Some(y)) = (pixel(x), pixel(y)) {
                self.mask.raise(x, y, 255);
                let dot = Rect::new(x, y, 1, 1).clip(self.mask.width(), self.mask.height());
                add_dirty(&mut r, dot);
            }
        }
        r.unwrap_or_default()
    }

    fn next_random(&mut self) -> f32 {
        // xorshift64: deterministic, so the same stroke always sprays the same dots.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 40) as f32 / (1u64 << 24) as f32
    }

    /// The new colour of a pixel covered by `m` (outline or brush) and `m2` (fill of
    /// a shape), painted with `strength`.
    fn shade(&self, base: Rgba, m: u8, m2: u8, strength: u8) -> Rgba {
        match (self.tool, self.replace) {
            (Tool::Eraser, Some((from, to, tolerance))) => {
                if m > 0 && base.distance(from) <= tolerance {
                    to.scaled(mul_255(m, strength)).over(base)
                } else {
                    base
                }
            }
            (Tool::Eraser, None) if self.erase_to.a > 0 => {
                self.erase_to.scaled(mul_255(m, strength)).over(base)
            }
            (Tool::Eraser, None) => base.with_alpha(mul_255(base.a, 255 - mul_255(m, strength))),
            _ => {
                // Mixed first, so the fill never shows through a see-through outline.
                let ink = match (m, m2) {
                    (_, 0) => self.color.scaled(m),
                    (0, _) => self.fill_color.scaled(m2),
                    _ => self.color.scaled(m).over(self.fill_color.scaled(m2)),
                };
                let ink = ink.scaled(strength);
                if ink.a == 0 { base } else { ink.over(base) }
            }
        }
    }

    /// Recomputes `rect` of the layer from its old pixels, the masks and the selection.
    fn apply(&self, layer: &mut Raster, rect: Rect) {
        let mut r = rect.clip(layer.width(), layer.height());
        if let Some(sel) = &self.within {
            r = r.intersect(sel.bounds());
        }
        for y in r.y..r.bottom() {
            let before = self.before.row(y, r.x, r.w);
            let mask = self.mask.row(y, r.x, r.w);
            let row = layer.row_mut(y, r.x, r.w).iter_mut();
            for (x, ((d, &base), &m)) in (r.x..).zip(row.zip(before).zip(mask)) {
                let m2 = self.fill_mask.as_ref().map_or(0, |f| f.get(x, y));
                let selected = self.within.as_ref().map_or(255, |sel| sel.get(x, y));
                *d = self.shade(base, m, m2, mul_255(self.strength, selected));
            }
        }
    }
}
