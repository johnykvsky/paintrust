//! The current tool and its settings. Shared by every open picture, so it lives
//! outside [`crate::session::Session`], which holds what belongs to one picture.

use serde::{Deserialize, Serialize};

use crate::color::Rgba;
use crate::commands::Command;
use crate::selection::{MAX_FEATHER, SelectMode};
use crate::shapes::{ShapeKind, ShapeStyle};
use crate::text;

pub const MAX_BRUSH: u32 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    Pencil,
    #[default]
    Brush,
    Eraser,
    Spray,
    Fill,
    Picker,
    Text,
    Shape,
    /// Moves the selected pixels.
    Move,
    SelectRect,
    SelectEllipse,
    Lasso,
    Wand,
    /// Drags a frame around the part of the picture to keep.
    Crop,
    /// Moves the view, not the picture.
    Hand,
}

impl Tool {
    pub fn label(self) -> &'static str {
        match self {
            Tool::Pencil => "Pencil",
            Tool::Brush => "Brush",
            Tool::Eraser => "Eraser",
            Tool::Spray => "Spray",
            Tool::Fill => "Fill",
            Tool::Picker => "Colour picker",
            Tool::Text => "Text",
            Tool::Shape => "Shape",
            Tool::Move => "Move",
            Tool::SelectRect => "Rectangle select",
            Tool::SelectEllipse => "Oval select",
            Tool::Lasso => "Lasso",
            Tool::Wand => "Magic wand",
            Tool::Crop => "Crop",
            Tool::Hand => "Hand",
        }
    }

    /// Tools that change what is selected.
    pub fn selects(self) -> bool {
        matches!(
            self,
            Tool::SelectRect | Tool::SelectEllipse | Tool::Lasso | Tool::Wand
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub color1: Rgba,
    pub color2: Rgba,
    /// Brush / pencil / eraser / outline size in pixels.
    pub size: u32,
    /// 0.0 (soft) ..= 1.0 (hard).
    pub hardness: f32,
    /// How strongly every painting tool covers what's below, 1..=100 percent.
    pub opacity: u8,
    pub shape: ShapeKind,
    pub shape_style: ShapeStyle,
    /// Lines and outlines of shapes are dashed.
    pub dashed: bool,
    /// Fill tolerance, 0..=255.
    pub tolerance: u8,
    /// 0..=100.
    pub stabilizer: u8,
    /// Crisp, aliased drawing for pixel art.
    pub pixel_art: bool,
    /// Font family of the Text tool; empty for the app's default.
    pub font: String,
    pub text_size: f32,
    pub bold: bool,
    pub italic: bool,
    /// Pasted or moved pixels of colour 2 become see-through.
    pub transparent_selection: bool,
    /// Corner handles keep the proportions (Shift does the opposite).
    pub keep_ratio: bool,
    /// Always starts as "New": anything else would surprise after a restart.
    #[serde(skip)]
    pub select_mode: SelectMode,
    /// Soft edge of new selections, in pixels.
    pub feather: u32,
    /// The lasso goes straight from click to click instead of following the mouse.
    pub lasso_corners: bool,
    /// Anti-aliased selection outlines.
    pub smooth_selection: bool,
    /// Magic-wand tolerance, 0..=255.
    pub wand_tolerance: u8,
    /// The wand only takes pixels connected to the clicked one.
    pub wand_connected: bool,
    /// The wand looks at the whole visible picture, not just the active layer.
    pub wand_all_layers: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            color1: Rgba::BLACK,
            color2: Rgba::WHITE,
            size: 5,
            hardness: 0.85,
            opacity: 100,
            shape: ShapeKind::Rectangle,
            shape_style: ShapeStyle::Outline,
            dashed: false,
            tolerance: 0,
            stabilizer: 0,
            pixel_art: false,
            font: String::new(),
            text_size: 32.0,
            bold: false,
            italic: false,
            transparent_selection: false,
            keep_ratio: true,
            select_mode: SelectMode::Replace,
            feather: 0,
            lasso_corners: false,
            smooth_selection: true,
            wand_tolerance: 32,
            wand_connected: true,
            wand_all_layers: false,
        }
    }
}

impl Settings {
    /// Forces every number into its range, for settings that come from a file.
    #[must_use]
    pub fn checked(mut self) -> Self {
        let sane = |v: f32, low: f32, high: f32, other: f32| {
            if v.is_finite() {
                v.clamp(low, high)
            } else {
                other
            }
        };
        // Nothing in the window shows see-through colours, so there are none.
        self.color1.a = 255;
        self.color2.a = 255;
        self.size = self.size.clamp(1, MAX_BRUSH);
        self.opacity = self.opacity.clamp(1, 100);
        self.hardness = sane(self.hardness, 0.0, 1.0, 0.85);
        self.text_size = sane(self.text_size, text::MIN_SIZE, text::MAX_SIZE, 32.0);
        self.stabilizer = self.stabilizer.min(100);
        self.feather = self.feather.min(MAX_FEATHER);
        self
    }

    /// `opacity` on the scale of colours, 0..=255.
    pub(crate) fn strength(&self) -> u8 {
        ((u32::from(self.opacity.min(100)) * 255 + 50) / 100) as u8
    }
}

#[derive(Debug, Clone, Default)]
pub struct Toolbox {
    pub settings: Settings,
    tool: Tool,
    /// Where the colour picker returns to.
    previous: Tool,
    /// Where cropping returns to.
    before_crop: Tool,
}

impl Toolbox {
    pub fn with(settings: Settings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    pub fn tool(&self) -> Tool {
        self.tool
    }

    /// Use [`crate::session::Session::set_tool`] so the picture can finish what it's doing.
    pub(crate) fn switch(&mut self, tool: Tool) {
        if tool == Tool::Picker && self.tool != Tool::Picker {
            self.previous = self.tool;
        }
        if tool == Tool::Crop && self.tool != Tool::Crop {
            self.before_crop = self.tool;
        }
        self.tool = tool;
    }

    pub(crate) fn return_from_picker(&mut self) {
        self.tool = self.previous;
    }

    pub(crate) fn return_from_crop(&mut self) {
        if self.tool == Tool::Crop {
            self.tool = self.before_crop;
        }
    }

    /// Pixels of this colour are left out of moved and pasted pieces.
    pub(crate) fn see_through(&self) -> Option<Rgba> {
        self.settings
            .transparent_selection
            .then_some(self.settings.color2)
    }

    /// Commands that only change settings. Returns false if `command` isn't one.
    pub(crate) fn run(&mut self, command: Command) -> bool {
        let s = &mut self.settings;
        match command {
            Command::SwapColors => std::mem::swap(&mut s.color1, &mut s.color2),
            Command::SizeUp => s.size = (s.size + (s.size / 4).max(1)).min(MAX_BRUSH),
            Command::SizeDown => s.size = s.size.saturating_sub((s.size / 5).max(1)).max(1),
            Command::StabilizerOff => s.stabilizer = 0,
            Command::StabilizerLow => s.stabilizer = 25,
            Command::StabilizerMedium => s.stabilizer = 50,
            Command::StabilizerHigh => s.stabilizer = 80,
            _ => return false,
        }
        true
    }

    /// Whether a toggle-style command is currently on (menu check marks).
    pub fn is_checked(&self, command: Command) -> Option<bool> {
        let s = &self.settings;
        if let Some(tool) = tool_of(command) {
            return Some(self.tool == tool);
        }
        let shape = |k: ShapeKind| self.tool == Tool::Shape && s.shape == k;
        Some(match command {
            Command::ToolLine => shape(ShapeKind::Line),
            Command::ToolRectangle => shape(ShapeKind::Rectangle),
            Command::ToolEllipse => shape(ShapeKind::Ellipse),
            Command::Crop => self.tool == Tool::Crop,
            Command::PixelArt => s.pixel_art,
            Command::StabilizerOff => s.stabilizer == 0,
            Command::StabilizerLow => s.stabilizer == 25,
            Command::StabilizerMedium => s.stabilizer == 50,
            Command::StabilizerHigh => s.stabilizer == 80,
            _ => return None,
        })
    }
}

pub(crate) fn tool_of(command: Command) -> Option<Tool> {
    Some(match command {
        Command::ToolPencil => Tool::Pencil,
        Command::ToolBrush => Tool::Brush,
        Command::ToolEraser => Tool::Eraser,
        Command::ToolSpray => Tool::Spray,
        Command::ToolFill => Tool::Fill,
        Command::ToolPicker => Tool::Picker,
        Command::ToolText => Tool::Text,
        Command::ToolMove => Tool::Move,
        Command::ToolSelectRect => Tool::SelectRect,
        Command::ToolSelectEllipse => Tool::SelectEllipse,
        Command::ToolLasso => Tool::Lasso,
        Command::ToolWand => Tool::Wand,
        Command::ToolHand => Tool::Hand,
        Command::ToolShape => Tool::Shape,
        _ => return None,
    })
}
