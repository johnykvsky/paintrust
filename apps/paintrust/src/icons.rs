//! Interface icons (Lucide), kept as one large picture and scaled once to the exact
//! size the screen needs, so they are sharp and cost nothing to draw.

use std::cell::RefCell;

use eframe::egui::{
    self, Color32, ColorImage, Pos2, Rect, TextureHandle, TextureOptions, pos2, vec2,
};
use paintrust_core::canvas::Raster;
use paintrust_core::{image_ops, io};

/// Made by `design/make-icons.sh`, in the order of [`Icon`].
const PICTURE: &[u8] = include_bytes!("../../../assets/icons.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Move,
    SelectRect,
    SelectOval,
    Lasso,
    Wand,
    Brush,
    Pencil,
    Eraser,
    Spray,
    Fill,
    Picker,
    Text,
    Shapes,
    Crop,
    Hand,
    New,
    Open,
    Save,
    Undo,
    Redo,
    Search,
    Eye,
    EyeOff,
    Plus,
    Duplicate,
    Up,
    Down,
    Merge,
    Delete,
    ZoomIn,
    ZoomOut,
    Swap,
}

const COUNT: u32 = Icon::Swap as u32 + 1;

pub struct Icons {
    source: Option<Raster>,
    /// One texture per icon size in screen pixels.
    scaled: RefCell<Vec<(u32, TextureHandle)>>,
}

impl Icons {
    pub fn load() -> Self {
        Self {
            source: io::decode_image(PICTURE).ok(),
            scaled: RefCell::default(),
        }
    }

    /// Draws `icon` around `centre`, `size` points wide.
    pub fn paint(&self, ui: &egui::Ui, icon: Icon, centre: Pos2, size: f32, color: Color32) {
        let scale = ui.pixels_per_point();
        let side = (size * scale).round().max(1.0);
        let Some(texture) = self.texture(ui.ctx(), side as u32) else {
            return;
        };
        let corner = centre - vec2(side, side) / scale / 2.0;
        let snap = |v: f32| (v * scale).round() / scale;
        let rect = Rect::from_min_size(
            pos2(snap(corner.x), snap(corner.y)),
            vec2(side, side) / scale,
        );
        let left = icon as u32 as f32 / COUNT as f32;
        let uv = Rect::from_min_max(pos2(left, 0.0), pos2(left + 1.0 / COUNT as f32, 1.0));
        ui.painter().image(texture, rect, uv, color);
    }

    fn texture(&self, ctx: &egui::Context, side: u32) -> Option<egui::TextureId> {
        let mut scaled = self.scaled.borrow_mut();
        if let Some((_, t)) = scaled.iter().find(|(s, _)| *s == side) {
            return Some(t.id());
        }
        let small = image_ops::resize(self.source.as_ref()?, side * COUNT, side, true).ok()?;
        let size = [small.width() as usize, small.height() as usize];
        let image = ColorImage::from_rgba_unmultiplied(size, &small.to_rgba8());
        let texture = ctx.load_texture("icons", image, TextureOptions::LINEAR);
        let id = texture.id();
        scaled.push((side, texture));
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_holds_every_icon() {
        let source = Icons::load().source.unwrap();
        assert_eq!(source.width(), source.height() * COUNT);
    }
}
