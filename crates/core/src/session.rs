//! Editing one picture: its layers, what's selected and its undo history. The app
//! forwards mouse events and command ids here, with the shared [`Toolbox`]; tests
//! drive exactly the same code.

use std::path::PathBuf;
use std::sync::Arc;

use crate::canvas::{Raster, Rect, check_size};
use crate::color::Rgba;
use crate::commands::Command;
use crate::document::{Document, Layer};
use crate::error::{Error, Result};
use crate::filters::{self, Filter};
use crate::history::{Change, History, Step};
use crate::image_ops::{self, Rotation};
use crate::io::{FileKind, Stamp};
use crate::mask::Mask;
use crate::selection::{Edge, SelectMode, Selection, placed_rect};
use crate::shapes::{self, ShapeKind};
use crate::stroke::{Start, Stroke};
use crate::toolbox::{Settings, Tool, Toolbox, tool_of};
use crate::transform::{Handle, TransformBox};
use crate::{fill, text};

pub const DEFAULT_WIDTH: u32 = 1280;
pub const DEFAULT_HEIGHT: u32 = 720;

const MOVE_OUTLINE: &str = "Move outline";

type Selected = Option<Arc<Selection>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    /// Left mouse button: colour 1.
    Primary,
    /// Right mouse button: colour 2.
    Secondary,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
}

/// What the app should do after a mouse press.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Feedback {
    None,
    /// Show a text box at this picture position.
    PlaceText((f32, f32)),
    /// The colour picker changed a colour.
    Picked(Rgba),
}

/// The selection outline: `edges` are relative to `origin`.
#[derive(Debug, Clone, Copy)]
pub struct Outline<'a> {
    pub origin: (i64, i64),
    pub size: (u32, u32),
    pub edges: &'a [Edge],
}

/// Selected or pasted pixels while they are being moved, scaled or turned.
struct Floating {
    label: &'static str,
    /// The pixels as they were picked up; `piece` is always made from these.
    original: Raster,
    /// Which of the original pixels count as selected.
    shape: Selection,
    place: TransformBox,
    /// What is drawn now, with its top-left at `corner`.
    piece: Raster,
    corner: (i64, i64),
    smooth: bool,
    layer: usize,
    /// The layer before the pixels were lifted (for undo).
    origin: Raster,
    /// The layer with the hole left behind (redrawn under the piece as it moves).
    base: Raster,
    source: Rect,
    drawn: Rect,
    /// Lifted pixels that were never moved go back exactly as they were.
    changed: bool,
    /// Nothing was selected, so the whole layer moves and nothing is selected after.
    whole: bool,
}

impl Floating {
    /// Redraws the piece where it is now and returns the area that changed.
    fn draw(&mut self, layer: &mut Raster) -> Rect {
        let old = self.drawn;
        layer.write_rect(old, &self.base.read_rect(old));
        self.drawn = layer.draw(&self.piece, self.corner.0, self.corner.1, true, None);
        old.union(self.drawn)
    }

    /// Moves to `place`, making new pixels only if the size or angle changed.
    fn put(&mut self, place: TransformBox, smooth: bool) -> Result<()> {
        if place.size == self.place.size && place.angle == self.place.angle && place.angle == 0.0 {
            let c = place.point(-1.0, -1.0);
            self.corner = (c.0.round() as i64, c.1.round() as i64);
        } else {
            (self.piece, self.corner) = place.render(&self.original, smooth)?;
            self.smooth = smooth;
        }
        self.place = place;
        self.changed = true;
        Ok(())
    }

    fn resized(&self) -> bool {
        self.place.angle != 0.0
            || self.place.size != (self.original.width(), self.original.height())
    }

    /// What is selected once the piece is put down on a `w` × `h` picture.
    fn landed(&self, w: u32, h: u32) -> Option<Selection> {
        let (x, y) = self.corner;
        if !self.resized() {
            return self.shape.placed(x, y, w, h);
        }
        let shape = self
            .shape
            .transformed(|r| Ok(self.place.render(r, self.smooth)?.0))
            .ok()??;
        let b = shape.bounds();
        shape.placed(x + i64::from(b.x), y + i64::from(b.y), w, h)
    }
}

/// An adjustment being tried out; the layer shows its preview.
struct Adjusting {
    layer: usize,
    area: Arc<Selection>,
    original: Raster,
}

enum Drag {
    /// Drawing a new selection.
    Select {
        tool: Tool,
        mode: SelectMode,
        points: Vec<(f32, f32)>,
        /// Shift also means "add", so it only makes squares once pressed again.
        square_ready: bool,
        square: bool,
    },
    /// Selecting from click to click. Unlike the others this lasts while no button is
    /// pressed.
    Corners {
        mode: SelectMode,
        points: Vec<(f32, f32)>,
        /// Where the next corner would go.
        next: (f32, f32),
    },
    /// Moving the selection's outline without its pixels. Without any movement it's
    /// an ordinary click.
    Outline {
        grab: (f32, f32),
        offset: (i64, i64),
    },
    /// Moving, scaling or turning the floating piece, or the crop frame.
    Place {
        crop: bool,
        handle: Option<Handle>,
        grab: (f32, f32),
        start: TransformBox,
    },
}

pub struct Session {
    pub doc: Document,
    pub path: Option<PathBuf>,
    history: History,
    stroke: Option<Stroke>,
    selection: Selected,
    floating: Option<Floating>,
    drag: Option<Drag>,
    /// What cropping would keep, while the Crop tool is active.
    frame: Option<TransformBox>,
    /// A layer whose opacity is being changed, and what it was before.
    fading: Option<(usize, f32)>,
    adjusting: Option<Adjusting>,
    dirty: Vec<Rect>,
    /// The picture (see [`History::picture`]) that is in the file at `path`.
    saved: Option<u64>,
    /// The picture that is in some file, but with its layers merged.
    exported: Option<u64>,
    /// The file at `path` as this session last read or wrote it.
    pub on_disk: Option<Stamp>,
    /// Chosen for this picture when it was saved as JPEG.
    pub jpeg_quality: Option<u8>,
    /// The picture had see-through parts when it was opened, so erasing makes more.
    see_through: bool,
    /// Goes up with every change to the picture.
    revision: u64,
    strokes_started: u64,
}

impl Default for Session {
    fn default() -> Self {
        let doc = Document::new(DEFAULT_WIDTH, DEFAULT_HEIGHT, Rgba::WHITE)
            .unwrap_or_else(|_| Document::from_raster(fallback_raster()));
        Self::new(doc, None)
    }
}

/// A 1×1 picture, used only if even the default canvas can't be allocated.
fn fallback_raster() -> Raster {
    Raster::from_rgba8(1, 1, &[255, 255, 255, 255]).unwrap_or_else(|_| fallback_raster())
}

impl Session {
    pub fn new(doc: Document, path: Option<PathBuf>) -> Self {
        let bounds = doc.bounds();
        let see_through = has_see_through_bottom(&doc);
        Self {
            see_through,
            doc,
            path,
            history: History::default(),
            stroke: None,
            selection: None,
            floating: None,
            drag: None,
            frame: None,
            fading: None,
            adjusting: None,
            dirty: vec![bounds],
            saved: Some(0),
            exported: None,
            on_disk: None,
            jpeg_quality: None,
            revision: 0,
            strokes_started: 0,
        }
    }

    // ---- State the app reads ---------------------------------------------------

    pub fn is_modified(&self) -> bool {
        let fading = self
            .fading
            .is_some_and(|(i, old)| self.doc.layer(i).is_some_and(|l| l.opacity != old));
        fading || self.saved != Some(self.history.picture())
    }

    /// Changes whenever the picture does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn mark_modified(&mut self) {
        self.revision += 1;
    }

    /// A picture that was open when the program stopped: it still has to be saved.
    pub fn recovered(doc: Document, path: Option<PathBuf>) -> Self {
        Self {
            saved: None,
            ..Self::new(doc, path)
        }
    }

    /// Saved with merged layers: they still exist only here, so the picture stays
    /// unsaved. A project stays the file to save to.
    pub fn mark_exported(&mut self, path: PathBuf) {
        self.exported = Some(self.history.picture());
        let is_project = |p: &PathBuf| FileKind::from_path(p).is_some_and(FileKind::keeps_layers);
        if !self.path.as_ref().is_some_and(is_project) {
            self.on_disk = Stamp::of(&path);
            self.path = Some(path);
            self.saved = None;
        }
    }

    /// Everything is in a file except the separate layers.
    pub fn only_layers_unsaved(&self) -> bool {
        self.is_modified() && self.exported == Some(self.history.picture())
    }

    /// Whether another program has written to this picture's file.
    pub fn changed_on_disk(&self) -> bool {
        let now = self.path.as_deref().and_then(Stamp::of);
        self.on_disk.is_some() && now.is_some() && now != self.on_disk
    }

    pub fn mark_saved(&mut self, path: PathBuf) {
        self.on_disk = Stamp::of(&path);
        self.path = Some(path);
        self.saved = Some(self.history.picture());
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    /// Areas the app must redraw since the last call.
    pub fn take_dirty(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.dirty)
    }

    fn touch(&mut self, rect: Rect) {
        push_rect(&mut self.dirty, rect);
    }

    fn touch_all(&mut self) {
        self.dirty.clear();
        self.dirty.push(self.doc.bounds());
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some() || self.floating.is_some()
    }

    /// The edge of what's selected, or of the piece being moved.
    pub fn selection_outline(&self) -> Option<Outline<'_>> {
        if let Some(f) = &self.floating {
            // Once scaled or turned, the box with handles shows where it is.
            let edges = if f.resized() { &[] } else { f.shape.edges() };
            return Some(Outline {
                origin: f.corner,
                size: f.place.size,
                edges,
            });
        }
        let (dx, dy) = match self.drag {
            // About to be replaced.
            Some(
                Drag::Select {
                    mode: SelectMode::Replace,
                    ..
                }
                | Drag::Corners {
                    mode: SelectMode::Replace,
                    ..
                },
            ) => return None,
            Some(Drag::Outline { offset, .. }) => offset,
            _ => (0, 0),
        };
        let sel = self.selection.as_ref()?;
        let b = sel.bounds();
        Some(Outline {
            origin: (i64::from(b.x) + dx, i64::from(b.y) + dy),
            size: (b.w, b.h),
            edges: sel.edges(),
        })
    }

    /// The selection being drawn right now, as a closed line.
    pub fn drag_outline(&self) -> Option<Vec<(f32, f32)>> {
        match self.drag.as_ref()? {
            Drag::Select {
                tool: Tool::Crop, ..
            } => None, // see `crop_box`
            Drag::Select {
                tool,
                points,
                square,
                ..
            } => drag_shape(*tool, points, *square),
            Drag::Corners { points, next, .. } => {
                Some(points.iter().chain([next]).copied().collect())
            }
            Drag::Outline { .. } | Drag::Place { .. } => None,
        }
    }

    pub fn is_moving_outline(&self) -> bool {
        matches!(self.drag, Some(Drag::Outline { .. }))
    }

    /// The corners clicked so far, while selecting from click to click.
    pub fn corners(&self) -> Option<&[(f32, f32)]> {
        match self.drag.as_ref()? {
            Drag::Corners { points, .. } => Some(points),
            _ => None,
        }
    }

    /// The frame around what cropping would keep, also while it's being drawn.
    pub fn crop_box(&self) -> Option<TransformBox> {
        if let Some(Drag::Select {
            tool: Tool::Crop,
            points,
            square,
            ..
        }) = &self.drag
        {
            return crop_frame(points, *square);
        }
        self.frame
    }

    /// Whether Enter and Esc have something to finish or cancel.
    pub fn is_unfinished(&self, tools: &Toolbox) -> bool {
        self.is_floating()
            || self.corners().is_some()
            || tools.tool() == Tool::Crop
            || self.stroke.as_ref().is_some_and(|s| !s.is_text())
            || matches!(self.drag, Some(Drag::Select { .. } | Drag::Outline { .. }))
    }

    /// Whether painting at `p` would show: nothing is selected, or `p` is.
    pub fn can_paint(&self, p: (f32, f32)) -> bool {
        self.selection.as_ref().is_none_or(|s| {
            let at = pixel(p.0).zip(pixel(p.1));
            at.is_some_and(|(x, y)| s.get(x, y) > 0)
        })
    }

    // ---- Commands ----------------------------------------------------------------

    /// Runs a command that needs no dialog. Returns `Ok(false)` for commands the app
    /// handles itself (files, clipboard, zoom, dialogs).
    pub fn run(&mut self, tools: &mut Toolbox, command: Command) -> Result<bool> {
        if let Some(tool) = tool_of(command) {
            self.set_tool(tools, tool);
            return Ok(true);
        }
        if tools.run(command) {
            return Ok(true);
        }
        let active = self.doc.active_index();
        match command {
            Command::Undo => self.undo(),
            Command::Redo => self.redo(),
            Command::SelectAll => self.select_all(),
            Command::Deselect => self.deselect(),
            Command::Apply => self.finish(tools)?,
            Command::CancelMove => self.cancel(tools),
            Command::EnlargeToFit => self.enlarge_to_fit(tools)?,
            Command::InvertSelection => self.invert_selection(),
            Command::DeleteSelection => self.delete_selection(tools)?,
            Command::Crop => self.crop(tools)?,
            Command::TrimBorders => self.trim_borders()?,
            Command::RotateRight => self.rotate(tools, Rotation::Right90)?,
            Command::RotateLeft => self.rotate(tools, Rotation::Left90)?,
            Command::Rotate180 => self.rotate(tools, Rotation::Half)?,
            Command::FlipVertical => self.flip(tools, false)?,
            Command::FlipHorizontal => self.flip(tools, true)?,
            Command::InvertColors => self.invert_colours()?,
            Command::LayerNew => {
                self.layer_op("New layer", (active + 1, 0, 1), Document::add_layer)?;
            }
            Command::LayerDuplicate => {
                let change = (active + 1, 0, 1);
                self.layer_op("Duplicate layer", change, Document::duplicate_layer)?;
            }
            Command::LayerDelete => {
                self.layer_op("Delete layer", (active, 1, 0), Document::delete_layer)?;
            }
            Command::LayerMergeDown => {
                let change = (active.saturating_sub(1), 2, 1);
                self.layer_op("Merge down", change, Document::merge_down)?;
            }
            Command::LayerFlatten => {
                let change = (0, self.doc.layers().len(), 1);
                self.layer_op("Flatten all", change, Document::flatten_layers)?;
            }
            Command::LayerUp => self.move_layer(true)?,
            Command::LayerDown => self.move_layer(false)?,
            Command::ToolLine => self.set_shape(tools, ShapeKind::Line),
            Command::ToolRectangle => self.set_shape(tools, ShapeKind::Rectangle),
            Command::ToolEllipse => self.set_shape(tools, ShapeKind::Ellipse),
            Command::PixelArt => {
                tools.settings.pixel_art = !tools.settings.pixel_art;
                if tools.settings.pixel_art {
                    tools.settings.size = 1;
                    self.set_tool(tools, Tool::Pencil);
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn set_tool(&mut self, tools: &mut Toolbox, tool: Tool) {
        self.finish_stroke();
        self.drag = None;
        self.frame = None;
        if tool != Tool::Move {
            self.commit_floating();
        }
        tools.switch(tool);
    }

    pub fn set_shape(&mut self, tools: &mut Toolbox, kind: ShapeKind) {
        tools.settings.shape = kind;
        self.set_tool(tools, Tool::Shape);
    }

    // ---- Mouse --------------------------------------------------------------------

    pub fn pointer_down(
        &mut self,
        tools: &mut Toolbox,
        p: (f32, f32),
        button: Button,
        mods: Mods,
    ) -> Feedback {
        self.finish_stroke();
        if self.can_move_outline(tools, p, mods) {
            self.drag = Some(Drag::Outline {
                grab: p,
                offset: (0, 0),
            });
            return Feedback::None;
        }
        match tools.tool() {
            Tool::Picker => {
                let sample = |s: &Self| s.doc.sample(pixel(p.0)?, pixel(p.1)?);
                // An empty spot has no colour to pick.
                let Some(c) = sample(self).filter(|c| c.a > 0) else {
                    return Feedback::None;
                };
                let c = c.with_alpha(255);
                match button {
                    Button::Primary => tools.settings.color1 = c,
                    Button::Secondary => tools.settings.color2 = c,
                }
                tools.return_from_picker();
                return Feedback::Picked(c);
            }
            Tool::Text => {
                self.commit_floating();
                self.begin_text(tools, p);
                return Feedback::PlaceText(p);
            }
            Tool::Hand => {} // the app moves the view
            Tool::Fill => self.fill_at(tools, p, button, mods.shift),
            Tool::Move => self.start_move(tools, p),
            Tool::Wand => self.wand_at(tools, p, mods),
            Tool::Lasso if tools.settings.lasso_corners => self.add_corner(tools, p, mods),
            Tool::Crop if self.frame.is_some_and(|f| f.holds(p)) => {
                self.start_frame(None, p);
            }
            tool @ (Tool::SelectRect | Tool::SelectEllipse | Tool::Lasso | Tool::Crop) => {
                self.frame = None;
                self.commit_floating();
                self.drag = Some(Drag::Select {
                    tool,
                    mode: mode_for(tools, mods),
                    points: vec![p],
                    square_ready: !mods.shift,
                    square: false,
                });
            }
            tool => self.begin_stroke(tools, tool, p, button, mods),
        }
        Feedback::None
    }

    pub fn pointer_move(&mut self, tools: &Toolbox, p: (f32, f32), mods: Mods) {
        if self.stroke.is_some() {
            self.extend_stroke(tools, p, mods.shift);
            return;
        }
        match self.drag.as_mut() {
            Some(Drag::Select {
                tool,
                points,
                square_ready,
                square,
                ..
            }) => {
                *square_ready |= !mods.shift;
                *square = *square_ready && mods.shift;
                if *tool != Tool::Lasso {
                    points.truncate(1);
                }
                if p.0.is_finite() && p.1.is_finite() && points.last() != Some(&p) {
                    points.push(p);
                }
            }
            Some(Drag::Corners { next, .. }) => {
                if p.0.is_finite() && p.1.is_finite() {
                    *next = p;
                }
            }
            Some(Drag::Outline { grab, offset }) => {
                let whole = |v: f32| v.round().clamp(-1e6, 1e6) as i64; // NaN becomes 0
                *offset = (whole(p.0 - grab.0), whole(p.1 - grab.1));
            }
            Some(&mut Drag::Place {
                crop,
                handle,
                grab,
                start,
            }) => {
                if !p.0.is_finite() || !p.1.is_finite() {
                    return;
                }
                let wide = |p: (f32, f32)| (f64::from(p.0), f64::from(p.1));
                let (from, to) = (wide(grab), wide(p));
                let place = match handle {
                    None => TransformBox {
                        centre: (
                            start.centre.0 + (to.0 - from.0).round(),
                            start.centre.1 + (to.1 - from.1).round(),
                        ),
                        ..start
                    },
                    Some(Handle::Scale(x, y)) => {
                        let keep = mods.shift != (tools.settings.keep_ratio && !crop);
                        start.scaled((x, y), from, to, keep)
                    }
                    Some(Handle::Rotate) => start.rotated(from, to, mods.shift),
                };
                if crop {
                    self.frame = Some(place);
                } else {
                    // Sizes are limited, so this only fails when memory runs out.
                    let _ = self.place_floating(tools, place);
                }
            }
            None => {}
        }
    }

    pub fn pointer_up(&mut self, tools: &Toolbox, p: (f32, f32), mods: Mods) {
        self.pointer_move(tools, p, mods);
        self.finish_stroke();
        match self.drag.take() {
            Some(Drag::Select {
                tool: Tool::Crop,
                points,
                square,
                ..
            }) => {
                self.frame = crop_frame(&points, square);
                self.trim_frame();
            }
            Some(Drag::Select {
                tool,
                mode,
                points,
                square,
                ..
            }) => {
                let new = drag_shape(tool, &points, square)
                    .and_then(|outline| self.selection_from(tools, tool, &outline));
                self.select(tools, new, mode, tool.label());
            }
            Some(Drag::Outline {
                grab,
                offset: (0, 0),
            }) => match tools.tool() {
                Tool::Wand => self.wand_at(tools, grab, mods),
                Tool::Lasso if tools.settings.lasso_corners => self.add_corner(tools, grab, mods),
                _ => self.deselect(),
            },
            Some(Drag::Outline { offset, .. }) => self.move_outline(offset),
            Some(Drag::Place { crop: true, .. }) => self.trim_frame(),
            Some(corners @ Drag::Corners { .. }) => self.drag = Some(corners),
            // Only a click: there is nothing to put down.
            Some(Drag::Place { .. }) if self.floating.as_ref().is_some_and(|f| !f.changed) => {
                self.commit_floating();
            }
            Some(Drag::Place { .. }) | None => {}
        }
    }

    /// Moves what the tool works on by whole pixels: selected pixels or the layer, the
    /// selection's outline, or the crop frame. Outline and frame stop at the border.
    pub fn nudge(&mut self, tools: &Toolbox, dx: i32, dy: i32) {
        if self.stroke.is_some() || self.drag.is_some() {
            return;
        }
        let (w, h) = (self.doc.width(), self.doc.height());
        let stop = |b: Rect| {
            let limit = |d: i32, from: u32, to: u32, size: u32| {
                i64::from(d).clamp(-i64::from(from), i64::from(size.saturating_sub(to)))
            };
            (limit(dx, b.x, b.right(), w), limit(dy, b.y, b.bottom(), h))
        };
        let moved = |b: TransformBox, (dx, dy): (i64, i64)| TransformBox {
            centre: (b.centre.0 + dx as f64, b.centre.1 + dy as f64),
            ..b
        };
        match tools.tool() {
            Tool::Move => {
                self.lift_something(tools);
                if let Some(b) = self.transform_box(tools) {
                    let _ = self.place_floating(tools, moved(b, (dx.into(), dy.into())));
                }
            }
            Tool::Crop => {
                self.frame = self.frame.map(|f| moved(f, stop(self.inside(&f))));
            }
            tool if tool.selects() => {
                self.commit_floating();
                let Some(old) = self.selection.clone() else {
                    return;
                };
                let b = old.bounds();
                let by = stop(b);
                if by == (0, 0) {
                    return;
                }
                let new = old.placed(i64::from(b.x) + by.0, i64::from(b.y) + by.1, w, h);
                self.selection = new.map(Arc::new);
                let selected = self.selection.as_ref();
                if !self.history.extend_selection_step(MOVE_OUTLINE, selected) {
                    self.push_selection(MOVE_OUTLINE, Some(old));
                }
            }
            _ => {}
        }
    }

    /// Enter: puts down moved pixels, closes the lasso, or crops.
    fn finish(&mut self, tools: &mut Toolbox) -> Result<()> {
        if self.corners().is_some() {
            self.finish_corners(tools);
        } else if tools.tool() == Tool::Crop {
            self.crop(tools)?;
        } else {
            self.commit_floating();
        }
        Ok(())
    }

    /// Esc: forgets what `finish` would have finished.
    fn cancel(&mut self, tools: &mut Toolbox) {
        let selecting = matches!(self.drag, Some(Drag::Select { .. } | Drag::Outline { .. }));
        if self.stroke.is_some() {
            self.take_back_stroke();
        } else if self.corners().is_some() || (selecting && tools.tool() != Tool::Crop) {
            self.drag = None;
        } else if tools.tool() == Tool::Crop {
            self.drag = None;
            self.frame = None;
            tools.return_from_crop();
        } else {
            self.cancel_floating();
        }
    }

    // ---- Strokes -------------------------------------------------------------------

    fn begin_stroke(
        &mut self,
        tools: &Toolbox,
        tool: Tool,
        p: (f32, f32),
        button: Button,
        mods: Mods,
    ) {
        self.commit_floating();
        let Some(layer) = self.doc.active() else {
            return;
        };
        let s = &tools.settings;
        let (color, other) = match button {
            Button::Primary => (s.color1, s.color2),
            Button::Secondary => (s.color2, s.color1),
        };
        self.strokes_started += 1;
        let start = Start {
            tool,
            layer: self.doc.active_index(),
            color,
            other,
            replace: tool == Tool::Eraser && button == Button::Secondary,
            erase_to: match tool {
                Tool::Eraser => self.hole_colour(tools, self.doc.active_index()),
                _ => Rgba::TRANSPARENT,
            },
            at: p,
            seed: self.strokes_started,
        };
        let before = layer.raster.clone();
        self.stroke = Some(Stroke::new(start, before, self.selection.clone(), s));
        self.extend_stroke(tools, p, mods.shift);
    }

    fn extend_stroke(&mut self, tools: &Toolbox, p: (f32, f32), constrain: bool) {
        let Some(st) = self.stroke.as_mut() else {
            return;
        };
        let Some(layer) = self.doc.layer_mut(st.layer) else {
            return;
        };
        for r in st.extend(&mut layer.raster, p, constrain, &tools.settings) {
            push_rect(&mut self.dirty, r);
        }
    }

    /// Finishes whatever is still in progress: a stroke, text, or a moved piece.
    pub fn settle(&mut self) {
        self.finish_stroke();
        self.commit_floating();
    }

    fn finish_stroke(&mut self) {
        self.cancel_adjust();
        self.finish_opacity();
        let Some(st) = self.stroke.take() else { return };
        let mut area = st.area.unwrap_or_default();
        if let Some(sel) = &self.selection {
            area = area.intersect(sel.bounds());
        }
        let before = st.before.read_rect(area);
        self.push_pixels(st.label, st.layer, area, before, self.selection.clone());
    }

    fn fill_at(&mut self, tools: &Toolbox, p: (f32, f32), button: Button, everywhere: bool) {
        self.commit_floating();
        let (Some(x), Some(y)) = (pixel(p.0), pixel(p.1)) else {
            return;
        };
        let s = &tools.settings;
        let color = match button {
            Button::Primary => s.color1,
            Button::Secondary => s.color2,
        };
        let within = self.selection.clone();
        let Some(layer) = self.doc.active() else {
            return;
        };
        let found = fill::region(
            &layer.raster,
            x,
            y,
            s.tolerance,
            everywhere,
            within.as_deref(),
        );
        // Where the selection is soft, so is the fill.
        let area = match within {
            Some(sel) => Selection::combine(Some(&sel), found, SelectMode::Intersect),
            None => found,
        };
        if let Some(area) = area {
            let color = color.scaled(s.strength());
            self.fill_area(&area, (x, y), color, s);
        }
    }

    fn fill_area(&mut self, area: &Selection, at: (u32, u32), color: Rgba, s: &Settings) {
        let index = self.doc.active_index();
        let within = self.selection.clone();
        let Some(layer) = self.doc.active_mut() else {
            return;
        };
        let target = layer.raster.get(at.0, at.1).unwrap_or_default();
        let mut fringe = Vec::new();
        if !s.pixel_art {
            fringe = fill::fringe(&layer.raster, area, target, s.tolerance, color);
            fringe.retain(|&(x, y, _)| within.as_ref().is_none_or(|w| w.get(x, y) == 255));
        }
        let ring = fringe.iter().map(|&(x, y, _)| Rect::new(x, y, 1, 1));
        let rect = ring.fold(area.bounds(), Rect::union);
        let before = layer.raster.read_rect(rect);
        area.recolour(&mut layer.raster, |below| color.over(below));
        for (x, y, c) in fringe {
            layer.raster.set(x, y, c);
        }
        self.touch(rect);
        self.push_pixels("Fill", index, rect, before, within);
    }

    /// Text stays an unfinished stroke while it's being typed, so it can be changed
    /// and moved; the next action, or `settle`, turns it into one undo step.
    fn begin_text(&mut self, tools: &Toolbox, at: (f32, f32)) {
        let s = &tools.settings;
        let Some(layer) = self.doc.active() else {
            return;
        };
        let start = Start {
            tool: Tool::Text,
            layer: self.doc.active_index(),
            color: s.color1,
            other: s.color2,
            replace: false,
            erase_to: Rgba::TRANSPARENT,
            at,
            seed: 1,
        };
        let before = layer.raster.clone();
        self.stroke = Some(Stroke::new(start, before, self.selection.clone(), s));
    }

    pub fn is_editing_text(&self) -> bool {
        self.stroke.as_ref().is_some_and(Stroke::is_text)
    }

    /// Redraws the text being typed with colour 1 and `at` as its top-left, and
    /// returns its width and height. The app supplies the fonts.
    pub fn edit_text(
        &mut self,
        tools: &Toolbox,
        content: &str,
        faces: &[text::Face<'_>],
        at: (f32, f32),
    ) -> Result<(f32, f32)> {
        let s = &tools.settings;
        let stroke = self.stroke.as_mut().filter(|st| st.is_text());
        let Some(stroke) = stroke else {
            return Err(Error::Unavailable("click where the text should start"));
        };
        let Some(layer) = self.doc.layer_mut(stroke.layer) else {
            return Err(Error::Unavailable("there is no layer to draw on"));
        };
        let style = text::Style {
            size: s.text_size,
            bold: s.bold,
            italic: s.italic,
            aliased: s.pixel_art,
        };
        let mut mask = Mask::new(layer.raster.width(), layer.raster.height());
        let layout = text::render(&mut mask, faces, content, at, &style)?;
        for area in stroke.restamp(&mut layer.raster, mask, layout.painted, s) {
            push_rect(&mut self.dirty, area);
        }
        Ok(layout.size)
    }

    /// Takes back the text being typed.
    pub fn cancel_text(&mut self) {
        if self.is_editing_text() {
            self.take_back_stroke();
        }
    }

    fn take_back_stroke(&mut self) {
        let Some(st) = self.stroke.take() else {
            return;
        };
        let area = st.area.unwrap_or_default();
        if let Some(layer) = self.doc.layer_mut(st.layer) {
            layer.raster.write_rect(area, &st.before.read_rect(area));
        }
        self.touch(area);
    }

    // ---- Selecting ------------------------------------------------------------------

    fn selection_from(
        &self,
        tools: &Toolbox,
        tool: Tool,
        outline: &[(f32, f32)],
    ) -> Option<Selection> {
        let (w, h) = (self.doc.width(), self.doc.height());
        if tool == Tool::SelectRect {
            let (&a, &b) = (outline.first()?, outline.get(2)?);
            let (x0, y0) = (a.0.min(b.0) as i64, a.1.min(b.1) as i64);
            let (dx, dy) = ((b.0 - a.0).abs() as u32, (b.1 - a.1).abs() as u32);
            return Selection::from_rect(placed_rect(x0, y0, dx, dy, w, h));
        }
        let s = &tools.settings;
        Selection::from_polygon(outline, w, h, s.pixel_art || !s.smooth_selection)
    }

    /// Whether pressing the button at `p` would grab the selection's outline: inside it,
    /// with a selection tool that isn't adding or subtracting.
    pub fn can_move_outline(&self, tools: &Toolbox, p: (f32, f32), mods: Mods) -> bool {
        let (w, h) = (self.doc.width(), self.doc.height());
        let inside = |s: &Arc<Selection>| {
            let at = pixel(p.0).zip(pixel(p.1));
            // With everything selected there would be no place left to start a new one.
            at.is_some_and(|(x, y)| s.get(x, y) > 0) && !s.is_everything(w, h)
        };
        tools.tool().selects()
            && mode_for(tools, mods) == SelectMode::Replace
            && self.corners().is_none()
            && self.floating.is_none()
            && self.selection.as_ref().is_some_and(inside)
    }

    /// Moves what's selected, but no pixels. What leaves the picture is cut off.
    fn move_outline(&mut self, (dx, dy): (i64, i64)) {
        let (w, h) = (self.doc.width(), self.doc.height());
        let Some(old) = self.selection.take() else {
            return;
        };
        let b = old.bounds();
        let moved = old.placed(i64::from(b.x) + dx, i64::from(b.y) + dy, w, h);
        let label = if moved.is_some() {
            MOVE_OUTLINE
        } else {
            "Deselect"
        };
        self.selection = moved.map(Arc::new);
        self.push_selection(label, Some(old));
    }

    fn add_corner(&mut self, tools: &Toolbox, p: (f32, f32), mods: Mods) {
        if !p.0.is_finite() || !p.1.is_finite() {
            return;
        }
        if let Some(Drag::Corners { points, next, .. }) = self.drag.as_mut() {
            points.push(p);
            *next = p;
            return;
        }
        self.commit_floating();
        self.drag = Some(Drag::Corners {
            mode: mode_for(tools, mods),
            points: vec![p],
            next: p,
        });
    }

    /// Selects the area between the corners clicked so far. Fewer than three are none.
    pub fn finish_corners(&mut self, tools: &Toolbox) {
        let Some(Drag::Corners { mode, points, .. }) =
            self.drag.take_if(|d| matches!(d, Drag::Corners { .. }))
        else {
            return;
        };
        if points.len() >= 3 {
            let new = self.selection_from(tools, Tool::Lasso, &points);
            self.select(tools, new, mode, Tool::Lasso.label());
        }
    }

    fn wand_at(&mut self, tools: &Toolbox, p: (f32, f32), mods: Mods) {
        self.commit_floating();
        let s = &tools.settings;
        let flat = if s.wand_all_layers {
            self.doc.flatten().ok()
        } else {
            None
        };
        let found = || {
            let src = match &flat {
                Some(f) => f,
                None => &self.doc.active()?.raster,
            };
            let (x, y) = (pixel(p.0)?, pixel(p.1)?);
            let target = src.get(x, y)?;
            let area = fill::region(src, x, y, s.wand_tolerance, !s.wand_connected, None)?;
            if s.smooth_selection && !s.pixel_art {
                area.soften_fringe(src, target, s.wand_tolerance)
            } else {
                Some(area)
            }
        };
        let found = found();
        self.select(tools, found, mode_for(tools, mods), Tool::Wand.label());
    }

    /// Combines a newly drawn area with what's selected, as one undo step.
    fn select(
        &mut self,
        tools: &Toolbox,
        new: Option<Selection>,
        mode: SelectMode,
        label: &'static str,
    ) {
        if new.is_none() && mode != SelectMode::Replace {
            return; // a stray click shouldn't lose the selection
        }
        let (w, h) = (self.doc.width(), self.doc.height());
        let new = new.and_then(|n| match tools.settings.feather {
            0 => Some(n),
            r => n.feathered(r, w, h),
        });
        let old = self.selection.take();
        // With mode Replace and nothing drawn, this deselects.
        let result = match (mode, new) {
            (SelectMode::Replace, new) => new,
            (_, new) => Selection::combine(old.as_deref(), new, mode),
        };
        self.selection = result.map(Arc::new);
        let label = if self.selection.is_some() {
            label
        } else {
            "Deselect"
        };
        self.push_selection(label, old);
    }

    pub fn select_all(&mut self) {
        self.finish_stroke();
        self.commit_floating();
        let old = self.selection.take();
        self.selection = Selection::from_rect(self.doc.bounds()).map(Arc::new);
        self.push_selection("Select all", old);
    }

    pub fn deselect(&mut self) {
        self.finish_stroke();
        self.commit_floating();
        self.drag = None;
        let old = self.selection.take();
        self.push_selection("Deselect", old);
    }

    fn invert_selection(&mut self) {
        self.finish_stroke();
        self.commit_floating();
        let (w, h) = (self.doc.width(), self.doc.height());
        let old = self.selection.take();
        self.selection = match &old {
            Some(s) => s.inverted(w, h),
            None => Selection::from_rect(self.doc.bounds()),
        }
        .map(Arc::new);
        self.push_selection("Invert selection", old);
    }

    /// Makes the selection bigger, or smaller if `by` is negative.
    pub fn grow_selection(&mut self, by: i32) -> Result<()> {
        self.finish_stroke();
        self.commit_floating();
        self.drag = None;
        let sel = self
            .selection
            .as_ref()
            .ok_or(Error::Unavailable("select something first"))?;
        let new = sel
            .grown(by, self.doc.width(), self.doc.height())
            .ok_or(Error::Unavailable("nothing would be left selected"))?;
        let label = if by < 0 {
            "Shrink selection"
        } else {
            "Grow selection"
        };
        let old = self.selection.replace(Arc::new(new));
        self.push_selection(label, old);
        Ok(())
    }

    // ---- Moving selected pixels -------------------------------------------------------

    /// The colour a cleared area gets: colour 2 on the bottom layer of an opaque
    /// picture, see-through elsewhere.
    fn hole_colour(&self, tools: &Toolbox, layer: usize) -> Rgba {
        if layer == 0 && !self.see_through && !has_see_through_bottom(&self.doc) {
            tools.settings.color2
        } else {
            Rgba::TRANSPARENT
        }
    }

    fn start_move(&mut self, tools: &Toolbox, p: (f32, f32)) {
        self.lift_something(tools);
        self.start_place(tools, None, p);
    }

    /// Lifts the selected pixels, or the whole layer when nothing is selected.
    fn lift_something(&mut self, tools: &Toolbox) {
        if self.floating.is_some() || self.selection.is_some() {
            self.lift(tools);
            return;
        }
        self.selection = Selection::from_rect(self.doc.bounds()).map(Arc::new);
        self.lift(tools);
        self.selection = None;
        if let Some(f) = self.floating.as_mut() {
            f.whole = true;
            f.label = "Move layer content";
        }
    }

    /// The box to draw handles on: around the floating piece, or around the selection
    /// while the Move tool is active.
    pub fn transform_box(&self, tools: &Toolbox) -> Option<TransformBox> {
        if let Some(f) = &self.floating {
            return Some(f.place);
        }
        let sel = self
            .selection
            .as_ref()
            .filter(|_| tools.tool() == Tool::Move)?;
        let b = sel.bounds();
        Some(TransformBox::at(b.x.into(), b.y.into(), b.w, b.h))
    }

    pub fn is_floating(&self) -> bool {
        self.floating.is_some()
    }

    /// Starts dragging a handle; follow with `pointer_move` and `pointer_up`.
    pub fn grab_handle(&mut self, tools: &Toolbox, handle: Handle, p: (f32, f32)) {
        self.finish_stroke();
        if self.frame.is_some() {
            self.start_frame(Some(handle), p);
        } else {
            self.start_place(tools, Some(handle), p);
        }
    }

    fn start_place(&mut self, tools: &Toolbox, handle: Option<Handle>, grab: (f32, f32)) {
        self.lift(tools);
        self.drag = self.floating.as_ref().map(|f| Drag::Place {
            crop: false,
            handle,
            grab,
            start: f.place,
        });
    }

    /// Cuts the selected pixels out of the layer into a movable piece.
    fn lift(&mut self, tools: &Toolbox) {
        let index = self.doc.active_index();
        let hole = self.hole_colour(tools, index);
        let (Some(sel), Some(layer)) = (self.selection.clone(), self.doc.active_mut()) else {
            return;
        };
        if self.floating.is_some() {
            return;
        }
        let Ok(piece) = sel.extract(&layer.raster) else {
            return;
        };
        let origin = layer.raster.clone();
        let mut base = origin.clone();
        sel.recolour(&mut base, |_| hole);
        let source = sel.bounds();
        let (x, y) = (i64::from(source.x), i64::from(source.y));
        let piece = without(piece, tools.see_through());
        self.floating = Some(Floating {
            label: "Move selection",
            original: piece.clone(),
            shape: Selection::clone(&sel),
            place: TransformBox::at(x, y, source.w, source.h),
            piece,
            corner: (x, y),
            smooth: true,
            layer: index,
            origin,
            base,
            source,
            drawn: source,
            changed: false,
            whole: false,
        });
    }

    /// Moves, scales or turns the selected or pasted pixels.
    pub fn place_floating(&mut self, tools: &Toolbox, place: TransformBox) -> Result<()> {
        self.lift(tools);
        let Some(f) = self.floating.as_mut() else {
            return Err(Error::Unavailable("select something first"));
        };
        if place == f.place {
            return Ok(());
        }
        f.put(place, !tools.settings.pixel_art)?;
        if let Some(layer) = self.doc.layer_mut(f.layer) {
            let area = f.draw(&mut layer.raster);
            push_rect(&mut self.dirty, area);
        }
        Ok(())
    }

    /// Puts a moved or pasted piece down as one undo step; it stays selected.
    pub fn commit_floating(&mut self) {
        let Some(f) = self.floating.take() else {
            return;
        };
        self.drag = None;
        if !f.changed {
            return; // the layer was never touched
        }
        let before = self.selection.take();
        if !f.whole {
            self.selection = f.landed(self.doc.width(), self.doc.height()).map(Arc::new);
        }
        let rect = f.source.union(f.drawn);
        self.push_pixels(f.label, f.layer, rect, f.origin.read_rect(rect), before);
    }

    /// Forgets a paste, or puts moved pixels back where they came from.
    pub fn cancel_floating(&mut self) {
        let Some(f) = self.floating.take() else {
            return;
        };
        self.drag = None;
        let rect = f.source.union(f.drawn);
        if let Some(layer) = self.doc.layer_mut(f.layer) {
            layer.raster.write_rect(rect, &f.origin.read_rect(rect));
        }
        self.touch(rect);
    }

    /// Whether part of the floating piece lies outside the picture.
    pub fn floating_sticks_out(&self) -> bool {
        self.floating
            .as_ref()
            .is_some_and(|f| (f.drawn.w, f.drawn.h) != (f.piece.width(), f.piece.height()))
    }

    /// Makes the picture big enough for the whole floating piece, as one undo step.
    /// The piece keeps floating.
    pub fn enlarge_to_fit(&mut self, tools: &Toolbox) -> Result<()> {
        let Some(f) = &self.floating else {
            return Err(Error::Unavailable("paste or move something first"));
        };
        let (w, h) = (i64::from(self.doc.width()), i64::from(self.doc.height()));
        let (left, top) = ((-f.corner.0).max(0), (-f.corner.1).max(0));
        let right = (f.corner.0 + i64::from(f.piece.width())).max(w);
        let bottom = (f.corner.1 + i64::from(f.piece.height())).max(h);
        let (w, h) = check_size((left + right) as u64, (top + bottom) as u64)?;
        let bottom = self.hole_colour(tools, 0);
        let grow = |layer: usize, r: &Raster| -> Result<Raster> {
            let mut out = Raster::new(w, h, new_area(layer, bottom))?;
            out.draw(r, left, top, false, None);
            Ok(out)
        };
        let base = grow(f.layer, &f.base)?;
        let Some(mut f) = self.floating.take() else {
            return Ok(());
        };
        if let Some(layer) = self.doc.layer_mut(f.layer) {
            layer.raster = f.origin.clone();
        }
        let selected = self.selection.clone();
        let grown = self.transform_all("Enlarge canvas", grow);
        if grown.is_ok() {
            self.selection = selected.and_then(|s| {
                let b = s.bounds();
                s.placed(left + i64::from(b.x), top + i64::from(b.y), w, h)
                    .map(Arc::new)
            });
            f.base = base;
            f.corner = (f.corner.0 + left, f.corner.1 + top);
            f.place.centre.0 += left as f64;
            f.place.centre.1 += top as f64;
            f.source = placed_rect(
                i64::from(f.source.x) + left,
                i64::from(f.source.y) + top,
                f.source.w,
                f.source.h,
                w,
                h,
            );
            if let Some(layer) = self.doc.layer(f.layer) {
                f.origin = layer.raster.clone();
            }
        }
        // Drawn again from scratch, whether or not the picture grew.
        f.drawn = Rect::default();
        if let Some(layer) = self.doc.layer_mut(f.layer) {
            layer.raster = f.base.clone();
            f.draw(&mut layer.raster);
        }
        self.floating = Some(f);
        self.touch_all();
        grown
    }

    /// The selected pixels (for Copy). Errors when nothing is selected.
    pub fn copy_selection(&self) -> Result<Raster> {
        if let Some(f) = &self.floating {
            return Ok(f.piece.clone());
        }
        let sel = self
            .selection
            .as_ref()
            .ok_or(Error::Unavailable("select something first"))?;
        let layer = self
            .doc
            .active()
            .ok_or(Error::Unavailable("there is no layer"))?;
        sel.extract(&layer.raster)
    }

    pub fn delete_selection(&mut self, tools: &Toolbox) -> Result<()> {
        self.finish_stroke();
        self.drag = None;
        if let Some(f) = self.floating.take() {
            // Drop the piece: only the hole it left behind remains.
            let rect = f.source.union(f.drawn);
            if let Some(layer) = self.doc.layer_mut(f.layer) {
                layer.raster.write_rect(rect, &f.base.read_rect(rect));
            }
            self.touch(rect);
            let before = f.origin.read_rect(rect);
            self.push_pixels("Delete", f.layer, rect, before, self.selection.clone());
            return Ok(());
        }
        let sel = self
            .selection
            .clone()
            .ok_or(Error::Unavailable("select something first"))?;
        let hole = self.hole_colour(tools, self.doc.active_index());
        self.recolour("Delete", &sel, |_| hole);
        Ok(())
    }

    /// Pastes `piece` as a movable selection, in the middle of the `visible` part of
    /// the picture (left, top, right, bottom) where possible.
    pub fn paste(&mut self, tools: &mut Toolbox, piece: Raster, visible: [f32; 4]) {
        self.finish_stroke();
        self.commit_floating();
        self.drag = None;
        self.frame = None;
        let index = self.doc.active_index();
        let (cw, ch) = (self.doc.width(), self.doc.height());
        let (Some(layer), Some(shape)) =
            (self.doc.active_mut(), Selection::from_rect(piece.bounds()))
        else {
            return;
        };
        let [left, top, right, bottom] = visible;
        let corner = (
            paste_offset(piece.width(), cw, left, right),
            paste_offset(piece.height(), ch, top, bottom),
        );
        let place = TransformBox::at(corner.0, corner.1, piece.width(), piece.height());
        let piece = without(piece, tools.see_through());
        let origin = layer.raster.clone();
        let mut f = Floating {
            label: "Paste",
            original: piece.clone(),
            shape,
            place,
            piece,
            corner,
            smooth: true,
            layer: index,
            base: origin.clone(),
            origin,
            source: Rect::default(),
            drawn: Rect::default(),
            changed: true,
            whole: false,
        };
        let area = f.draw(&mut layer.raster);
        self.floating = Some(f);
        self.touch(area);
        tools.switch(Tool::Move);
    }

    // ---- Image and layer operations --------------------------------------------------

    /// Keeps what's inside the crop frame, or the selection. With neither, starts the
    /// Crop tool to draw a frame.
    fn crop(&mut self, tools: &mut Toolbox) -> Result<()> {
        self.commit_floating();
        self.trim_frame();
        let frame = self.frame.as_ref().map(|f| self.inside(f));
        let selected = self.selection.as_ref().map(|s| s.bounds());
        let Some(rect) = frame.or(selected) else {
            if tools.tool() == Tool::Crop {
                return Err(Error::Unavailable("drag over the part to keep first"));
            }
            self.set_tool(tools, Tool::Crop);
            return Ok(());
        };
        self.transform_all("Crop", |_, r| r.crop(rect))?;
        tools.return_from_crop();
        Ok(())
    }

    fn trim_borders(&mut self) -> Result<()> {
        self.settle();
        let rect = image_ops::content_area(&self.doc.flatten()?)
            .ok_or(Error::Unavailable("the whole picture is empty"))?;
        if rect == self.doc.bounds() {
            return Err(Error::Unavailable("there are no empty borders"));
        }
        self.transform_all("Trim borders", |_, r| r.crop(rect))
    }

    fn start_frame(&mut self, handle: Option<Handle>, grab: (f32, f32)) {
        self.drag = self.frame.map(|start| Drag::Place {
            crop: true,
            handle,
            grab,
            start,
        });
    }

    /// The part of the picture inside a box that isn't turned.
    fn inside(&self, b: &TransformBox) -> Rect {
        let (x, y) = b.point(-1.0, -1.0);
        let (w, h) = (self.doc.width(), self.doc.height());
        placed_rect(x.round() as i64, y.round() as i64, b.size.0, b.size.1, w, h)
    }

    /// Cuts off what sticks out of the picture; a frame completely outside is dropped.
    fn trim_frame(&mut self) {
        let Some(f) = &self.frame else { return };
        let r = self.inside(f);
        self.frame = (!r.is_empty()).then(|| TransformBox::at(r.x.into(), r.y.into(), r.w, r.h));
    }

    /// Turns the selected pixels if there are any, otherwise the whole picture.
    fn rotate(&mut self, tools: &Toolbox, rotation: Rotation) -> Result<()> {
        self.finish_stroke();
        let Some(b) = self.box_or_selection(tools) else {
            return self.transform_all("Rotate", |_, r| image_ops::rotate(r, rotation));
        };
        let turn = match rotation {
            Rotation::Right90 => 90.0,
            Rotation::Left90 => -90.0,
            Rotation::Half => 180.0,
        };
        self.place_floating(tools, b.with_angle(b.angle + turn))
    }

    fn flip(&mut self, tools: &Toolbox, horizontal: bool) -> Result<()> {
        self.finish_stroke();
        let Some(b) = self.box_or_selection(tools) else {
            return self.transform_all("Flip", |_, r| image_ops::flip(r, horizontal));
        };
        // Mirroring the original pixels and the angle mirrors what's on screen.
        if let Some(f) = self.floating.as_mut() {
            let original = image_ops::flip(&f.original, horizontal)?;
            if let Some(shape) = f.shape.transformed(|r| image_ops::flip(r, horizontal))? {
                f.shape = shape;
            }
            (f.piece, f.corner) = b.with_angle(-b.angle).render(&original, f.smooth)?;
            f.original = original;
            f.place = b.with_angle(-b.angle);
            f.changed = true;
            if let Some(layer) = self.doc.layer_mut(f.layer) {
                let area = f.draw(&mut layer.raster);
                push_rect(&mut self.dirty, area);
            }
        }
        Ok(())
    }

    /// Lifts the selection, if any, and returns where it is.
    fn box_or_selection(&mut self, tools: &Toolbox) -> Option<TransformBox> {
        self.lift(tools);
        self.floating.as_ref().map(|f| f.place)
    }

    /// The selection, or everything.
    fn area_to_change(&self) -> Result<Arc<Selection>> {
        if let Some(selection) = &self.selection {
            return Ok(Arc::clone(selection));
        }
        Selection::from_rect(self.doc.bounds())
            .map(Arc::new)
            .ok_or(Error::Unavailable("there is no layer"))
    }

    // ---- Adjustments with a preview ---------------------------------------------------

    /// Starts trying out adjustments on the active layer. Any other change to the
    /// picture ends this and brings the original back.
    pub fn begin_adjust(&mut self) -> Result<()> {
        self.settle();
        self.drag = None;
        let area = self.area_to_change()?;
        let layer = self.doc.active_index();
        let original = self
            .doc
            .active()
            .ok_or(Error::Unavailable("there is no layer"))?
            .raster
            .clone();
        self.adjusting = Some(Adjusting {
            layer,
            area,
            original,
        });
        Ok(())
    }

    pub fn is_adjusting(&self) -> bool {
        self.adjusting.is_some()
    }

    /// How often each brightness occurs in what is being adjusted.
    pub fn histogram(&self) -> [u32; 256] {
        self.adjusting.as_ref().map_or([0; 256], |a| {
            filters::histogram(&a.original, a.area.bounds())
        })
    }

    /// Shows the picture with `filter`, or the original.
    pub fn preview(&mut self, filter: Option<Filter>) {
        let Some(a) = &self.adjusting else { return };
        let Some(layer) = self.doc.layer_mut(a.layer) else {
            return;
        };
        let rect = a.area.bounds();
        let pixels = match filter {
            Some(f) => f.apply(&a.original, rect),
            None => a.original.read_rect(rect),
        };
        a.area.blend(&mut layer.raster, &a.original, &pixels);
        self.touch(rect);
    }

    /// Keeps the picture with `filter`, as one step.
    pub fn finish_adjust(&mut self, filter: Filter) {
        self.preview(Some(filter));
        let Some(a) = self.adjusting.take() else {
            return;
        };
        let rect = a.area.bounds();
        let before = a.original.read_rect(rect);
        let selection = self.selection.clone();
        self.push_pixels(filter.label(), a.layer, rect, before, selection);
    }

    pub fn cancel_adjust(&mut self) {
        self.preview(None);
        self.adjusting = None;
    }

    fn invert_colours(&mut self) -> Result<()> {
        self.finish_stroke();
        self.commit_floating();
        let area = self.area_to_change()?;
        self.recolour("Invert colours", &area, Rgba::inverted);
        Ok(())
    }

    pub fn resize(&mut self, tools: &Toolbox, width: u32, height: u32) -> Result<()> {
        let smooth = !tools.settings.pixel_art;
        self.transform_all("Resize", |_, r| image_ops::resize(r, width, height, smooth))
    }

    pub fn canvas_size(&mut self, tools: &Toolbox, width: u32, height: u32) -> Result<()> {
        let bottom = self.hole_colour(tools, 0);
        self.transform_all("Canvas size", |layer, r| {
            image_ops::canvas_size(r, width, height, new_area(layer, bottom))
        })
    }

    /// Changes every layer the same way. The picture's size may change, so nothing
    /// stays selected.
    fn transform_all(
        &mut self,
        label: &'static str,
        op: impl Fn(usize, &Raster) -> Result<Raster>,
    ) -> Result<()> {
        self.finish_stroke();
        self.commit_floating();
        let new = self
            .doc
            .layers()
            .iter()
            .enumerate()
            .map(|(i, l)| {
                Ok(Layer {
                    name: l.name.clone(),
                    visible: l.visible,
                    opacity: l.opacity,
                    raster: op(i, &l.raster)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let count = new.len();
        let change = Change::Layers {
            at: 0,
            count,
            other: self.doc.splice_layers(0, count, new)?,
            other_active: self.doc.active_index(),
        };
        self.drag = None;
        self.frame = None;
        let selected = self.selection.take();
        self.push(label, change, selected);
        self.touch_all();
        Ok(())
    }

    /// Runs `op`, which puts `new` layers in place of `old` ones starting at `at`.
    fn layer_op(
        &mut self,
        label: &'static str,
        (at, old, new): (usize, usize, usize),
        op: impl FnOnce(&mut Document) -> Result<()>,
    ) -> Result<()> {
        self.settle();
        let layers = self.doc.layers().iter();
        let other = layers.skip(at).take(old).cloned().collect();
        let other_active = self.doc.active_index();
        op(&mut self.doc)?;
        let change = Change::Layers {
            at,
            count: new,
            other,
            other_active,
        };
        self.push(label, change, self.selection.clone());
        self.touch_all();
        Ok(())
    }

    fn move_layer(&mut self, up: bool) -> Result<()> {
        self.settle();
        let from = self.doc.active_index();
        self.doc.move_layer(up)?;
        let change = Change::Swapped(from, self.doc.active_index());
        self.push("Move layer", change, self.selection.clone());
        self.touch_all();
        Ok(())
    }

    pub fn set_layer_visible(&mut self, index: usize, visible: bool) {
        self.finish_stroke();
        let Some(l) = self.doc.layer_mut(index).filter(|l| l.visible != visible) else {
            return;
        };
        let change = Change::Look {
            layer: index,
            visible: l.visible,
            opacity: l.opacity,
        };
        l.visible = visible;
        let label = if visible { "Show layer" } else { "Hide layer" };
        self.push(label, change, self.selection.clone());
        self.touch_all();
    }

    /// Changes a layer's opacity. Calls in a row (dragging a slider) make one undo
    /// step, which ends with `finish_opacity` or any other action.
    pub fn set_layer_opacity(&mut self, index: usize, opacity: f32) {
        if self.fading.is_none_or(|(layer, _)| layer != index) {
            self.finish_stroke();
            self.fading = self.doc.layer(index).map(|l| (index, l.opacity));
        }
        if let Some(l) = self.doc.layer_mut(index) {
            l.opacity = if opacity.is_finite() {
                opacity.clamp(0.0, 1.0)
            } else {
                1.0
            };
            self.mark_modified();
            self.touch_all();
        }
    }

    pub fn finish_opacity(&mut self) {
        let Some((layer, opacity)) = self.fading.take() else {
            return;
        };
        let Some(l) = self.doc.layer(layer).filter(|l| l.opacity != opacity) else {
            return;
        };
        let change = Change::Look {
            layer,
            visible: l.visible,
            opacity,
        };
        self.push("Layer opacity", change, self.selection.clone());
    }

    pub fn rename_layer(&mut self, index: usize, name: &str) {
        let name = name.trim();
        self.finish_stroke();
        let Some(l) = self.doc.layer_mut(index) else {
            return;
        };
        if name.is_empty() || l.name == name {
            return;
        }
        let other = std::mem::replace(&mut l.name, name.to_owned());
        let change = Change::Name {
            layer: index,
            other,
        };
        self.push("Rename layer", change, self.selection.clone());
    }

    /// Whether Undo has something to take back, finished or not.
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
            || self.fading.is_some()
            || self.corners().is_some()
            || self.stroke.is_some()
            || self.floating.as_ref().is_some_and(|f| f.changed)
    }

    pub fn select_layer(&mut self, index: usize) {
        self.finish_stroke();
        self.commit_floating();
        self.doc.set_active(index);
    }

    // ---- Undo ----------------------------------------------------------------------

    /// Recolours `area` of the active layer as one undo step.
    fn recolour(&mut self, label: &'static str, area: &Selection, f: impl Fn(Rgba) -> Rgba) {
        let index = self.doc.active_index();
        let rect = area.bounds();
        let Some(layer) = self.doc.active_mut() else {
            return;
        };
        let before = layer.raster.read_rect(rect);
        area.recolour(&mut layer.raster, f);
        self.touch(rect);
        self.push_pixels(label, index, rect, before, self.selection.clone());
    }

    /// Records a change to `rect` that has already been made, unless nothing changed.
    fn push_pixels(
        &mut self,
        label: &'static str,
        layer: usize,
        rect: Rect,
        before: Vec<Rgba>,
        selected_before: Selected,
    ) {
        let Some(l) = self.doc.layer(layer) else {
            return;
        };
        let after = l.raster.read_rect(rect);
        if before == after {
            self.push_selection(label, selected_before);
            return;
        }
        let change = Change::Pixels {
            layer,
            rect,
            other: before,
        };
        self.push(label, change, selected_before);
    }

    fn push_selection(&mut self, label: &'static str, before: Selected) {
        if before != self.selection {
            let after = self.selection.clone();
            self.history
                .push(Step::new(label, Change::None, before, after));
        }
    }

    fn push(&mut self, label: &'static str, change: Change, selected_before: Selected) {
        self.mark_modified();
        let after = self.selection.clone();
        self.history
            .push(Step::new(label, change, selected_before, after));
    }

    pub fn undo(&mut self) {
        if let Some(Drag::Corners { points, .. }) = self.drag.as_mut() {
            points.pop();
            if points.is_empty() {
                self.drag = None;
            }
            return;
        }
        self.travel(false);
    }

    pub fn redo(&mut self) {
        self.travel(true);
    }

    /// What will become the next step once it's put down: a moved or pasted piece, or
    /// text being typed.
    pub fn pending_step(&self) -> Option<&'static str> {
        match (&self.floating, &self.stroke) {
            (Some(f), _) if f.changed => Some(f.label),
            (_, Some(st)) if self.is_editing_text() => Some(st.label),
            _ => None,
        }
    }

    /// Undoes or redoes until `steps` steps are done, 0 being the picture as it was opened.
    pub fn go_to_step(&mut self, steps: usize) {
        // An unfinished piece becomes a step first, which ends what could be redone.
        let dropped = self.history.dropped();
        self.finish_stroke();
        self.commit_floating();
        self.drag = None;
        // That step may have pushed out the oldest ones.
        let steps = steps.saturating_sub(self.history.dropped() - dropped);
        let steps = steps.min(self.history.total());
        while self.history.len() > steps {
            self.undo();
        }
        while self.history.len() < steps {
            self.redo();
        }
    }

    fn travel(&mut self, forward: bool) {
        self.finish_stroke();
        self.commit_floating();
        self.drag = None;
        self.frame = None;
        let step = if forward {
            self.history.redo(&mut self.doc)
        } else {
            self.history.undo(&mut self.doc)
        };
        let Some(step) = step else { return };
        self.selection = if forward {
            step.selected_after.clone()
        } else {
            step.selected_before.clone()
        };
        let changed = !matches!(step.change, Change::None);
        match step.change.area() {
            Some(rect) => self.touch(rect),
            None => self.touch_all(),
        }
        if changed {
            self.mark_modified();
        }
    }
}

/// What a layer gets where the canvas grows.
fn new_area(layer: usize, bottom: Rgba) -> Rgba {
    if layer == 0 {
        bottom
    } else {
        Rgba::TRANSPARENT
    }
}

fn has_see_through_bottom(doc: &Document) -> bool {
    doc.layer(0).is_some_and(|l| !l.raster.is_opaque())
}

/// Pixels of colour `skip` become see-through.
fn without(mut piece: Raster, skip: Option<Rgba>) -> Raster {
    if let Some(skip) = skip {
        for p in piece.pixels_mut().iter_mut().filter(|p| **p == skip) {
            *p = Rgba::TRANSPARENT;
        }
    }
    piece
}

/// Where a pasted piece starts on one axis: in the middle of what's visible, but
/// inside the picture. Bigger pieces start at the edge, ready for a bigger canvas.
fn paste_offset(piece: u32, picture: u32, from: f32, to: f32) -> i64 {
    let room = i64::from(picture) - i64::from(piece);
    if room <= 0 {
        return 0;
    }
    let size = picture as f32;
    let (from, to) = (from.clamp(0.0, size), to.clamp(0.0, size));
    let middle = if to > from {
        (from + to) / 2.0
    } else {
        size / 2.0
    };
    ((middle - piece as f32 / 2.0).round() as i64).clamp(0, room)
}

/// The frame drawn by dragging from the first to the last of `points`.
fn crop_frame(points: &[(f32, f32)], square: bool) -> Option<TransformBox> {
    let outline = drag_shape(Tool::Crop, points, square)?;
    let (a, b) = (outline.first()?, outline.get(2)?);
    let size = ((b.0 - a.0).abs() as u32, (b.1 - a.1).abs() as u32);
    let corner = (a.0.min(b.0) as i64, a.1.min(b.1) as i64);
    Some(TransformBox::at(corner.0, corner.1, size.0, size.1))
}

/// Shift adds, Ctrl subtracts, both together intersect.
fn mode_for(tools: &Toolbox, mods: Mods) -> SelectMode {
    match (mods.shift, mods.ctrl) {
        (true, true) => SelectMode::Intersect,
        (true, false) => SelectMode::Add,
        (false, true) => SelectMode::Subtract,
        (false, false) => tools.settings.select_mode,
    }
}

/// The closed outline of a selection drag. Rectangles start at their first corner.
fn drag_shape(tool: Tool, points: &[(f32, f32)], square: bool) -> Option<Vec<(f32, f32)>> {
    if tool == Tool::Lasso {
        return (points.len() >= 3).then(|| points.to_vec());
    }
    let snap = |v: f32| {
        if v.is_nan() {
            0.0
        } else {
            v.round().clamp(-65_536.0, 65_536.0)
        }
    };
    let [a, b] = [points.first()?, points.get(1)?].map(|p| (snap(p.0), snap(p.1)));
    let kind = if tool == Tool::SelectEllipse {
        ShapeKind::Ellipse
    } else {
        ShapeKind::Rectangle
    };
    (a.0 != b.0 && a.1 != b.1).then(|| shapes::outline(kind, a, b, square))
}

/// Adds `r` to a list of areas to redraw, merging into one rectangle once the list
/// gets long (so a frame never uploads hundreds of tiny patches).
fn push_rect(list: &mut Vec<Rect>, r: Rect) {
    if r.is_empty() {
        return;
    }
    if list.len() >= 64 {
        let all = list.drain(..).fold(r, Rect::union);
        list.push(all);
    } else {
        list.push(r);
    }
}

/// A picture coordinate as a whole pixel index, if it isn't negative or NaN.
pub(crate) fn pixel(v: f32) -> Option<u32> {
    (v >= 0.0 && v.is_finite()).then(|| v.floor().min(u32::MAX as f32) as u32)
}

#[cfg(test)]
mod tests {

    #[test]
    fn adjustments_preview_apply_once_and_cancel() {
        let mut s = session(60, 40);
        let red = Rgba::rgb(255, 0, 0);
        s.s.doc
            .active_mut()
            .unwrap()
            .raster
            .fill_rect(Rect::new(0, 0, 30, 40), red);
        let original = s.s.doc.clone();
        let green = |hue| Filter::Hue {
            hue,
            saturation: 0,
            lightness: 0,
        };
        select_box(&mut s, (10.0, 10.0), (20.0, 20.0));
        s.s.begin_adjust().unwrap();
        s.s.preview(Some(green(60)));
        s.s.preview(Some(green(120))); // from the original, not on top
        assert_eq!(px(&s, 15, 15), Rgba::rgb(0, 255, 0));
        assert_eq!(px(&s, 5, 5), red); // not selected
        s.s.preview(None);
        assert!(s.s.doc == original && !s.s.is_modified());
        s.s.preview(Some(green(120)));
        s.s.cancel_adjust();
        assert!(s.s.doc == original && !s.s.is_adjusting());

        s.s.begin_adjust().unwrap();
        s.s.preview(Some(green(60)));
        s.s.finish_adjust(green(120));
        assert!(s.s.is_modified());
        let green_done = s.s.doc.clone();
        s.s.undo();
        assert!(s.s.doc == original);
        s.s.redo();
        assert!(s.s.doc == green_done);

        // Anything else brings the original back instead of keeping a preview.
        s.s.begin_adjust().unwrap();
        s.s.preview(Some(Filter::PIXELATE));
        s.s.settle();
        assert!(s.s.doc == green_done && !s.s.is_adjusting());
        // Nothing changed, so there is no step to undo.
        s.s.begin_adjust().unwrap();
        s.s.finish_adjust(Filter::LEVELS);
        s.s.undo();
        assert!(s.s.doc == original);
    }

    #[test]
    fn arrows_point_where_they_were_dragged() {
        let mut s = session(100, 60);
        s.tools.settings.size = 4;
        s.tools.settings.shape = ShapeKind::LineArrow;
        s.s.set_tool(&mut s.tools, Tool::Shape);
        drag(&mut s, (10.0, 30.0), (80.0, 30.0), Button::Primary);
        assert_eq!(px(&s, 40, 30), Rgba::BLACK);
        assert_eq!(px(&s, 40, 25), Rgba::WHITE); // the line is thin …
        assert_eq!(px(&s, 65, 25), Rgba::BLACK); // … and the head wide
        assert_eq!(px(&s, 65, 35), Rgba::BLACK);
        assert_eq!(px(&s, 83, 30), Rgba::WHITE); // the tip is where you let go
        s.s.undo();
        drag(&mut s, (10.0, 30.0), (10.0, 30.0), Button::Primary);
    }
    use super::*;
    use crate::shapes::ShapeStyle;
    use crate::toolbox::MAX_BRUSH;

    /// A picture plus its toolbox, so tests read like using the app.
    struct Bench {
        s: Session,
        tools: Toolbox,
    }

    impl Bench {
        fn run(&mut self, c: Command) -> Result<bool> {
            self.s.run(&mut self.tools, c)
        }
        fn down(&mut self, p: (f32, f32), b: Button, m: Mods) -> Feedback {
            self.s.pointer_down(&mut self.tools, p, b, m)
        }
        fn drag_with(&mut self, points: &[(f32, f32)], m: Mods) {
            self.down(points[0], Button::Primary, m);
            for &p in points {
                self.s.pointer_move(&self.tools, p, m);
            }
            self.s.pointer_up(&self.tools, points[points.len() - 1], m);
        }
    }

    fn session(w: u32, h: u32) -> Bench {
        Bench {
            s: Session::new(Document::new(w, h, Rgba::WHITE).unwrap(), None),
            tools: Toolbox::default(),
        }
    }

    fn drag(s: &mut Bench, from: (f32, f32), to: (f32, f32), button: Button) {
        let m = Mods::default();
        s.down(from, button, m);
        for i in 1..=10 {
            let t = i as f32 / 10.0;
            s.s.pointer_move(
                &s.tools,
                (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t),
                m,
            );
        }
        s.s.pointer_up(&s.tools, to, m);
    }

    fn px(s: &Bench, x: u32, y: u32) -> Rgba {
        s.s.doc.sample(x, y).unwrap()
    }

    #[test]
    fn brush_stroke_paints_and_undo_restores() {
        let mut s = session(64, 64);
        let original = s.s.doc.clone();
        drag(&mut s, (10.0, 32.0), (50.0, 32.0), Button::Primary);
        assert_eq!(px(&s, 30, 32), Rgba::BLACK);
        assert!(s.s.is_modified() && s.s.revision() > 0);
        s.s.undo();
        assert_eq!(s.s.doc, original);
        s.s.redo();
        assert_eq!(px(&s, 30, 32), Rgba::BLACK);
    }

    #[test]
    fn right_button_paints_colour_two() {
        let mut s = session(32, 32);
        s.tools.settings.color2 = Rgba::rgb(255, 0, 0);
        drag(&mut s, (5.0, 16.0), (25.0, 16.0), Button::Secondary);
        assert_eq!(px(&s, 15, 16), Rgba::rgb(255, 0, 0));
    }

    #[test]
    fn eraser_clears_layers_and_paints_background() {
        let mut s = session(40, 40);
        s.tools.settings.color2 = Rgba::rgb(0, 255, 0);
        drag(&mut s, (5.0, 20.0), (35.0, 20.0), Button::Primary);
        s.run(Command::ToolEraser).unwrap();
        drag(&mut s, (5.0, 20.0), (35.0, 20.0), Button::Primary);
        assert_eq!(px(&s, 20, 20), Rgba::rgb(0, 255, 0));
        s.run(Command::LayerNew).unwrap();
        s.run(Command::ToolBrush).unwrap();
        drag(&mut s, (5.0, 10.0), (35.0, 10.0), Button::Primary);
        s.run(Command::ToolEraser).unwrap();
        drag(&mut s, (5.0, 10.0), (35.0, 10.0), Button::Primary);
        assert_eq!(s.s.doc.active().unwrap().raster.get(20, 10).unwrap().a, 0);
    }

    #[test]
    fn right_drag_eraser_replaces_colour_one_only() {
        let mut s = session(40, 40);
        s.tools.settings.color1 = Rgba::rgb(255, 0, 0);
        s.tools.settings.size = 10;
        drag(&mut s, (5.0, 20.0), (20.0, 20.0), Button::Primary);
        s.tools.settings.color2 = Rgba::rgb(0, 0, 255);
        s.run(Command::ToolEraser).unwrap();
        drag(&mut s, (5.0, 20.0), (35.0, 20.0), Button::Secondary);
        assert_eq!(px(&s, 12, 20), Rgba::rgb(0, 0, 255)); // was red
        assert_eq!(px(&s, 30, 20), Rgba::WHITE); // was white: untouched
    }

    #[test]
    fn fill_and_fill_everywhere() {
        let mut s = session(20, 20);
        s.tools.settings.size = 1;
        s.run(Command::ToolPencil).unwrap();
        drag(&mut s, (10.5, 0.5), (10.5, 19.5), Button::Primary); // wall
        s.run(Command::ToolFill).unwrap();
        s.tools.settings.color1 = Rgba::rgb(255, 0, 0);
        s.down((2.0, 2.0), Button::Primary, Mods::default());
        assert_eq!(px(&s, 2, 2), Rgba::rgb(255, 0, 0));
        assert_eq!(px(&s, 15, 2), Rgba::WHITE);
        s.tools.settings.color1 = Rgba::rgb(0, 0, 255);
        s.down(
            (2.0, 2.0),
            Button::Primary,
            Mods {
                shift: true,
                ctrl: false,
            },
        );
        assert_eq!(px(&s, 2, 2), Rgba::rgb(0, 0, 255));
        s.s.undo();
        assert_eq!(px(&s, 2, 2), Rgba::rgb(255, 0, 0));
    }

    #[test]
    fn going_to_any_step_restores_exactly_that_picture() {
        let mut s = session(30, 20);
        let mut states = vec![s.s.doc.clone()];
        for i in 0..4 {
            let x = 4.5 + 6.0 * i as f32;
            drag(&mut s, (x, 2.0), (x, 18.0), Button::Primary);
            states.push(s.s.doc.clone());
        }
        s.s.resize(&s.tools, 60, 40).unwrap();
        states.push(s.s.doc.clone());
        let names: Vec<_> = (0..5).filter_map(|i| s.s.history().label(i)).collect();
        assert_eq!(names, ["Brush", "Brush", "Brush", "Brush", "Resize"]);
        for step in [1, 4, 0, 5, 2, 2, 3] {
            s.s.go_to_step(step);
            assert_eq!((s.s.history().len(), &s.s.doc), (step, &states[step]));
            assert_eq!(s.s.history().total(), 5);
        }
        s.s.go_to_step(99);
        assert_eq!(&s.s.doc, &states[5]);

        // A pasted piece that's still loose becomes a step on the way.
        s.s.go_to_step(2);
        assert_eq!(s.s.pending_step(), None);
        let piece = Raster::new(5, 5, Rgba::rgb(200, 0, 0)).unwrap();
        s.s.paste(&mut s.tools, piece, [0.0; 4]);
        assert_eq!(s.s.pending_step(), Some("Paste"));
        s.s.go_to_step(1);
        assert_eq!(&s.s.doc, &states[1]);
        assert_eq!(
            (s.s.history().total(), s.s.history().label(2)),
            (3, Some("Paste"))
        );
        assert_eq!(s.s.pending_step(), None);
    }

    #[test]
    fn rectangle_outline_and_filled_shapes() {
        let mut s = session(50, 50);
        s.s.set_shape(&mut s.tools, ShapeKind::Rectangle);
        s.tools.settings.size = 2;
        drag(&mut s, (10.0, 10.0), (40.0, 40.0), Button::Primary);
        assert_eq!(px(&s, 10, 25), Rgba::BLACK);
        assert_eq!(px(&s, 25, 25), Rgba::WHITE);
        s.tools.settings.shape_style = ShapeStyle::Fill;
        s.tools.settings.color2 = Rgba::rgb(0, 200, 0);
        drag(&mut s, (12.0, 12.0), (38.0, 38.0), Button::Primary);
        assert_eq!(px(&s, 25, 25), Rgba::rgb(0, 200, 0));
        assert_eq!(s.s.history().len(), 2);
    }

    #[test]
    fn picker_sets_colour_and_returns_to_previous_tool() {
        let mut s = session(10, 10);
        s.s.doc
            .active_mut()
            .unwrap()
            .raster
            .set(3, 3, Rgba::rgb(1, 2, 3));
        s.run(Command::ToolPicker).unwrap();
        let fb = s.down((3.5, 3.5), Button::Primary, Mods::default());
        assert_eq!(fb, Feedback::Picked(Rgba::rgb(1, 2, 3)));
        assert_eq!(s.tools.settings.color1, Rgba::rgb(1, 2, 3));
        assert_eq!(s.tools.tool(), Tool::Brush);
        // Off-canvas clicks do nothing.
        s.run(Command::ToolPicker).unwrap();
        assert_eq!(
            s.down((-5.0, 99.0), Button::Primary, Mods::default()),
            Feedback::None
        );
    }

    #[test]
    fn select_move_and_undo() {
        let mut s = session(40, 40);
        s.s.doc
            .active_mut()
            .unwrap()
            .raster
            .fill_rect(Rect::new(0, 0, 10, 10), Rgba::BLACK);
        let original = s.s.doc.clone();
        s.run(Command::ToolSelectRect).unwrap();
        drag(&mut s, (0.0, 0.0), (10.0, 10.0), Button::Primary);
        assert!(s.s.has_selection());
        s.run(Command::ToolMove).unwrap();
        drag(&mut s, (5.0, 5.0), (25.0, 25.0), Button::Primary); // move it
        assert_eq!(px(&s, 25, 25), Rgba::BLACK);
        assert_eq!(px(&s, 2, 2), Rgba::WHITE); // hole filled with colour 2
        s.run(Command::Deselect).unwrap();
        s.s.undo(); // the deselect: the moved piece is selected again
        assert_eq!(
            s.s.selection.as_ref().unwrap().bounds(),
            Rect::new(20, 20, 10, 10)
        );
        s.s.undo(); // the move
        assert_eq!(s.s.doc, original);
        assert_eq!(
            s.s.selection.as_ref().unwrap().bounds(),
            Rect::new(0, 0, 10, 10)
        );
    }

    #[test]
    fn copy_paste_crop_and_delete() {
        let mut s = session(30, 20);
        assert!(s.s.copy_selection().is_err());
        assert!(s.run(Command::DeleteSelection).is_err());
        s.s.doc.active_mut().unwrap().raster.set(1, 1, Rgba::BLACK);
        s.run(Command::ToolSelectRect).unwrap();
        drag(&mut s, (0.0, 0.0), (5.0, 4.0), Button::Primary);
        let piece = s.s.copy_selection().unwrap();
        assert_eq!((piece.width(), piece.height()), (5, 4));
        s.run(Command::Crop).unwrap();
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (5, 4));
        s.s.paste(&mut s.tools, piece, [0.0; 4]);
        s.run(Command::DeleteSelection).unwrap();
        assert_eq!(px(&s, 1, 1), Rgba::BLACK); // the pasted copy was removed, not the original
        s.s.undo();
        s.s.undo();
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (30, 20));
    }

    #[test]
    fn crop_frame_is_drawn_changed_and_applied() {
        let mut s = session(100, 80);
        s.s.doc
            .active_mut()
            .unwrap()
            .raster
            .set(30, 25, Rgba::BLACK);
        s.run(Command::Crop).unwrap(); // nothing selected: starts the tool
        assert_eq!(s.tools.tool(), Tool::Crop);
        assert!(s.run(Command::Apply).is_err()); // no frame yet
        drag(&mut s, (60.0, 50.0), (20.0, 20.0), Button::Primary);
        assert!(!s.s.is_modified() && !s.s.has_selection());
        assert_eq!(s.s.crop_box(), Some(TransformBox::at(20, 20, 40, 30)));
        // By a handle, then by the middle.
        let corner = Handle::Scale(1, 1);
        grab(&mut s, corner, (60.0, 50.0), (50.0, 60.0), Mods::default());
        assert_eq!(s.s.crop_box(), Some(TransformBox::at(20, 20, 30, 40)));
        drag(&mut s, (30.0, 30.0), (35.0, 28.0), Button::Primary);
        assert_eq!(s.s.crop_box(), Some(TransformBox::at(25, 18, 30, 40)));
        s.run(Command::Apply).unwrap();
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (30, 40));
        assert_eq!(px(&s, 5, 7), Rgba::BLACK);
        assert_eq!((s.tools.tool(), s.s.crop_box()), (Tool::Brush, None));
        s.s.undo();
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (100, 80));

        // What sticks out is cut off; Esc leaves the picture alone.
        s.run(Command::Crop).unwrap();
        drag(&mut s, (90.0, 70.0), (300.0, 300.0), Button::Primary);
        assert_eq!(s.s.crop_box(), Some(TransformBox::at(90, 70, 10, 10)));
        s.run(Command::CancelMove).unwrap();
        assert_eq!((s.tools.tool(), s.s.crop_box()), (Tool::Brush, None));
        assert_eq!(s.s.doc.width(), 100);
    }

    #[test]
    fn dragging_inside_a_selection_moves_only_its_outline() {
        let mut s = session(60, 40);
        select_box(&mut s, (10.0, 10.0), (20.0, 20.0));
        let original = s.s.doc.clone();
        drag(&mut s, (15.0, 15.0), (25.0, 12.0), Button::Primary);
        assert_eq!(bounds(&s), Rect::new(20, 7, 10, 10));
        assert!(s.s.doc == original && !s.s.is_modified());
        s.s.undo();
        assert_eq!(bounds(&s), Rect::new(10, 10, 10, 10));
        // Shift still adds, a click still deselects, and outside starts a new one.
        let shift = Mods {
            shift: true,
            ctrl: false,
        };
        assert!(!s.s.can_move_outline(&s.tools, (15.0, 15.0), shift));
        drag(&mut s, (30.0, 5.0), (35.0, 9.0), Button::Primary);
        assert_eq!(bounds(&s), Rect::new(30, 5, 5, 4));
        drag(&mut s, (32.0, 6.0), (32.0, 6.0), Button::Primary);
        assert!(!s.s.has_selection());
        // With everything selected, dragging draws a new selection.
        s.s.select_all();
        drag(&mut s, (5.0, 5.0), (15.0, 15.0), Button::Primary);
        assert_eq!(bounds(&s), Rect::new(5, 5, 10, 10));
        // The wand picks what's under a click inside, too.
        s.run(Command::ToolWand).unwrap();
        drag(&mut s, (8.0, 8.0), (8.0, 8.0), Button::Primary);
        assert_eq!(bounds(&s), Rect::new(0, 0, 60, 40));
    }

    #[test]
    fn lasso_from_corner_to_corner() {
        let mut s = session(60, 40);
        s.tools.settings.lasso_corners = true;
        s.run(Command::ToolLasso).unwrap();
        let click = |s: &mut Bench, x: f32, y: f32| drag(s, (x, y), (x, y), Button::Primary);
        for (x, y) in [(5.0, 5.0), (45.0, 5.0), (0.0, 39.0)] {
            click(&mut s, x, y);
        }
        s.s.undo(); // takes back only the last corner
        assert_eq!(s.s.corners().map(<[_]>::len), Some(2));
        click(&mut s, 5.0, 35.0);
        s.s.pointer_move(&s.tools, (50.0, 38.0), Mods::default());
        assert_eq!(s.s.drag_outline().unwrap().len(), 4); // follows the mouse
        s.run(Command::Apply).unwrap();
        assert!(s.s.corners().is_none());
        assert_eq!(bounds(&s), Rect::new(5, 5, 40, 30));
        let selected = |s: &Bench, x, y| s.s.selection.as_ref().unwrap().get(x, y);
        assert_eq!((selected(&s, 10, 10), selected(&s, 40, 30)), (255, 0));
        // Esc forgets the corners and keeps what was selected.
        click(&mut s, 50.0, 30.0);
        s.run(Command::CancelMove).unwrap();
        assert!(s.s.corners().is_none());
        assert_eq!(bounds(&s), Rect::new(5, 5, 40, 30));
    }

    #[test]
    fn opacity_covers_evenly_with_every_tool() {
        let grey = Rgba::rgb(127, 127, 127); // half black on white
        let mut s = session(60, 40);
        s.tools.settings.opacity = 50;
        s.tools.settings.size = 10;
        s.tools.settings.hardness = 1.0;
        for tool in [Tool::Brush, Tool::Pencil, Tool::Shape, Tool::Fill] {
            s.tools.settings.shape_style = ShapeStyle::Outline;
            s.s.set_tool(&mut s.tools, tool);
            s.s.pointer_down(&mut s.tools, (10.0, 20.0), Button::Primary, Mods::default());
            // Back and forth over the same place in one stroke.
            for x in [40.0, 10.0, 40.0] {
                s.s.pointer_move(&s.tools, (x, 20.0), Mods::default());
            }
            s.s.pointer_up(&s.tools, (40.0, 20.0), Mods::default());
            assert_eq!(px(&s, 25, 20), grey, "{tool:?}");
            s.s.undo();
        }
        // The outline of a filled shape hides the fill below it.
        s.tools.settings.shape_style = ShapeStyle::Both;
        s.tools.settings.color2 = Rgba::rgb(255, 0, 0);
        s.s.set_tool(&mut s.tools, Tool::Shape);
        drag(&mut s, (10.0, 5.0), (50.0, 35.0), Button::Primary);
        assert_eq!(px(&s, 12, 20), grey);
        assert_eq!(px(&s, 30, 20), Rgba::rgb(255, 127, 127));
        s.s.undo();
        // The eraser leaves half on a layer.
        s.run(Command::LayerNew).unwrap();
        let blue = Rgba::rgb(0, 0, 255);
        s.s.doc.active_mut().unwrap().raster.set(20, 20, blue);
        s.s.set_tool(&mut s.tools, Tool::Eraser);
        drag(&mut s, (20.0, 20.0), (22.0, 20.0), Button::Primary);
        let left = s.s.doc.active().unwrap().raster.get(20, 20);
        assert_eq!(left, Some(blue.with_alpha(127)));
    }

    #[test]
    fn dashed_lines_have_gaps() {
        let mut s = session(100, 20);
        s.tools.settings.size = 4;
        s.tools.settings.dashed = true;
        s.run(Command::ToolLine).unwrap();
        drag(&mut s, (5.0, 10.0), (95.0, 10.0), Button::Primary);
        let row: Vec<bool> = (0..100).map(|x| px(&s, x, 10) == Rgba::BLACK).collect();
        assert!(row[5] && row[94]); // both ends are drawn
        let dashes = row.windows(2).filter(|w| !w[0] && w[1]).count();
        assert!((3..=6).contains(&dashes), "{dashes}");
    }

    #[test]
    fn see_through_pictures_stay_see_through() {
        let mut logo = Raster::new(40, 30, RED).unwrap();
        logo.set(0, 0, Rgba::TRANSPARENT);
        let open = |r: &Raster| {
            let mut s = session(1, 1);
            s.s = Session::new(Document::from_raster(r.clone()), None);
            s
        };
        let alpha = |s: &Bench, x, y| s.s.doc.flatten().unwrap().get(x, y).unwrap().a;
        let mut s = open(&logo);
        // Painted over completely, it still counts as see-through.
        s.s.doc.active_mut().unwrap().raster.set(0, 0, RED);
        s.tools.settings.size = 4;
        s.run(Command::ToolEraser).unwrap();
        drag(&mut s, (10.0, 10.0), (12.0, 10.0), Button::Primary);
        assert_eq!((alpha(&s, 11, 10), alpha(&s, 20, 20)), (0, 255));
        s.s.undo();
        assert_eq!(alpha(&s, 11, 10), 255);

        let mut s = open(&logo);
        select_box(&mut s, (5.0, 5.0), (10.0, 10.0));
        s.run(Command::DeleteSelection).unwrap();
        assert_eq!(alpha(&s, 7, 7), 0);
        select_box(&mut s, (20.0, 5.0), (25.0, 10.0));
        s.run(Command::ToolMove).unwrap();
        drag(&mut s, (22.0, 7.0), (32.0, 17.0), Button::Primary);
        s.run(Command::Apply).unwrap();
        assert_eq!((alpha(&s, 22, 7), alpha(&s, 32, 17)), (0, 255));
        s.s.canvas_size(&s.tools, 60, 30).unwrap();
        assert_eq!(alpha(&s, 50, 10), 0);
        s.s.paste(&mut s.tools, Raster::new(10, 50, RED).unwrap(), [0.0; 4]);
        s.run(Command::EnlargeToFit).unwrap();
        s.run(Command::Apply).unwrap();
        assert_eq!((s.s.doc.height(), alpha(&s, 55, 45)), (50, 0));

        // Opaque pictures get colour 2, as before.
        let mut s = open(&Raster::new(40, 30, RED).unwrap());
        s.run(Command::ToolEraser).unwrap();
        drag(&mut s, (10.0, 10.0), (12.0, 10.0), Button::Primary);
        assert_eq!(px(&s, 11, 10), Rgba::WHITE);
        s.s.canvas_size(&s.tools, 60, 30).unwrap();
        assert_eq!(px(&s, 50, 10), Rgba::WHITE);
    }

    #[test]
    fn merging_down_keeps_the_look_and_never_drops_a_layer_unseen() {
        let mut s = session(4, 4);
        s.run(Command::LayerNew).unwrap();
        s.s.doc.active_mut().unwrap().raster.set(1, 1, RED);
        s.s.set_layer_opacity(1, 0.5);
        s.run(Command::LayerNew).unwrap();
        s.s.doc.active_mut().unwrap().raster.set(2, 2, RED);
        let look = s.s.doc.flatten().unwrap();
        s.run(Command::LayerMergeDown).unwrap();
        for (a, b) in
            s.s.doc
                .flatten()
                .unwrap()
                .pixels()
                .iter()
                .zip(look.pixels())
        {
            assert!(a.distance(*b) <= 1, "{a:?} {b:?}");
        }
        for hidden in [0, 1] {
            s.s.set_layer_visible(hidden, false);
            assert!(s.run(Command::LayerMergeDown).is_err());
            s.s.set_layer_visible(hidden, true);
        }
        assert_eq!(s.s.doc.layers().len(), 2);
    }

    #[test]
    fn new_layers_get_names_of_their_own() {
        let mut s = session(4, 4);
        s.run(Command::LayerNew).unwrap();
        s.run(Command::LayerNew).unwrap();
        s.s.select_layer(1);
        s.run(Command::LayerDelete).unwrap();
        s.run(Command::LayerNew).unwrap();
        let names: std::collections::HashSet<_> =
            s.s.doc.layers().iter().map(|l| l.name.clone()).collect();
        assert_eq!(names.len(), 3, "{names:?}");
    }

    #[test]
    fn filling_a_smooth_outline_leaves_no_halo() {
        let mut s = session(100, 100);
        s.tools.settings.shape = ShapeKind::Ellipse;
        s.tools.settings.size = 6;
        s.s.set_tool(&mut s.tools, Tool::Shape);
        drag(&mut s, (10.0, 10.0), (90.0, 90.0), Button::Primary);
        s.tools.settings.color1 = RED;
        s.run(Command::ToolFill).unwrap();
        drag(&mut s, (50.0, 50.0), (50.0, 50.0), Button::Primary);
        // From the red middle to the black line no pixel may be lighter than red.
        for y in 20..80 {
            for x in 20..50 {
                let c = px(&s, x, y);
                assert!(c.g < 25 && c.b < 25, "{x}, {y}: {c:?}");
            }
        }
        // Flat areas side by side don't bleed into each other.
        let mut s = session(20, 20);
        let pale = Rgba::rgb(250, 250, 200);
        let r = &mut s.s.doc.active_mut().unwrap().raster;
        r.fill_rect(Rect::new(10, 0, 10, 20), pale);
        s.tools.settings.color1 = RED;
        s.run(Command::ToolFill).unwrap();
        drag(&mut s, (3.0, 3.0), (3.0, 3.0), Button::Primary);
        assert_eq!((px(&s, 9, 5), px(&s, 10, 5)), (RED, pale));
    }

    #[test]
    fn arrow_keys_nudge_what_the_tool_works_on() {
        let mut s = session(60, 40);
        s.s.doc.active_mut().unwrap().raster.set(12, 12, RED);
        select_box(&mut s, (10.0, 10.0), (20.0, 20.0));
        let steps = s.s.history().len();
        for _ in 0..4 {
            s.s.nudge(&s.tools, 3, -4);
        }
        assert_eq!(bounds(&s), Rect::new(22, 0, 10, 10)); // stops at the border
        assert_eq!(s.s.history().len(), steps + 1);
        s.s.undo();
        assert_eq!(bounds(&s), Rect::new(10, 10, 10, 10));
        // With the Move tool the pixels go along, as one step.
        s.run(Command::ToolMove).unwrap();
        s.s.nudge(&s.tools, 1, 0);
        s.s.nudge(&s.tools, 10, 0);
        s.run(Command::Apply).unwrap();
        assert_eq!((px(&s, 23, 12), px(&s, 12, 12)), (RED, Rgba::WHITE));
        assert_eq!(s.s.history().len(), steps + 1);
        s.s.undo();
        assert_eq!(px(&s, 12, 12), RED);
        s.s.deselect();
        s.run(Command::Crop).unwrap();
        s.s.nudge(&s.tools, 1, 1); // no frame yet
        drag(&mut s, (5.0, 5.0), (55.0, 35.0), Button::Primary);
        s.s.nudge(&s.tools, 10, 2);
        assert_eq!(s.s.crop_box(), Some(TransformBox::at(10, 7, 50, 30)));
    }

    #[test]
    fn exporting_an_unchanged_project_leaves_it_saved() {
        let mut s = session(4, 4);
        s.run(Command::LayerNew).unwrap();
        s.s.mark_saved("a.paintrust".into());
        s.s.mark_exported("a.png".into());
        assert!(!s.s.is_modified());
        // A flat file never holds the layers, not even after undoing.
        let mut s = session(4, 4);
        s.run(Command::LayerNew).unwrap();
        s.s.mark_exported("a.png".into());
        assert!(s.s.only_layers_unsaved());
        s.s.undo();
        assert!(s.s.is_modified() && !s.s.only_layers_unsaved());
        s.s.redo();
        assert!(s.s.only_layers_unsaved());
    }

    #[test]
    fn trimming_keeps_everything_that_is_not_background() {
        let mut s = session(60, 40);
        assert!(s.run(Command::TrimBorders).is_err()); // all empty
        let r = &mut s.s.doc.active_mut().unwrap().raster;
        r.set(3, 2, Rgba::rgb(250, 251, 249)); // noise, as in a scan
        r.fill_rect(Rect::new(10, 5, 20, 30), RED);
        s.run(Command::TrimBorders).unwrap();
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (20, 30));
        assert_eq!(s.s.history().len(), 1);
        s.s.undo();
        assert_eq!(s.s.doc.width(), 60);
        // Something in one corner doesn't pass for the background.
        let r = &mut s.s.doc.active_mut().unwrap().raster;
        r.fill_rect(Rect::new(0, 0, 5, 5), RED);
        s.run(Command::TrimBorders).unwrap();
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (30, 35));
        assert!(s.run(Command::TrimBorders).is_err()); // nothing more to trim

        // See-through borders; even the faintest pixel stays.
        let mut r = Raster::new(30, 20, Rgba::TRANSPARENT).unwrap();
        r.set(4, 6, Rgba::new(0, 0, 0, 1));
        r.set(12, 9, Rgba::WHITE);
        s.s = Session::new(Document::from_raster(r), None);
        s.run(Command::TrimBorders).unwrap();
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (9, 4));
    }

    #[test]
    fn flattening_keeps_the_look() {
        let mut s = session(4, 4);
        assert!(s.run(Command::LayerFlatten).is_err());
        s.run(Command::LayerNew).unwrap();
        s.s.doc.active_mut().unwrap().raster.set(1, 1, RED);
        s.s.set_layer_opacity(1, 0.5);
        s.run(Command::LayerNew).unwrap();
        s.s.doc.active_mut().unwrap().raster.set(2, 2, RED);
        s.s.set_layer_visible(2, false);
        let look = s.s.doc.flatten().unwrap();
        s.run(Command::LayerFlatten).unwrap();
        assert_eq!(s.s.doc.layers().len(), 1);
        assert!(s.s.doc.flatten().unwrap() == look);
        s.s.undo();
        assert_eq!(s.s.doc.layers().len(), 3);
    }

    #[test]
    fn selections_grow_and_shrink() {
        let mut s = session(60, 40);
        assert!(s.s.grow_selection(1).is_err());
        select_box(&mut s, (20.0, 10.0), (30.0, 20.0));
        s.s.grow_selection(4).unwrap();
        assert_eq!(bounds(&s), Rect::new(16, 6, 18, 18));
        let sel = s.s.selection.clone().unwrap();
        assert_eq!((sel.get(16, 6), sel.get(16, 12)), (0, 255)); // round corners
        s.s.undo();
        s.s.grow_selection(-3).unwrap();
        assert_eq!(bounds(&s), Rect::new(23, 13, 4, 4));
        assert!(s.s.grow_selection(-3).is_err()); // nothing would be left
        assert_eq!(bounds(&s), Rect::new(23, 13, 4, 4));
        // It stops at the border of the picture, and shrinking doesn't leave it.
        select_box(&mut s, (0.0, 0.0), (10.0, 10.0));
        s.s.grow_selection(100).unwrap();
        assert_eq!(bounds(&s), Rect::new(0, 0, 60, 40));
        select_box(&mut s, (0.0, 0.0), (10.0, 10.0));
        s.s.grow_selection(-2).unwrap();
        assert_eq!(bounds(&s), Rect::new(0, 0, 8, 8));
        assert!(!s.s.is_modified());
    }

    #[test]
    fn whole_image_operations_undo() {
        let mut s = session(30, 20);
        s.s.doc.active_mut().unwrap().raster.set(0, 0, Rgba::BLACK);
        s.run(Command::RotateRight).unwrap();
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (20, 30));
        assert_eq!(px(&s, 19, 0), Rgba::BLACK);
        s.run(Command::FlipHorizontal).unwrap();
        s.run(Command::InvertColors).unwrap();
        s.s.resize(&s.tools, 10, 15).unwrap();
        s.s.canvas_size(&s.tools, 40, 40).unwrap();
        assert!(s.s.resize(&s.tools, 0, 1).is_err());
        for _ in 0..5 {
            s.s.undo();
        }
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (30, 20));
        assert_eq!(px(&s, 0, 0), Rgba::BLACK);
    }

    #[test]
    fn layer_commands_and_merge() {
        let mut s = session(10, 10);
        s.run(Command::LayerNew).unwrap();
        s.run(Command::LayerDuplicate).unwrap();
        assert_eq!(s.s.doc.layers().len(), 3);
        s.run(Command::LayerMergeDown).unwrap();
        s.run(Command::LayerDelete).unwrap();
        assert!(s.run(Command::LayerDelete).is_err());
        s.s.undo();
        assert_eq!(s.s.doc.layers().len(), 2);
        s.s.set_layer_opacity(0, f32::NAN);
        assert_eq!(s.s.doc.layer(0).unwrap().opacity, 1.0);
    }

    #[test]
    fn settings_commands() {
        let mut s = session(4, 4);
        s.run(Command::SwapColors).unwrap();
        assert_eq!(s.tools.settings.color1, Rgba::WHITE);
        for _ in 0..100 {
            s.run(Command::SizeUp).unwrap();
        }
        assert_eq!(s.tools.settings.size, MAX_BRUSH);
        for _ in 0..100 {
            s.run(Command::SizeDown).unwrap();
        }
        assert_eq!(s.tools.settings.size, 1);
        s.run(Command::StabilizerHigh).unwrap();
        assert_eq!(s.tools.is_checked(Command::StabilizerHigh), Some(true));
        s.run(Command::PixelArt).unwrap();
        assert_eq!(s.tools.tool(), Tool::Pencil);
        assert!(!s.run(Command::Save).unwrap());
    }

    #[test]
    fn stabilized_spray_and_pencil_do_not_panic_at_edges() {
        let mut s = session(16, 16);
        s.tools.settings.stabilizer = 80;
        for tool in [
            Command::ToolSpray,
            Command::ToolPencil,
            Command::ToolEraser,
            Command::ToolBrush,
        ] {
            s.run(tool).unwrap();
            drag(&mut s, (-50.0, -50.0), (500.0, 40.0), Button::Primary);
            drag(
                &mut s,
                (f32::NAN, 3.0),
                (3.0, f32::INFINITY),
                Button::Primary,
            );
        }
    }

    const RED: Rgba = Rgba::rgb(255, 0, 0);

    fn select_box(s: &mut Bench, a: (f32, f32), b: (f32, f32)) {
        s.run(Command::ToolSelectRect).unwrap();
        s.drag_with(&[a, b], Mods::default());
    }

    #[test]
    fn painting_filling_and_shapes_stay_inside_the_selection() {
        let mut s = session(40, 40);
        select_box(&mut s, (10.0, 10.0), (20.0, 30.0));
        s.tools.settings.color1 = RED;
        for tool in [Command::ToolBrush, Command::ToolPencil, Command::ToolLine] {
            s.run(tool).unwrap();
            assert!(s.s.has_selection()); // switching tools keeps it
            drag(&mut s, (0.0, 20.0), (39.0, 20.0), Button::Primary);
            assert_eq!(px(&s, 15, 20), RED);
            assert_eq!((px(&s, 5, 20), px(&s, 25, 20)), (Rgba::WHITE, Rgba::WHITE));
            s.s.undo();
            assert_eq!(px(&s, 15, 20), Rgba::WHITE);
        }
        s.run(Command::ToolFill).unwrap();
        s.down((15.0, 12.0), Button::Primary, Mods::default());
        assert_eq!((px(&s, 10, 10), px(&s, 19, 29)), (RED, RED));
        assert_eq!((px(&s, 9, 10), px(&s, 20, 29)), (Rgba::WHITE, Rgba::WHITE));
        let steps = s.s.history().len();
        s.down((2.0, 2.0), Button::Primary, Mods::default()); // outside: nothing
        s.run(Command::ToolBrush).unwrap();
        drag(&mut s, (1.0, 1.0), (5.0, 1.0), Button::Primary);
        assert_eq!(s.s.history().len(), steps);
    }

    #[test]
    fn lasso_delete_leaves_pixels_outside_the_outline() {
        // Lienzo wipes the whole bounding box here; we must not.
        let mut s = session(100, 100);
        s.s.doc.active_mut().unwrap().raster = Raster::new(100, 100, RED).unwrap();
        s.run(Command::ToolLasso).unwrap();
        s.drag_with(&[(10., 10.), (60., 10.), (10., 60.)], Mods::default());
        s.run(Command::DeleteSelection).unwrap();
        assert_eq!(px(&s, 15, 15), Rgba::WHITE);
        assert_eq!(px(&s, 55, 55), RED);
        assert!(s.s.has_selection());
        s.s.undo();
        assert_eq!(px(&s, 15, 15), RED);
    }

    #[test]
    fn modifier_keys_and_modes_combine_selections() {
        let mut s = session(50, 50);
        let shift = Mods {
            shift: true,
            ctrl: false,
        };
        let ctrl = Mods {
            shift: false,
            ctrl: true,
        };
        let bounds = |s: &Bench| s.s.selection.as_ref().map(|s| s.bounds());
        select_box(&mut s, (0.0, 0.0), (10.0, 10.0));
        s.drag_with(&[(20.0, 0.0), (30.0, 5.0)], shift);
        assert_eq!(bounds(&s), Some(Rect::new(0, 0, 30, 10))); // not a square
        s.drag_with(&[(0.0, 0.0), (15.0, 50.0)], ctrl);
        assert_eq!(bounds(&s), Some(Rect::new(20, 0, 10, 5)));
        s.drag_with(&[(5.0, 5.0)], shift); // a stray click changes nothing
        assert_eq!(bounds(&s), Some(Rect::new(20, 0, 10, 5)));
        s.drag_with(&[(5.0, 5.0)], Mods::default()); // a plain click deselects
        assert_eq!(bounds(&s), None);
        s.s.undo();
        s.s.undo();
        s.s.undo();
        assert_eq!(bounds(&s), Some(Rect::new(0, 0, 10, 10)));
        assert!(!s.s.is_modified()); // selecting alone is not a change to save
        s.s.redo();
        assert_eq!(bounds(&s), Some(Rect::new(0, 0, 30, 10)));
        s.tools.settings.select_mode = SelectMode::Intersect;
        s.drag_with(&[(5.0, 5.0), (25.0, 25.0)], Mods::default());
        assert_eq!(bounds(&s), Some(Rect::new(5, 5, 5, 5)));
    }

    #[test]
    fn wand_selects_similar_colour_and_invert_flips_it() {
        let mut s = session(20, 20);
        let r = &mut s.s.doc.active_mut().unwrap().raster;
        r.fill_rect(Rect::new(2, 2, 4, 4), RED);
        r.fill_rect(Rect::new(12, 12, 4, 4), RED);
        s.tools.settings.smooth_selection = false;
        s.run(Command::ToolWand).unwrap();
        s.down((3.0, 3.0), Button::Primary, Mods::default());
        let sel = |s: &Bench, x, y| s.s.selection.as_ref().unwrap().get(x, y);
        assert_eq!((sel(&s, 3, 3), sel(&s, 13, 13), sel(&s, 0, 0)), (255, 0, 0));
        s.tools.settings.wand_connected = false;
        // Inside the selection, a click counts once the button is let go.
        drag(&mut s, (3.0, 3.0), (3.0, 3.0), Button::Primary);
        assert_eq!(
            (sel(&s, 3, 3), sel(&s, 13, 13), sel(&s, 0, 0)),
            (255, 255, 0)
        );
        s.run(Command::InvertSelection).unwrap();
        assert_eq!((sel(&s, 3, 3), sel(&s, 0, 0)), (0, 255));
        // The active layer is empty, but "all layers" still sees the red square.
        s.run(Command::LayerNew).unwrap();
        s.tools.settings.wand_all_layers = true;
        s.down((3.0, 3.0), Button::Primary, Mods::default());
        assert_eq!((sel(&s, 3, 3), sel(&s, 0, 0)), (255, 0));
    }

    #[test]
    fn soft_edges_blend_and_lifting_without_moving_changes_nothing() {
        let mut s = session(60, 60);
        s.s.doc.active_mut().unwrap().raster = Raster::new(60, 60, RED).unwrap();
        s.tools.settings.feather = 6;
        select_box(&mut s, (20.0, 20.0), (40.0, 40.0));
        let original = s.s.doc.clone();
        s.run(Command::ToolMove).unwrap();
        s.drag_with(&[(30.0, 30.0)], Mods::default());
        s.run(Command::ToolBrush).unwrap();
        assert_eq!(s.s.doc, original);
        s.run(Command::DeleteSelection).unwrap();
        let edge = px(&s, 20, 30);
        assert!(edge.g > 60 && edge.g < 200, "{edge:?}");
        assert!(px(&s, 30, 30).g > 250);
        assert_eq!(px(&s, 5, 30), RED);
    }

    #[test]
    fn moving_a_lasso_piece_keeps_its_shape_and_rotates_around_its_middle() {
        let mut s = session(100, 100);
        s.s.doc.active_mut().unwrap().raster = Raster::new(100, 100, RED).unwrap();
        s.tools.settings.color2 = Rgba::BLACK;
        s.tools.settings.smooth_selection = false;
        s.run(Command::ToolLasso).unwrap();
        s.drag_with(&[(10., 10.), (30., 10.), (10., 30.)], Mods::default());
        s.run(Command::ToolMove).unwrap();
        s.drag_with(&[(15.0, 15.0), (65.0, 65.0)], Mods::default());
        assert_eq!(px(&s, 12, 12), Rgba::BLACK); // the hole
        assert_eq!(px(&s, 29, 29), RED); // in the box, but not in the lasso
        s.run(Command::Rotate180).unwrap();
        s.run(Command::ToolBrush).unwrap();
        let sel = s.s.selection.as_ref().unwrap();
        assert_eq!(sel.bounds(), Rect::new(60, 60, 19, 19));
        assert_eq!((sel.get(61, 61), sel.get(77, 77)), (0, 255));
        s.run(Command::ToolMove).unwrap();
        s.drag_with(&[(0.0, 0.0), (900.0, 0.0)], Mods::default()); // right off the picture
        s.run(Command::ToolBrush).unwrap();
        assert!(!s.s.has_selection());
    }

    #[test]
    fn two_pictures_share_one_toolbox() {
        let mut a = session(20, 20);
        let mut other = Session::new(Document::new(20, 20, Rgba::WHITE).unwrap(), None);
        a.tools.settings.color1 = RED;
        other.pointer_down(&mut a.tools, (5.0, 5.0), Button::Primary, Mods::default());
        other.pointer_up(&a.tools, (5.0, 5.0), Mods::default());
        assert_eq!(other.doc.sample(5, 5), Some(RED));
        assert_eq!((a.s.history().len(), other.history().len()), (0, 1));
    }

    fn grab(s: &mut Bench, h: Handle, from: (f32, f32), to: (f32, f32), m: Mods) {
        s.s.grab_handle(&s.tools, h, from);
        s.s.pointer_move(&s.tools, to, m);
        s.s.pointer_up(&s.tools, to, m);
    }

    fn bounds(s: &Bench) -> Rect {
        s.s.selection.as_ref().unwrap().bounds()
    }

    #[test]
    fn paste_lands_where_you_look_and_cancel_forgets_it() {
        let mut s = session(100, 80);
        let original = s.s.doc.clone();
        let piece = Raster::new(20, 10, RED).unwrap();
        s.s.paste(&mut s.tools, piece.clone(), [40.0, 30.0, 80.0, 60.0]);
        assert_eq!((px(&s, 50, 40), px(&s, 69, 49)), (RED, RED));
        assert_eq!(px(&s, 49, 40), Rgba::WHITE);
        s.run(Command::CancelMove).unwrap();
        assert_eq!(s.s.doc, original);
        assert!(s.s.history().is_empty() && !s.s.has_selection());
        // Looking at a corner or outside the picture still lands inside it.
        for view in [[90.0, 70.0, 100.0, 80.0], [500.0, 500.0, 600.0, 600.0]] {
            s.s.paste(&mut s.tools, piece.clone(), view);
            assert!(!s.s.floating_sticks_out());
            s.run(Command::CancelMove).unwrap();
        }
    }

    #[test]
    fn big_paste_can_enlarge_the_canvas() {
        let mut s = session(30, 20);
        s.tools.settings.color2 = Rgba::rgb(0, 0, 255);
        s.run(Command::LayerNew).unwrap();
        s.s.paste(&mut s.tools, Raster::new(50, 10, RED).unwrap(), [0.0; 4]);
        assert!(s.s.floating_sticks_out());
        // Moved up and left too, so the canvas has to grow on three sides.
        s.drag_with(&[(5.0, 8.0), (0.0, 0.0)], Mods::default());
        s.run(Command::EnlargeToFit).unwrap();
        assert!(!s.s.floating_sticks_out());
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (50, 23));
        assert_eq!((px(&s, 0, 0), px(&s, 49, 9)), (RED, RED));
        assert_eq!(px(&s, 10, 12), Rgba::WHITE); // the old picture, shifted
        assert_eq!(px(&s, 1, 12), Rgba::rgb(0, 0, 255)); // new background
        assert_eq!(s.s.doc.layer(1).unwrap().raster.get(1, 12).unwrap().a, 0);
        s.run(Command::Apply).unwrap();
        assert_eq!(bounds(&s), Rect::new(0, 0, 50, 10));
        s.s.undo(); // the paste
        s.s.undo(); // the canvas
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (30, 20));
        assert_eq!(px(&s, 0, 0), Rgba::WHITE);
    }

    #[test]
    fn enlarging_around_a_lifted_selection_keeps_the_hole() {
        let mut s = session(30, 30);
        s.s.doc.active_mut().unwrap().raster = Raster::new(30, 30, RED).unwrap();
        select_box(&mut s, (0.0, 0.0), (10.0, 10.0));
        s.run(Command::ToolMove).unwrap();
        s.drag_with(&[(5.0, 5.0), (-5.0, 5.0)], Mods::default());
        s.run(Command::EnlargeToFit).unwrap();
        s.run(Command::Apply).unwrap();
        assert_eq!((s.s.doc.width(), s.s.doc.height()), (40, 30));
        assert_eq!((px(&s, 5, 5), px(&s, 15, 5)), (RED, Rgba::WHITE));
        assert_eq!((px(&s, 5, 15), px(&s, 15, 15)), (Rgba::WHITE, RED));
        s.s.undo();
        s.s.undo();
        assert_eq!((px(&s, 5, 5), s.s.doc.width()), (RED, 30));
    }

    #[test]
    fn scaling_down_and_back_up_loses_nothing() {
        let mut s = session(100, 100);
        let r = &mut s.s.doc.active_mut().unwrap().raster;
        for i in 0..20 {
            r.set(20 + i, 20 + (i * 7) % 20, RED);
        }
        let original = s.s.doc.clone();
        select_box(&mut s, (20.0, 20.0), (40.0, 40.0));
        s.run(Command::ToolMove).unwrap();
        let corner = Handle::Scale(1, 1);
        grab(&mut s, corner, (40.0, 40.0), (24.0, 24.0), Mods::default());
        assert_eq!(s.s.transform_box(&s.tools).unwrap().size, (4, 4));
        assert_ne!(s.s.doc, original);
        grab(&mut s, corner, (24.0, 24.0), (40.0, 40.0), Mods::default());
        assert_eq!(s.s.doc, original);
        // Shift lets go of the proportions.
        let shift = Mods {
            shift: true,
            ctrl: false,
        };
        grab(&mut s, corner, (40.0, 40.0), (60.0, 50.0), shift);
        s.run(Command::Apply).unwrap();
        assert_eq!(bounds(&s), Rect::new(20, 20, 40, 30));
        s.s.undo();
        assert_eq!(s.s.doc, original);
        assert_eq!(bounds(&s), Rect::new(20, 20, 20, 20));
    }

    #[test]
    fn turning_and_flipping_a_piece() {
        let mut s = session(100, 100);
        let mut piece = Raster::new(40, 20, RED).unwrap();
        piece.fill_rect(Rect::new(0, 0, 10, 20), Rgba::BLACK);
        s.s.paste(&mut s.tools, piece, [0.0, 0.0, 100.0, 100.0]); // (30,40)-(70,60)
        s.run(Command::RotateRight).unwrap();
        assert_eq!((px(&s, 50, 32), px(&s, 50, 68)), (Rgba::BLACK, RED));
        assert_eq!(px(&s, 32, 50), Rgba::WHITE);
        s.run(Command::FlipVertical).unwrap();
        assert_eq!((px(&s, 50, 32), px(&s, 50, 68)), (RED, Rgba::BLACK));
        let shift = Mods {
            shift: true,
            ctrl: false,
        };
        // From straight up, a bit more than a quarter turn: Shift snaps it to 90°.
        grab(&mut s, Handle::Rotate, (50.0, 10.0), (90.0, 52.0), shift);
        assert_eq!((px(&s, 32, 50), px(&s, 68, 50)), (Rgba::BLACK, RED));
        let b = s.s.transform_box(&s.tools).unwrap();
        s.s.place_floating(&s.tools, b.with_angle(b.angle + 45.0))
            .unwrap();
        s.run(Command::Apply).unwrap();
        let sel = s.s.selection.as_ref().unwrap();
        assert_eq!((sel.get(50, 50), sel.get(35, 65)), (255, 0));
        assert_eq!((px(&s, 40, 40), px(&s, 65, 35)), (Rgba::BLACK, Rgba::WHITE));
    }

    fn hack() -> [text::Face<'static>; 1] {
        [text::Face {
            data: epaint_default_fonts::HACK_REGULAR,
            index: 0,
            bold: false,
            italic: false,
        }]
    }

    #[test]
    fn text_can_be_changed_and_moved_until_it_is_put_down() {
        let mut s = session(200, 100);
        let clean = s.s.doc.clone();
        s.run(Command::ToolText).unwrap();
        s.down((10.0, 10.0), Button::Primary, Mods::default());
        assert!(s.s.is_editing_text());
        let type_in = |s: &mut Bench, t: &str, at| {
            s.s.edit_text(&s.tools, t, &hack(), at).unwrap();
        };
        type_in(&mut s, "Hello", (10.0, 10.0));
        let first = s.s.doc.clone();
        assert_ne!(first, clean);
        type_in(&mut s, "Something longer", (30.0, 50.0));
        s.tools.settings.color1 = RED;
        type_in(&mut s, "Hello", (10.0, 10.0));
        assert_ne!(s.s.doc, first); // red now
        s.tools.settings.color1 = Rgba::BLACK;
        type_in(&mut s, "Hello", (10.0, 10.0));
        assert_eq!(s.s.doc, first); // nothing left of the earlier versions
        assert!(s.s.history().is_empty());
        // Any other action puts it down as one step.
        s.run(Command::ToolBrush).unwrap();
        assert!(!s.s.is_editing_text());
        assert_eq!((s.s.history().len(), &s.s.doc), (1, &first));
        s.s.undo();
        assert_eq!(s.s.doc, clean);
        s.s.redo();
        assert_eq!(s.s.doc, first);
        s.s.undo();

        // Cancelled or empty text leaves no trace.
        s.run(Command::ToolText).unwrap();
        s.down((10.0, 10.0), Button::Primary, Mods::default());
        type_in(&mut s, "Hello", (10.0, 10.0));
        s.s.cancel_text();
        s.down((10.0, 10.0), Button::Primary, Mods::default());
        s.s.settle();
        assert_eq!((s.s.history().len(), &s.s.doc), (0, &clean));
        assert!(s.s.edit_text(&s.tools, "x", &hack(), (0.0, 0.0)).is_err());
    }

    #[test]
    fn text_stays_inside_the_selection() {
        let mut s = session(200, 60);
        select_box(&mut s, (0.0, 0.0), (40.0, 60.0));
        s.run(Command::ToolText).unwrap();
        s.down((5.0, 5.0), Button::Primary, Mods::default());
        s.s.edit_text(&s.tools, "MMMMMMMM", &hack(), (5.0, 5.0))
            .unwrap();
        s.s.settle();
        let inked =
            |x0: u32, x1: u32| (x0..x1).any(|x| (0..60).any(|y| px(&s, x, y) != Rgba::WHITE));
        assert!(inked(0, 40) && !inked(40, 200));
    }

    #[test]
    fn every_layer_change_can_be_undone() {
        let mut s = session(4, 4);
        s.run(Command::LayerNew).unwrap();
        s.s.doc.active_mut().unwrap().raster.set(1, 1, RED);
        let mut states = vec![s.s.doc.clone()];
        let base = s.s.history().len();
        s.s.set_layer_visible(0, false);
        s.s.set_layer_visible(0, false); // no change, no step
        states.push(s.s.doc.clone());
        s.s.set_layer_visible(0, true);
        states.push(s.s.doc.clone());
        s.s.rename_layer(1, " Notes ");
        s.s.rename_layer(1, "Notes"); // the same name
        s.s.rename_layer(1, "  ");
        assert_eq!(s.s.doc.layer(1).unwrap().name, "Notes");
        states.push(s.s.doc.clone());
        // One drag of the slider is one step, the next drag another.
        for last in [0.5, 0.25] {
            for v in [0.9, 0.7, last] {
                s.s.set_layer_opacity(1, v);
            }
            s.s.finish_opacity();
            states.push(s.s.doc.clone());
        }
        for c in [
            Command::LayerDuplicate,
            Command::LayerDown,
            Command::LayerMergeDown,
            Command::LayerNew,
            Command::LayerDelete,
            Command::LayerNew,
            Command::LayerFlatten,
            Command::RotateRight,
        ] {
            s.run(c).unwrap();
            states.push(s.s.doc.clone());
        }
        assert_eq!(s.s.history().len() - base, states.len() - 1);
        for _ in 0..2 {
            for want in states.iter().rev().skip(1) {
                s.s.undo();
                assert_eq!(&s.s.doc, want);
            }
            for want in states.iter().skip(1) {
                s.s.redo();
                assert_eq!(&s.s.doc, want);
            }
        }
        // Undo right after dragging, before the slider is let go.
        let before = s.s.doc.clone();
        s.s.set_layer_opacity(0, 0.1);
        s.s.undo();
        assert_eq!(s.s.doc, before);
    }

    #[test]
    fn failed_layer_changes_leave_no_step() {
        let mut s = session(4, 4);
        let before = s.s.doc.clone();
        for c in [
            Command::LayerDelete,
            Command::LayerMergeDown,
            Command::LayerUp,
            Command::LayerDown,
        ] {
            assert!(s.run(c).is_err());
        }
        assert_eq!((s.s.history().len(), &s.s.doc), (0, &before));
    }
}
