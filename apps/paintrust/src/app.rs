//! The egui shell: draws the session and turns clicks, drags and key presses into
//! catalog commands and pointer events. Painting logic lives in `paintrust-core`.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CursorIcon, KeyboardShortcut, Layout, Modifiers,
    Pos2, Rect as ERect, Sense, Stroke, TextureHandle, TextureOptions, Vec2, pos2, vec2,
};
use paintrust_core::canvas::{Raster, Rect};
use paintrust_core::color::{PAINT_PALETTE, Rgba};
use paintrust_core::commands::{self, CATALOG, Command, Key, Menu, Shortcut};
use paintrust_core::document::Document;
use paintrust_core::filters::Filter;
use paintrust_core::io::{self, FileKind};
use paintrust_core::selection::{MAX_FEATHER, MAX_GROWTH, SelectMode};
use paintrust_core::session::{Button, Feedback, Mods, Outline, Session};
use paintrust_core::shapes::{ShapeKind, ShapeStyle};
use paintrust_core::text;
use paintrust_core::toolbox::{MAX_BRUSH, Tool, Toolbox};
use paintrust_core::transform::{Handle, TransformBox};
use rfd::MessageDialogResult;

use crate::icons::Icons;
use crate::recovery::{Leftover, Recovery, Schedule};
use crate::store::{Store, Window};
use crate::system_theme::System;
use crate::{fonts, theme};

mod adjust;
mod ask;
mod jpeg;
mod panels;

/// Everything still fits at this size.
pub const MIN_WINDOW: [f32; 2] = [800.0, 560.0];
pub const APP_NAME: &str = "Paintrust";
/// For the title bar and the About window.
pub const NAME_AND_VERSION: &str = concat!("Paintrust ", env!("CARGO_PKG_VERSION"));
const ZOOMS: [f32; 13] = [
    0.125, 0.25, 0.5, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0,
];
/// A deferred change to the session, applied after a dialog closes.
type SessionEdit = Box<dyn FnOnce(&mut Session, &Toolbox) -> paintrust_core::Result<()>>;

/// Lines and handles drawn over the picture.
const ACCENT: Color32 = Color32::from_rgb(0x2b, 0x9c, 0x86);

struct Tile {
    rect: Rect,
    texture: TextureHandle,
}

/// The window of one adjustment or effect.
struct Adjust {
    filter: Filter,
    preview: bool,
    /// What the picture shows now.
    shown: Option<Filter>,
    /// Only for levels.
    histogram: Option<Box<[u32; 256]>>,
}

/// A mouse event over the window, with its place on screen.
#[derive(Clone, Copy)]
enum Mouse {
    Press(Button, Pos2),
    Move(Pos2),
    Release(Button, Pos2),
}

/// Moving the view by hand.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Panning {
    No,
    /// Dragging would move the view.
    Ready,
    Pulling,
}

struct View {
    zoom: f32,
    /// Canvas top-left relative to the canvas panel's top-left, in screen points.
    offset: Vec2,
    /// Keeps the whole picture in view until you zoom or pan.
    fit: bool,
    panel: ERect,
}

/// Text being typed. The session draws it on the picture.
struct TextBox {
    at: (f32, f32),
    content: String,
    focus: bool,
    /// Width and height of the text as last drawn.
    size: (f32, f32),
    drawn: Option<TextLook>,
    /// While dragging: from the mouse to the text's corner.
    grab: Option<(f32, f32)>,
}

/// Everything the drawn text depends on.
#[derive(PartialEq)]
struct TextLook {
    at: (f32, f32),
    content: String,
    font: String,
    size: f32,
    style: (bool, bool, bool),
    color: Rgba,
    opacity: u8,
}

impl TextBox {
    /// Whether a picture position is on the text, or close enough to grab it.
    fn holds(&self, (x, y): (f32, f32), zoom: f32) -> bool {
        let slack = 6.0 / zoom;
        let (dx, dy) = (x - self.at.0, y - self.at.1);
        !self.content.is_empty()
            && dx >= -slack
            && dy >= -slack
            && dx <= self.size.0 + slack
            && dy <= self.size.1 + slack
    }
}

enum Dialog {
    New {
        w: u32,
        h: u32,
        see_through: bool,
    },
    Resize {
        w: u32,
        h: u32,
        keep: bool,
    },
    CanvasSize {
        w: u32,
        h: u32,
    },
    Grow {
        by: u32,
        shrink: bool,
    },
    Palette {
        query: String,
        focus: bool,
    },
    Adjust(Adjust),
    Jpeg(jpeg::Jpeg),
    /// Pictures that were unsaved when Paintrust stopped unexpectedly.
    Recover(Vec<Leftover>),
}

pub struct PaintApp {
    /// The open picture. Everything tied to one picture lives in here, so opening
    /// several at once only needs a list of these.
    session: Session,
    tools: Toolbox,
    view: View,
    /// The picture on the graphics card, in one piece if that can take it.
    tiles: Vec<Tile>,
    texture_key: (u32, u32, bool),
    checker: Option<TextureHandle>,
    show_grid: bool,
    show_status: bool,
    show_history: bool,
    /// The first row of the history: how the picture came to be here.
    history_start: String,
    /// The row the history list last scrolled to.
    history_row: usize,
    full_screen: bool,
    drawing: Option<Button>,
    /// The handle being dragged.
    grabbed: Option<Handle>,
    panning: Panning,
    /// When the spray last sprayed.
    sprayed_at: f64,
    /// A menu or list was open when this frame began; a click only closes it.
    popup_open: bool,
    last_pointer: Option<(f32, f32)>,
    hover: Option<(f32, f32)>,
    text_box: Option<TextBox>,
    /// Installed fonts, read when the Text tool is first used.
    fonts: Option<fonts::Library>,
    font_filter: String,
    /// The font under the mouse in the open list, shown on the picture right away.
    font_hover: Option<String>,
    font_list_open: bool,
    dialog: Option<Dialog>,
    status: Option<String>,
    allow_close: bool,
    /// Saving because the picture is about to be closed, so nothing can be asked later.
    leaving: bool,
    window_title: String,
    icons: Rc<Icons>,
    picker: panels::Picker,
    /// Small pictures of the layers, redrawn after a change.
    thumbs: Vec<TextureHandle>,
    thumbs_stale: bool,
    /// A layer whose name is being edited.
    renaming: Option<(usize, String)>,
    store: Store,
    recovery: Recovery,
    schedule: Schedule,
    /// The window's clock when it last moved, and when that was. It stands still while the
    /// window is hidden.
    clock: (f64, Instant),
    /// The desktop's theme, asked for when it's first needed.
    system: Option<System>,
    /// Picked from the list of recent files.
    open_next: Option<PathBuf>,
    clipboard: Option<arboard::Clipboard>,
}

impl PaintApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        store: Store,
        initial_file: Option<PathBuf>,
    ) -> Self {
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        fonts::install_ui_fonts(&cc.egui_ctx);
        theme::install(&cc.egui_ctx);
        let mut app = Self {
            session: Session::default(),
            tools: Toolbox::with(store.saved.tools.clone()),
            view: View {
                zoom: 1.0,
                offset: Vec2::ZERO,
                fit: true,
                panel: ERect::NOTHING,
            },
            tiles: Vec::new(),
            texture_key: (0, 0, false),
            checker: None,
            show_grid: store.saved.grid,
            show_status: !store.saved.hide_status,
            show_history: !store.saved.hide_history,
            history_start: panels::history_start(None),
            history_row: 0,
            full_screen: false,
            drawing: None,
            grabbed: None,
            panning: Panning::No,
            sprayed_at: 0.0,
            popup_open: false,
            last_pointer: None,
            hover: None,
            text_box: None,
            fonts: None,
            font_filter: String::new(),
            font_hover: None,
            font_list_open: false,
            dialog: None,
            status: None,
            allow_close: false,
            leaving: false,
            window_title: String::new(),
            icons: Rc::new(Icons::load()),
            picker: panels::Picker::default(),
            thumbs: Vec::new(),
            thumbs_stale: true,
            renaming: None,
            recovery: Recovery::new(store.recovery_folder()),
            schedule: Schedule::default(),
            clock: (0.0, Instant::now()),
            system: None,
            open_next: None,
            store,
            clipboard: None,
        };
        app.apply_theme(&cc.egui_ctx);
        if let Some(path) = initial_file {
            app.open_path(&path);
        }
        let found = app.recovery.leftovers();
        if !found.is_empty() {
            app.dialog = Some(Dialog::Recover(found));
        }
        app
    }

    /// Dark or light as chosen, otherwise like the desktop. Dark if that isn't known.
    fn apply_theme(&mut self, ctx: &egui::Context) {
        let dark = self.store.saved.dark.unwrap_or_else(|| {
            let system = self.system.get_or_insert_with(|| {
                if cfg!(test) {
                    System::default() // the same result on every desktop
                } else {
                    System::follow(ctx)
                }
            });
            system.is_dark().unwrap_or(true)
        });
        ctx.set_theme(theme::mode(dark));
    }

    // ---- Commands ----------------------------------------------------------------

    /// Last-resort guard: a bug in a command shows a message and keeps the picture.
    fn dispatch(&mut self, command: Command, ctx: &egui::Context) {
        if !self.allowed(command) {
            return;
        }
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| self.run(command, ctx)));
        if outcome.is_err() {
            let id = commands::spec_of(command).map_or("unknown", |s| s.id);
            ask::show_error(&format!(
                "Something went wrong while running \"{id}\". Your picture is still here; please save it."
            ));
        }
    }

    /// While a dialog is open or an adjustment is tried out, only the view may change.
    fn allowed(&self, command: Command) -> bool {
        !(self.session.is_adjusting() || self.dialog.is_some())
            || matches!(
                command,
                Command::ZoomIn
                    | Command::ZoomOut
                    | Command::Zoom100
                    | Command::ZoomFit
                    | Command::Gridlines
                    | Command::DesktopTheme
                    | Command::DarkTheme
                    | Command::HistoryList
                    | Command::StatusBar
                    | Command::FullScreen
                    | Command::Exit
            )
    }

    fn adjust(&mut self, filter: Filter) {
        if let Err(e) = self.session.begin_adjust() {
            self.report(Err(e));
            return;
        }
        let levels = matches!(filter, Filter::Levels { .. });
        self.dialog = Some(Dialog::Adjust(Adjust {
            filter,
            preview: true,
            shown: None,
            histogram: levels.then(|| Box::new(self.session.histogram())),
        }));
    }

    fn run(&mut self, command: Command, ctx: &egui::Context) {
        self.status = None;
        match command {
            Command::New => {
                if self.confirm_discard() {
                    let (w, h) = (self.session.doc.width(), self.session.doc.height());
                    self.dialog = Some(Dialog::New {
                        w,
                        h,
                        see_through: false,
                    });
                }
            }
            Command::Open => self.open_file(),
            Command::Save => {
                self.save();
            }
            Command::SaveAs => {
                self.save_as();
            }
            Command::Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Command::Cut => {
                if self.copy() {
                    let result = self
                        .session
                        .run(&mut self.tools, Command::DeleteSelection)
                        .map(|_| ());
                    self.report(result);
                }
            }
            Command::Copy => {
                self.copy();
            }
            Command::Paste => self.paste(),
            Command::Resize => {
                let (w, h) = (self.session.doc.width(), self.session.doc.height());
                self.dialog = Some(Dialog::Resize { w, h, keep: true });
            }
            Command::CanvasSize => {
                let (w, h) = (self.session.doc.width(), self.session.doc.height());
                self.dialog = Some(Dialog::CanvasSize { w, h });
            }
            Command::GrowSelection => {
                self.dialog = Some(Dialog::Grow {
                    by: 2,
                    shrink: false,
                });
            }
            Command::EnlargeToFit => {
                let centre = |s: &Self| s.session.transform_box(&s.tools).map(|b| b.centre);
                let before = centre(self);
                let result = self.session.run(&mut self.tools, command).map(|_| ());
                // Growing to the left or top shifts the picture; keep the view still.
                if let (Some(a), Some(b)) = (before, centre(self)) {
                    let shift = vec2((b.0 - a.0) as f32, (b.1 - a.1) as f32);
                    self.view.offset -= shift * self.view.zoom;
                }
                self.report(result);
            }
            Command::Brightness => self.adjust(Filter::BRIGHTNESS),
            Command::Hue => self.adjust(Filter::HUE),
            Command::Levels => self.adjust(Filter::LEVELS),
            Command::Blur => self.adjust(Filter::BLUR),
            Command::Sharpen => self.adjust(Filter::SHARPEN),
            Command::Pixelate => self.adjust(Filter::PIXELATE),
            Command::ZoomIn => self.step_zoom(true),
            Command::ZoomOut => self.step_zoom(false),
            Command::Zoom100 => {
                let c = self.view.panel.center();
                self.zoom_at(c, 1.0);
            }
            Command::ZoomFit => self.view.fit = true,
            Command::Gridlines => self.show_grid = !self.show_grid,
            Command::DarkTheme => {
                let dark = ctx.theme() != egui::Theme::Dark;
                self.store.saved.dark = Some(dark);
                self.apply_theme(ctx);
            }
            Command::DesktopTheme => {
                self.store.saved.dark = match self.store.saved.dark {
                    Some(_) => None,
                    None => Some(ctx.theme() == egui::Theme::Dark), // stays as it is now
                };
                self.apply_theme(ctx);
            }
            Command::Recover => {
                let found = self.recovery.leftovers();
                if found.is_empty() {
                    self.status = Some("There are no unsaved pictures to recover".to_owned());
                } else {
                    self.dialog = Some(Dialog::Recover(found));
                }
            }
            Command::HistoryList => self.show_history = !self.show_history,
            Command::StatusBar => self.show_status = !self.show_status,
            Command::FullScreen => {
                self.full_screen = !self.full_screen;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.full_screen));
            }
            Command::CommandPalette => {
                self.dialog = Some(Dialog::Palette {
                    query: String::new(),
                    focus: true,
                });
            }
            Command::About => show_about(),
            other => {
                let result = self.session.run(&mut self.tools, other).map(|_| ());
                self.report(result);
                if other == Command::PixelArt
                    && self.tools.settings.pixel_art
                    && self.view.zoom < 4.0
                {
                    let c = self.view.panel.center();
                    self.zoom_at(c, 8.0);
                }
            }
        }
    }

    fn report(&mut self, result: paintrust_core::Result<()>) {
        if let Err(e) = result {
            self.status = Some(capitalise(&e.to_string()));
        }
    }

    fn checked(&self, command: Command, dark: bool) -> Option<bool> {
        match command {
            Command::Gridlines => Some(self.show_grid),
            Command::HistoryList => Some(self.show_history),
            Command::StatusBar => Some(self.show_status),
            Command::DesktopTheme => Some(self.store.saved.dark.is_none()),
            Command::DarkTheme => Some(dark),
            Command::FullScreen => Some(self.full_screen),
            _ => self.tools.is_checked(command),
        }
    }

    // ---- Files ----------------------------------------------------------------------

    fn open_file(&mut self) {
        if !self.confirm_discard() {
            return;
        }
        let picked = ask::what_to_open(self.usual_folder().as_deref());
        if let Some(path) = picked {
            self.open_path(&path);
        }
    }

    fn open_path(&mut self, path: &Path) {
        // After a crash, the picture may be recovered from another folder.
        let path = &std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let on_disk = io::Stamp::of(path); // before reading, to notice changes meanwhile
        match io::open(path) {
            Ok(doc) => {
                self.show_picture(Session::new(doc, Some(path.to_path_buf())));
                self.session.on_disk = on_disk;
                self.store.add_recent(path);
                if io::is_animated(path) {
                    self.status =
                        Some("Animated picture: only the first frame was opened".to_owned());
                }
            }
            Err(e) => {
                if !path.exists() {
                    self.store.remove_recent(path);
                }
                ask::show_error(&format!("Could not open {}:\n{e}", path.display()));
            }
        }
    }

    /// Replaces the open picture; the caller has asked about unsaved changes.
    fn show_picture(&mut self, session: Session) {
        self.recovery.forget();
        self.schedule = Schedule::default();
        self.history_start = panels::history_start(session.path.as_deref());
        self.history_row = 0;
        self.session = session;
        self.view.fit = true;
        self.text_box = None;
        self.renaming = None;
        self.drawing = None;
        self.dialog.take_if(|d| matches!(d, Dialog::Jpeg(_))); // it was for the old picture
    }

    fn recover(&mut self, found: Leftover) {
        if !self.confirm_discard() {
            return;
        }
        match found.open() {
            Ok(doc) => {
                self.show_picture(Session::recovered(doc, found.path.clone()));
                self.session.on_disk = found.on_disk;
                self.recovery.adopt(found);
                self.status = Some("Recovered. Save the picture to keep it".to_owned());
            }
            Err(e) => ask::show_error(&format!("The picture could not be recovered:\n{e}")),
        }
    }

    /// Seconds of the window's clock, which also go on while the window is hidden.
    fn now(&mut self, ctx: &egui::Context) -> f64 {
        let time = ctx.input(|i| i.time);
        if time != self.clock.0 {
            self.clock = (time, Instant::now());
        }
        time + self.clock.1.elapsed().as_secs_f64()
    }

    /// Keeps a copy of unsaved work, during pauses and in the background.
    fn autosave(&mut self, ctx: &egui::Context) {
        if let Some(e) = self.recovery.take_error() {
            self.status = Some(format!("No safety copy could be written: {e}"));
        }
        if !self.recovery.is_on() || self.session.is_adjusting() {
            return;
        }
        if !self.session.is_modified() {
            self.recovery.forget_copy(); // undone back to what's in the file
            return;
        }
        let revision = self.session.revision();
        let now = self.now(ctx);
        let Some(wait) = self.schedule.wait(revision, now) else {
            return;
        };
        if wait > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(wait));
        } else if self.recovery.is_busy() {
            ctx.request_repaint_after(Duration::from_secs(1));
        } else if !ctx.input(|i| i.pointer.any_down()) {
            let doc = self.session.doc.clone();
            self.recovery
                .keep(doc, self.session.path.as_deref(), self.session.on_disk);
            self.schedule.done(revision, now);
            self.save_settings();
        }
    }

    fn save_settings(&mut self) {
        let saved = &mut self.store.saved;
        saved.tools = self.tools.settings.clone();
        saved.grid = self.show_grid;
        saved.hide_status = !self.show_status;
        saved.hide_history = !self.show_history;
        self.store.save();
    }

    fn remember_window(&mut self, ctx: &egui::Context) {
        let (rect, maximized, full) = ctx.input(|i| {
            let v = i.viewport();
            (v.inner_rect, v.maximized, v.fullscreen)
        });
        let (Some(rect), false) = (rect, full.unwrap_or(false)) else {
            return;
        };
        let maximized = maximized.unwrap_or(false);
        // While maximised, keep the size to go back to.
        let size = match &self.store.saved.window {
            Some(old) if maximized => old.size,
            _ => rect.size().into(),
        };
        self.store.saved.window = Some(Window { size, maximized });
    }

    /// Returns true if the picture was saved, false also if a window asks something first.
    fn save(&mut self) -> bool {
        self.session.settle();
        match self.session.path.clone() {
            Some(path) if FileKind::from_path(&path).is_some() => self.save_to(path),
            _ => self.save_as(),
        }
    }

    /// Where the open picture is, or the one opened before.
    fn usual_folder(&self) -> Option<PathBuf> {
        let recent = self.store.saved.recent.iter().map(PathBuf::as_path);
        let folders = self.session.path.as_deref().into_iter().chain(recent);
        folders
            .filter_map(|p| std::path::absolute(p).ok()?.parent().map(Path::to_path_buf))
            .find(|f| f.is_dir())
    }

    fn save_as(&mut self) -> bool {
        self.session.settle();
        let layered = self.session.doc.layers().len() > 1;
        let stem = self
            .session
            .path
            .as_deref()
            .and_then(Path::file_stem)
            .map_or_else(
                || "Untitled".to_owned(),
                |s| s.to_string_lossy().into_owned(),
            );
        // The type it already has, if that can hold everything.
        let known = self
            .session
            .path
            .as_deref()
            .filter(|p| FileKind::from_path(p).is_some_and(|k| k.keeps_layers() || !layered))
            .and_then(|p| Some(p.extension()?.to_string_lossy().into_owned()));
        let ext = known.unwrap_or_else(|| if layered { "paintrust" } else { "png" }.to_owned());
        let folder = self.usual_folder();
        let Some(mut path) = ask::where_to_save(folder.as_deref(), &format!("{stem}.{ext}")) else {
            return false;
        };
        if FileKind::from_path(&path).is_none() {
            // Added, not replaced: "cat v1.2" is a name, and ".2" no type.
            let mut name = path.into_os_string();
            name.push(format!(".{ext}"));
            path = name.into();
            // The file dialog only asked about the name as it was typed.
            if path.exists() {
                let question = format!(
                    "{} already exists.\n\nReplace it? Choose No to save under another name.",
                    file_name(Some(&path))
                );
                match ask::question(&question) {
                    MessageDialogResult::Yes => {}
                    MessageDialogResult::No => return self.save_as(),
                    _ => return false,
                }
            }
        }
        if FileKind::from_path(&path) == Some(FileKind::Jpeg) && !self.leaving {
            let chosen = self.session.jpeg_quality.or(self.store.saved.jpeg_quality);
            let quality = chosen.unwrap_or(io::JPEG_QUALITY);
            self.dialog = Some(Dialog::Jpeg(jpeg::Jpeg::new(path, quality)));
            return false;
        }
        self.save_to(path)
    }

    fn save_to(&mut self, path: PathBuf) -> bool {
        let name = file_name(Some(&path));
        let own = self.session.path.as_ref() == Some(&path);
        let warning = if own && self.session.changed_on_disk() {
            Some(format!(
                "{name} was changed by another program since you opened it. Saving here loses those changes."
            ))
        } else if io::is_animated(&path) {
            Some(format!(
                "{name} is animated. Saving here replaces the whole animation with this one still picture."
            ))
        } else {
            None
        };
        if let Some(warning) = warning {
            let question =
                format!("{warning}\n\nReplace it? Choose No to save under another name.");
            match ask::question(&question) {
                MessageDialogResult::Yes => {}
                MessageDialogResult::No => return self.save_as(),
                _ => return false,
            }
        }
        // Never silently the quality chosen for some other picture.
        let quality = self.session.jpeg_quality.unwrap_or(io::JPEG_QUALITY);
        match io::save_with(&self.session.doc, &path, quality) {
            Ok(()) => {
                let flattened = self.session.doc.layers().len() > 1
                    && !FileKind::from_path(&path).is_some_and(FileKind::keeps_layers);
                self.store.add_recent(&path);
                let status = if flattened {
                    self.session.mark_exported(path);
                    "Saved with merged layers. To keep the layers, also save as .paintrust"
                } else {
                    self.session.mark_saved(path);
                    self.recovery.forget();
                    "Saved"
                };
                self.status = Some(status.to_owned());
                true
            }
            Err(e) => {
                ask::show_error(&format!("Could not save {}:\n{e}", path.display()));
                false
            }
        }
    }

    /// Asks to save unsaved changes. Returns false if the user cancelled.
    fn confirm_discard(&mut self) -> bool {
        self.leaving = true;
        let go_on = self.offer_to_save();
        self.leaving = false;
        go_on
    }

    fn offer_to_save(&mut self) -> bool {
        self.session.settle();
        while self.session.is_modified() {
            let name = self.display_name();
            let only_layers = self.session.only_layers_unsaved();
            let question = if only_layers {
                format!(
                    "{name} is saved, but with its layers merged. Do you also want to save a Paintrust project that keeps the layers?"
                )
            } else {
                format!("Do you want to save changes to {name}?")
            };
            let saved = match ask::question(&question) {
                MessageDialogResult::Yes if only_layers => self.save_as(),
                MessageDialogResult::Yes => self.save(),
                MessageDialogResult::No => return true,
                _ => false,
            };
            if !saved {
                return false;
            }
        }
        true
    }

    fn display_name(&self) -> String {
        file_name(self.session.path.as_deref())
    }

    // ---- Clipboard --------------------------------------------------------------------

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if cfg!(test) {
            return None; // what the user copied stays theirs
        }
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    fn copy(&mut self) -> bool {
        let piece = match self.session.copy_selection() {
            Ok(p) => p,
            Err(e) => {
                self.status = Some(capitalise(&e.to_string()));
                return false;
            }
        };
        let image = arboard::ImageData {
            width: piece.width() as usize,
            height: piece.height() as usize,
            bytes: Cow::Owned(piece.to_rgba8()),
        };
        let ok = self.clipboard().is_some_and(|c| c.set_image(image).is_ok());
        if !ok {
            self.status = Some("Couldn't reach the clipboard".to_owned());
        }
        ok
    }

    fn paste(&mut self) {
        let image = self.clipboard().and_then(|c| c.get_image().ok());
        let piece = if let Some(i) = image {
            Raster::from_rgba8(i.width as u32, i.height as u32, &i.bytes)
        } else {
            // Copying a file in the file manager gives its name, not its picture.
            let files = self.clipboard().and_then(|c| c.get().file_list().ok());
            let Some(file) = files.and_then(|f| f.into_iter().next()) else {
                self.status = Some("There's no picture on the clipboard".to_owned());
                return;
            };
            picture_in(&file)
        };
        self.paste_piece(piece);
    }

    fn paste_piece(&mut self, piece: paintrust_core::Result<Raster>) {
        match piece {
            Ok(piece) => {
                let v = &self.view;
                let (from, to) = (-v.offset / v.zoom, (v.panel.size() - v.offset) / v.zoom);
                self.session
                    .paste(&mut self.tools, piece, [from.x, from.y, to.x, to.y]);
            }
            Err(e) => self.status = Some(capitalise(&e.to_string())),
        }
    }

    // ---- View -------------------------------------------------------------------------

    fn zoom_at(&mut self, anchor: Pos2, zoom: f32) {
        let zoom = zoom.clamp(0.05, 64.0);
        let rel = anchor - self.view.panel.min;
        let k = zoom / self.view.zoom;
        self.view.offset = rel - (rel - self.view.offset) * k;
        self.view.fit = false;
        self.view.zoom = zoom;
    }

    fn step_zoom(&mut self, up: bool) {
        let z = self.view.zoom;
        let next = if up {
            ZOOMS.iter().copied().find(|&s| s > z * 1.01).unwrap_or(z)
        } else {
            ZOOMS
                .iter()
                .rev()
                .copied()
                .find(|&s| s < z * 0.99)
                .unwrap_or(z)
        };
        let c = self.view.panel.center();
        self.zoom_at(c, next);
    }

    fn fit(&mut self, panel: ERect) {
        let (w, h) = (
            self.session.doc.width() as f32,
            self.session.doc.height() as f32,
        );
        let zoom = ((panel.width() - 48.0) / w)
            .min((panel.height() - 48.0) / h)
            .clamp(0.05, 8.0);
        let zoom = if zoom > 1.0 { zoom.floor() } else { zoom };
        self.view.zoom = zoom;
        self.view.offset = (panel.size() - vec2(w * zoom, h * zoom)) / 2.0;
    }

    fn sync_texture(&mut self, ctx: &egui::Context) {
        let (w, h) = (self.session.doc.width(), self.session.doc.height());
        let nearest = self.view.zoom >= 2.0 || self.tools.settings.pixel_art;
        let options = if nearest {
            TextureOptions::NEAREST
        } else {
            TextureOptions::LINEAR
        };
        if self.tiles.is_empty() || self.texture_key != (w, h, nearest) {
            let side = ctx.input(|i| i.max_texture_side).clamp(256, 1 << 16) as u32;
            self.tiles.clear(); // first, so both never take up memory together
            for y in (0..h).step_by(side as usize) {
                for x in (0..w).step_by(side as usize) {
                    let rect = Rect::new(x, y, side.min(w - x), side.min(h - y));
                    let pixels = self.session.doc.composite_rect(rect);
                    let image = color_image(rect.w, rect.h, &pixels);
                    let texture = ctx.load_texture("canvas", image, options);
                    self.tiles.push(Tile { rect, texture });
                }
            }
            self.texture_key = (w, h, nearest);
            self.session.take_dirty();
            self.thumbs_stale = true;
        } else {
            // Upload each changed area on its own: undo and moved pieces can touch
            // places far apart, not one big rectangle.
            for dirty in self.session.take_dirty() {
                self.thumbs_stale = true;
                for tile in &mut self.tiles {
                    let r = dirty.clip(w, h).intersect(tile.rect);
                    if !r.is_empty() {
                        let pixels = self.session.doc.composite_rect(r);
                        tile.texture.set_partial(
                            [(r.x - tile.rect.x) as usize, (r.y - tile.rect.y) as usize],
                            color_image(r.w, r.h, &pixels),
                            options,
                        );
                    }
                }
            }
        }
        if self.checker.is_none() {
            let light = Color32::from_gray(238);
            let dark = Color32::from_gray(204);
            let image = ColorImage::new([2, 2], vec![light, dark, dark, light]);
            self.checker = Some(ctx.load_texture("checker", image, TextureOptions::NEAREST_REPEAT));
        }
    }

    /// Redraws the text being typed if anything about it changed.
    fn update_text(&mut self) {
        let Some(tb) = self.text_box.as_mut() else {
            return;
        };
        if !self.session.is_editing_text() {
            self.text_box = None; // another action has put it down
            return;
        }
        let s = &self.tools.settings;
        let look = TextLook {
            at: tb.at,
            content: tb.content.clone(),
            font: self.font_hover.as_ref().unwrap_or(&s.font).clone(),
            size: s.text_size,
            style: (s.bold, s.italic, s.pixel_art),
            color: s.color1,
            opacity: s.opacity,
        };
        if tb.drawn.as_ref() == Some(&look) {
            return;
        }
        let library = self.fonts.get_or_insert_with(fonts::Library::scan);
        let files = library.load(&look.font, s.bold, s.italic);
        let faces: Vec<_> = files.iter().map(fonts::FontFile::face).collect();
        match self
            .session
            .edit_text(&self.tools, &tb.content, &faces, tb.at)
        {
            Ok(size) => tb.size = size,
            Err(e) => self.status = Some(capitalise(&e.to_string())),
        }
        tb.drawn = Some(look);
    }

    // ---- Canvas ---------------------------------------------------------------------------

    fn canvas(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (panel, response) =
            ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        self.view.panel = panel;
        if self.view.fit && panel.width() > 64.0 {
            self.fit(panel);
        }
        self.update_text();
        self.sync_texture(ctx);

        let zoom = self.view.zoom;
        let (w, h) = (
            self.session.doc.width() as f32,
            self.session.doc.height() as f32,
        );
        let origin = panel.min + self.view.offset;
        let canvas = ERect::from_min_size(origin, vec2(w * zoom, h * zoom));
        let to_image = |p: Pos2| ((p.x - origin.x) / zoom, (p.y - origin.y) / zoom);
        let to_screen = |x: f32, y: f32| pos2(origin.x + x * zoom, origin.y + y * zoom);
        let painter = ui.painter_at(panel);

        painter.rect_filled(
            canvas.translate(vec2(4.0, 5.0)),
            2.0,
            Color32::from_black_alpha(70),
        );
        if let Some(ch) = &self.checker {
            let uv = ERect::from_min_max(
                Pos2::ZERO,
                pos2(canvas.width() / 16.0, canvas.height() / 16.0),
            );
            painter.image(ch.id(), canvas, uv, Color32::WHITE);
        }
        for tile in &self.tiles {
            let r = tile.rect;
            let place = ERect::from_min_max(
                to_screen(r.x as f32, r.y as f32),
                to_screen(r.right() as f32, r.bottom() as f32),
            );
            let all = ERect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
            painter.image(tile.texture.id(), place, all, Color32::WHITE);
        }

        // Pixel grid
        if (self.show_grid || self.tools.settings.pixel_art) && zoom >= 4.0 {
            let vis = canvas.intersect(panel);
            let grid = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(120, 120, 120, 70));
            let x0 = ((vis.min.x - origin.x) / zoom).floor().max(0.0) as u32;
            let x1 = ((vis.max.x - origin.x) / zoom).ceil().min(w) as u32;
            let y0 = ((vis.min.y - origin.y) / zoom).floor().max(0.0) as u32;
            let y1 = ((vis.max.y - origin.y) / zoom).ceil().min(h) as u32;
            for x in x0..=x1 {
                let sx = origin.x + x as f32 * zoom;
                painter.line_segment([pos2(sx, vis.min.y), pos2(sx, vis.max.y)], grid);
            }
            for y in y0..=y1 {
                let sy = origin.y + y as f32 * zoom;
                painter.line_segment([pos2(vis.min.x, sy), pos2(vis.max.x, sy)], grid);
            }
        }

        if let Some(outline) = self.session.selection_outline() {
            draw_selection(&painter, panel, &outline, origin, zoom);
        }
        if let Some(points) = self.session.drag_outline() {
            let pts: Vec<Pos2> = points.iter().map(|p| to_screen(p.0, p.1)).collect();
            painter.add(egui::Shape::closed_line(
                pts.clone(),
                Stroke::new(1.0_f32, Color32::WHITE),
            ));
            let closed: Vec<Pos2> = pts.iter().chain(pts.first()).copied().collect();
            painter.extend(egui::Shape::dashed_line(
                &closed,
                Stroke::new(1.0_f32, Color32::BLACK),
                4.0,
                4.0,
            ));
        }

        // Shows where the click-to-click lasso can be closed.
        if let Some(first) = self.session.corners().and_then(<[_]>::first) {
            let square = ERect::from_center_size(to_screen(first.0, first.1), Vec2::splat(8.0));
            let line = Stroke::new(1.0_f32, ACCENT);
            painter.rect(square, 1.0, Color32::WHITE, line, egui::StrokeKind::Middle);
        }

        let frame = self.session.crop_box();
        if let Some(b) = &frame {
            let (from, to) = (b.point(-1.0, -1.0), b.point(1.0, 1.0));
            let keep = ERect::from_min_max(
                to_screen(from.0 as f32, from.1 as f32),
                to_screen(to.0 as f32, to.1 as f32),
            );
            shade_around(&painter, canvas, keep);
        }
        let transform = frame.or_else(|| self.session.transform_box(&self.tools));
        let mut handles = transform
            .map(|b| handle_positions(&b, panel, &to_screen))
            .unwrap_or_default();
        if frame.is_some() {
            handles.retain(|(h, _)| *h != Handle::Rotate);
        }
        if let Some(b) = &transform {
            draw_handles(&painter, b, &handles, &to_screen);
        }

        self.handle_canvas_input(ctx, &response, panel, &to_image, &handles);
        self.keep_in_view();
        match self.panning {
            Panning::Pulling => ctx.set_cursor_icon(CursorIcon::Grabbing),
            Panning::Ready if response.hovered() => ctx.set_cursor_icon(CursorIcon::Grab),
            _ => {}
        }

        // Brush outline
        let over = response.hovered() || self.drawing.is_some();
        if let (Some((ix, iy)), true, Panning::No) = (self.hover, over, self.panning) {
            let tool = self.tools.tool();
            let ring = |c: Color32| Stroke::new(1.0_f32, c);
            let radius = (self.tools.settings.size as f32 / 2.0 * zoom).max(2.0);
            let p = to_screen(ix, iy);
            match tool {
                Tool::Eraser => {
                    let square = ERect::from_center_size(p, Vec2::splat(radius * 2.0));
                    let middle = egui::StrokeKind::Middle;
                    painter.rect_stroke(square, 0.0, ring(Color32::BLACK), middle);
                    painter.rect_stroke(square.expand(1.0), 0.0, ring(Color32::WHITE), middle);
                }
                Tool::Brush | Tool::Pencil | Tool::Spray => {
                    painter.circle_stroke(p, radius, ring(Color32::BLACK));
                    painter.circle_stroke(p, radius + 1.0, ring(Color32::WHITE));
                }
                _ => {}
            }
            ctx.set_cursor_icon(match tool {
                Tool::Text => {
                    let on_text = self
                        .text_box
                        .as_ref()
                        .is_some_and(|t| t.holds((ix, iy), zoom));
                    if on_text {
                        CursorIcon::Move
                    } else {
                        CursorIcon::Text
                    }
                }
                Tool::Move | Tool::Crop => match (self.handle_in_use(&handles, p), frame) {
                    (Some(Handle::Rotate), _) => CursorIcon::Alias,
                    (Some(Handle::Scale(x, y)), _) => {
                        resize_cursor(x, y, transform.map_or(0.0, |b| b.angle))
                    }
                    (None, Some(f)) if !f.holds((ix, iy)) => CursorIcon::Crosshair,
                    (None, None) if tool == Tool::Crop => CursorIcon::Crosshair,
                    (None, _) => CursorIcon::Move,
                },
                _ if self.session.is_moving_outline()
                    || self
                        .session
                        .can_move_outline(&self.tools, (ix, iy), mods_of(ctx)) =>
                {
                    CursorIcon::Move
                }
                _ => CursorIcon::Crosshair,
            });
        }

        if let Some(tb) = &self.text_box {
            let corner = to_screen(tb.at.0, tb.at.1);
            let size = vec2(tb.size.0.max(8.0), tb.size.1) * zoom;
            painter.rect_stroke(
                ERect::from_min_size(corner, size).expand(4.0),
                0.0,
                Stroke::new(1.0_f32, ACCENT),
                egui::StrokeKind::Middle,
            );
        }
        self.text_box_ui(ctx, panel, &to_screen);
    }

    /// The handle being dragged, wherever the mouse is by now, or else the one below it.
    fn handle_in_use(&self, handles: &[(Handle, Pos2)], p: Pos2) -> Option<Handle> {
        match self.drawing {
            Some(_) => self.grabbed,
            None => handle_at(handles, p),
        }
    }

    fn handle_canvas_input(
        &mut self,
        ctx: &egui::Context,
        response: &egui::Response,
        panel: ERect,
        to_image: &dyn Fn(Pos2) -> (f32, f32),
        handles: &[(Handle, Pos2)],
    ) {
        let (pos, primary_down, secondary_down, middle_down, delta, scroll, zoom_delta, space_down) =
            ctx.input(|i| {
                (
                    i.pointer.latest_pos(),
                    i.pointer.primary_down(),
                    i.pointer.secondary_down(),
                    i.pointer.middle_down(),
                    i.pointer.delta(),
                    i.smooth_scroll_delta,
                    i.zoom_delta(),
                    i.key_down(egui::Key::Space),
                )
            });
        let mods = mods_of(ctx);
        self.hover = pos.filter(|p| panel.contains(*p)).map(to_image);

        if response.hovered() {
            if (zoom_delta - 1.0).abs() > f32::EPSILON {
                if let Some(p) = pos {
                    let z = self.view.zoom * zoom_delta;
                    self.zoom_at(p, z);
                }
            } else if scroll != Vec2::ZERO {
                self.view.offset += scroll;
                self.view.fit = false;
            }
        }
        // Pan with the middle button, the Hand tool, or Space + drag.
        let space = space_down && !ctx.egui_wants_keyboard_input();
        let view_drag = space || self.tools.tool() == Tool::Hand;
        let pulling = middle_down || (view_drag && primary_down);
        self.panning = if !pulling || self.drawing.is_some() {
            Panning::No
        } else if response.hovered() || self.panning == Panning::Pulling {
            Panning::Pulling
        } else {
            Panning::No
        };
        if self.panning == Panning::No && view_drag {
            self.panning = Panning::Ready;
        }
        if self.panning == Panning::Pulling {
            self.view.offset += delta;
            self.view.fit = false;
            return;
        }

        if let (Some(tb), Some(p)) = (self.text_box.as_mut(), pos)
            && let Some(grab) = tb.grab
        {
            let at = to_image(p);
            // Whole pixels keep letters equally sharp wherever they are.
            tb.at = ((at.0 + grab.0).round(), (at.1 + grab.1).round());
            if !primary_down {
                tb.grab = None;
                tb.focus = true;
            }
            ctx.request_repaint();
            return;
        }

        let may_start = response.hovered() && self.dialog.is_none() && !self.popup_open;
        for event in self.mouse_events(ctx) {
            match event {
                Mouse::Press(button, p) => {
                    if self.drawing.is_none() && may_start && panel.contains(p) {
                        self.press(ctx, button, p, to_image(p), mods, handles);
                    }
                }
                Mouse::Move(p) => self.continue_drawing(to_image(p), mods),
                Mouse::Release(button, p) => {
                    if self.drawing == Some(button) {
                        self.continue_drawing(to_image(p), mods);
                        self.finish_drawing(mods);
                    }
                }
            }
        }
        // The release can get lost, for example when another window takes over.
        let held = match self.drawing {
            Some(Button::Primary) => primary_down,
            Some(Button::Secondary) => secondary_down,
            None => true,
        };
        if !held {
            self.finish_drawing(mods);
        }
        if self.drawing.is_some() && self.tools.tool() == Tool::Spray {
            self.keep_spraying(ctx, mods);
        }
        if self.drawing.is_none()
            && self.session.corners().is_some()
            && let Some(at) = self.hover
            && self.last_pointer != Some(at)
        {
            self.session.pointer_move(&self.tools, at, mods);
            self.last_pointer = Some(at);
            ctx.request_repaint();
        }
    }

    /// What the mouse did since the last frame, in order. Tools that draw along the way
    /// get every single movement, so that quick curves stay round.
    fn mouse_events(&self, ctx: &egui::Context) -> Vec<Mouse> {
        let along = match self.tools.tool() {
            Tool::Brush | Tool::Pencil | Tool::Eraser | Tool::Spray => true,
            Tool::Lasso => !self.tools.settings.lasso_corners,
            _ => false,
        };
        let which = |b| match b {
            egui::PointerButton::Primary => Some(Button::Primary),
            egui::PointerButton::Secondary => Some(Button::Secondary),
            _ => None,
        };
        let mut list = Vec::new();
        ctx.input(|i| {
            for event in &i.events {
                match *event {
                    egui::Event::PointerMoved(p) => {
                        if !along && matches!(list.last(), Some(Mouse::Move(_))) {
                            list.pop();
                        }
                        list.push(Mouse::Move(p));
                    }
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        ..
                    } => {
                        let new = if pressed {
                            Mouse::Press
                        } else {
                            Mouse::Release
                        };
                        list.extend(which(button).map(|b| new(b, pos)));
                    }
                    _ => {}
                }
            }
        });
        list
    }

    fn press(
        &mut self,
        ctx: &egui::Context,
        button: Button,
        p: Pos2,
        at: (f32, f32),
        mods: Mods,
        handles: &[(Handle, Pos2)],
    ) {
        self.status = None;
        if let Some(tb) = self.text_box.as_mut() {
            if tb.holds(at, self.view.zoom) {
                tb.grab = Some((tb.at.0 - at.0, tb.at.1 - at.1));
            } else if tb.content.trim().is_empty() {
                (tb.at, tb.focus) = ((at.0.round(), at.1.round()), true);
            } else {
                self.finish_text();
            }
            ctx.request_repaint();
            return;
        }
        // From now on the arrow keys belong to the picture, not to the last used field.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        let tool = self.tools.tool();
        let paints = matches!(
            tool,
            Tool::Brush
                | Tool::Pencil
                | Tool::Eraser
                | Tool::Spray
                | Tool::Shape
                | Tool::Fill
                | Tool::Text
        );
        if (paints || tool == Tool::Move) && self.session.doc.active().is_some_and(|l| !l.visible) {
            self.status = Some("This layer is hidden. Show it to change it".to_owned());
            return;
        }
        if paints && tool != Tool::Shape && !self.session.can_paint(at) {
            self.status = Some("Only the selected part can be painted. Esc deselects".to_owned());
        }
        if let Some([first, .., last]) = self.session.corners() {
            // Clicking the first corner, or the last one again, closes the lasso.
            let near =
                |c: &(f32, f32)| vec2(c.0 - at.0, c.1 - at.1).length() * self.view.zoom <= 8.0;
            if near(first) || near(last) {
                self.session.finish_corners(&self.tools);
                ctx.request_repaint();
                return;
            }
        }
        if let (Some(handle), Button::Primary) = (handle_at(handles, p), button) {
            self.session.grab_handle(&self.tools, handle, at);
            self.grabbed = Some(handle);
            self.drawing = Some(button);
            self.last_pointer = Some(at);
            return;
        }
        match self.session.pointer_down(&mut self.tools, at, button, mods) {
            Feedback::PlaceText(at) => {
                self.text_box = Some(TextBox {
                    at: (at.0.round(), at.1.round()),
                    content: String::new(),
                    focus: true,
                    size: (0.0, 0.0),
                    drawn: None,
                    grab: None,
                });
                ctx.request_repaint();
            }
            Feedback::Picked(_) => {}
            Feedback::None => {
                self.drawing = Some(button);
                self.last_pointer = Some(at);
                self.sprayed_at = ctx.input(|i| i.time);
            }
        }
    }

    fn continue_drawing(&mut self, at: (f32, f32), mods: Mods) {
        if self.drawing.is_some() && self.last_pointer != Some(at) {
            self.session.pointer_move(&self.tools, at, mods);
            self.last_pointer = Some(at);
        }
    }

    fn finish_drawing(&mut self, mods: Mods) {
        let at = self.last_pointer.unwrap_or((0.0, 0.0));
        self.session.pointer_up(&self.tools, at, mods);
        self.drawing = None;
        self.grabbed = None;
        self.last_pointer = None;
    }

    /// A spray can also sprays while it's held still.
    fn keep_spraying(&mut self, ctx: &egui::Context, mods: Mods) {
        const PAUSE: f64 = 0.03;
        let now = ctx.input(|i| i.time);
        if now - self.sprayed_at >= PAUSE
            && let Some(at) = self.last_pointer
        {
            self.session.pointer_move(&self.tools, at, mods);
            self.sprayed_at = now;
        }
        ctx.request_repaint_after(Duration::from_secs_f64(PAUSE));
    }

    /// Keeps a part of the picture in sight, however far it's dragged.
    fn keep_in_view(&mut self) {
        const LEAST: f32 = 48.0;
        let v = &mut self.view;
        let size = vec2(
            self.session.doc.width() as f32,
            self.session.doc.height() as f32,
        ) * v.zoom;
        let keep = |offset: f32, size: f32, panel: f32| {
            let least = LEAST.min(size).min(panel / 2.0);
            offset.clamp(least - size, (panel - least).max(least - size))
        };
        v.offset = vec2(
            keep(v.offset.x, size.x, v.panel.width()),
            keep(v.offset.y, size.y, v.panel.height()),
        );
    }

    /// The small box to type in, just below the text it makes on the picture.
    fn text_box_ui(
        &mut self,
        ctx: &egui::Context,
        panel: ERect,
        to_screen: &dyn Fn(f32, f32) -> Pos2,
    ) {
        let Some(tb) = self.text_box.as_mut() else {
            return;
        };
        let (mut apply, mut cancel) = (false, false);
        egui::Area::new(egui::Id::unique("text-box"))
            .fixed_pos(to_screen(tb.at.0, tb.at.1 + tb.size.1) + vec2(-4.0, 10.0))
            .constrain_to(panel)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    let edit = ui.add(
                        egui::TextEdit::multiline(&mut tb.content)
                            .desired_rows(1)
                            .desired_width(260.0)
                            .hint_text("Type here"),
                    );
                    if edit.changed() {
                        ctx.request_repaint(); // the picture follows in the next frame
                    }
                    // Letting go of the mouse elsewhere takes the focus away, so wait for it.
                    if tb.focus && !ctx.input(|i| i.pointer.any_down()) {
                        tb.focus = false;
                        edit.request_focus();
                    }
                    ui.horizontal(|ui| {
                        apply |= ui
                            .button("Apply")
                            .on_hover_text("Ctrl+Enter, or click elsewhere on the picture")
                            .clicked();
                        cancel |= ui.button("Cancel").on_hover_text("Esc").clicked();
                        ui.weak("Drag the text to move it");
                    });
                    ui.input(|i| {
                        apply |= i.modifiers.command && i.key_pressed(egui::Key::Enter);
                        cancel |= i.key_pressed(egui::Key::Escape) && !self.font_list_open;
                    });
                });
            });
        if apply {
            self.finish_text();
            ctx.request_repaint();
        } else if cancel {
            self.session.cancel_text();
            self.text_box = None;
            ctx.request_repaint();
        }
    }

    /// Puts the text down as it is now.
    fn finish_text(&mut self) {
        self.font_hover = None;
        self.update_text();
        self.session.settle();
        self.text_box = None;
    }

    // ---- Dialogs --------------------------------------------------------------------------

    fn dialogs(&mut self, ctx: &egui::Context) -> Option<Command> {
        if self.dialog.is_none() {
            panels::release_keyboard(ctx);
            return None;
        }
        panels::hand_over_keyboard(ctx);
        if matches!(self.dialog, Some(Dialog::Adjust(_))) {
            self.adjust_window(ctx);
            return None;
        }
        if matches!(self.dialog, Some(Dialog::Jpeg(_))) {
            self.jpeg_window(ctx);
            return None;
        }
        let mut run = None;
        let mut close = false;
        let mut apply: Option<SessionEdit> = None;
        let mut new_size = None;
        let mut recover = None;
        match self.dialog.as_mut() {
            None | Some(Dialog::Adjust(_) | Dialog::Jpeg(_)) => return None,
            Some(Dialog::Palette { query, focus }) => {
                egui::Window::new("Command palette")
                    .anchor(Align2::CENTER_TOP, vec2(0.0, 80.0))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(query)
                                .hint_text("Type a command…")
                                .desired_width(360.0),
                        );
                        if std::mem::take(focus) {
                            edit.request_focus();
                        }
                        let found = commands::search(query);
                        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if enter && let Some(first) = found.first() {
                            run = Some(first.command);
                        }
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .show(ui, |ui| {
                                for spec in found.iter().take(30) {
                                    let key =
                                        spec.shortcut.map(Shortcut::label).unwrap_or_default();
                                    if ui
                                        .add(
                                            egui::Button::new(spec.label)
                                                .shortcut_text(key)
                                                .min_size(vec2(360.0, 0.0)),
                                        )
                                        .clicked()
                                    {
                                        run = Some(spec.command);
                                    }
                                }
                            });
                        close |= ui.input(|i| i.key_pressed(egui::Key::Escape));
                        panels::keep_keyboard(ui, 0);
                    });
                close |= run.is_some();
            }
            Some(Dialog::Recover(found)) => {
                egui::Window::new("Unsaved pictures")
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label("Paintrust stopped unexpectedly, but kept these pictures:");
                        ui.add_space(6.0);
                        // Enter opens the newest one, which comes first.
                        if panels::enter_pressed(ui) && !found.is_empty() {
                            recover = Some((0, true));
                        }
                        for (i, one) in found.iter().enumerate() {
                            ui.horizontal(|ui| {
                                let open = match i {
                                    0 => panels::default_button(ui, "Open"),
                                    _ => ui.button("Open"),
                                };
                                if open.clicked() {
                                    recover = Some((i, true));
                                }
                                if ui.button("Delete").clicked() {
                                    recover = Some((i, false));
                                }
                                ui.label(file_name(one.path.as_deref()));
                                ui.weak(age_text(one.age));
                            });
                        }
                        ui.add_space(6.0);
                        close |= ui
                            .button("Later")
                            .on_hover_text("They will be offered again next time")
                            .clicked();
                        close |= ui.input(|i| i.key_pressed(egui::Key::Escape));
                        panels::keep_keyboard(ui, 0);
                    });
            }
            Some(Dialog::Grow { by, shrink }) => {
                let mut ok = false;
                egui::Window::new("Grow or shrink selection")
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            let choices = [(false, "Grow"), (true, "Shrink")];
                            panels::segmented(ui, "grow", shrink, &choices);
                            let amount = egui::DragValue::new(by);
                            ui.add(amount.range(1..=MAX_GROWTH).suffix(" px"));
                        });
                        ui.add_space(6.0);
                        ok = ok_or_cancel(ui, &mut close);
                        panels::keep_keyboard(ui, 2); // the amount, after Grow and Shrink
                    });
                if ok {
                    let by = if *shrink { -(*by as i32) } else { *by as i32 };
                    let result = self.session.grow_selection(by);
                    self.report(result);
                    close = true;
                }
            }
            Some(Dialog::New { w, h, see_through }) => {
                let clear = Some(&mut *see_through);
                if size_window(ctx, "New picture", (w, h), None, clear, &mut close) {
                    let background = if *see_through {
                        Rgba::TRANSPARENT
                    } else {
                        Rgba::WHITE
                    };
                    new_size = Some((*w, *h, background));
                }
            }
            Some(Dialog::Resize { w, h, keep }) => {
                let (ow, oh) = (self.session.doc.width(), self.session.doc.height());
                if size_window(
                    ctx,
                    "Resize",
                    (w, h),
                    Some((keep, ow, oh)),
                    None,
                    &mut close,
                ) {
                    let (nw, nh) = (*w, *h);
                    apply = Some(Box::new(move |s: &mut Session, t: &Toolbox| {
                        s.resize(t, nw, nh)
                    }));
                }
            }
            Some(Dialog::CanvasSize { w, h }) => {
                if size_window(ctx, "Canvas size", (w, h), None, None, &mut close) {
                    let (nw, nh) = (*w, *h);
                    apply = Some(Box::new(move |s: &mut Session, t: &Toolbox| {
                        s.canvas_size(t, nw, nh)
                    }));
                }
            }
        }
        if let (Some((i, open)), Some(Dialog::Recover(found))) = (recover, self.dialog.as_mut()) {
            let one = found.remove(i);
            close = open || found.is_empty();
            if open {
                self.recover(one);
            } else {
                one.delete();
            }
        }
        if let Some((w, h, background)) = new_size {
            match Document::new(w, h, background) {
                Ok(doc) => {
                    self.show_picture(Session::new(doc, None));
                }
                Err(e) => ask::show_error(&capitalise(&e.to_string())),
            }
            close = true;
        }
        if let Some(f) = apply {
            let result = f(&mut self.session, &self.tools);
            self.report(result);
            self.view.fit = true;
            close = true;
        }
        if close {
            self.dialog = None;
        }
        run
    }

    // ---- Per-frame input --------------------------------------------------------------------

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let typing =
            ctx.egui_wants_keyboard_input() || self.text_box.is_some() || self.dialog.is_some();
        let typing = typing || self.popup_open; // Esc closes the menu
        let mut bound: Vec<_> = CATALOG
            .iter()
            .filter_map(|s| s.shortcut.map(|k| (s.command, k)))
            .collect();
        bound.sort_by_key(|(_, k)| Reverse(k.modifier_count()));
        for (command, shortcut) in bound {
            // While typing, leave letters, Delete, Esc and text-editing keys to the text box.
            let text_key = !shortcut.ctrl
                || matches!(
                    command,
                    Command::Cut
                        | Command::Copy
                        | Command::Paste
                        | Command::SelectAll
                        | Command::Undo
                        | Command::Redo
                );
            if typing && text_key {
                continue;
            }
            if consume(ctx, shortcut) {
                // Esc first takes back whatever isn't finished yet.
                let unfinished = self.session.is_unfinished(&self.tools);
                let command = if command == Command::Deselect && unfinished {
                    Command::CancelMove
                } else {
                    command
                };
                self.dispatch(command, ctx);
            }
        }
        if !typing && self.drawing.is_none() && ctx.memory(|m| m.focused().is_none()) {
            self.nudge(ctx);
        }
    }

    /// Arrow keys move what's selected by one pixel, or ten with Shift.
    fn nudge(&mut self, ctx: &egui::Context) {
        use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp};
        let (dx, dy) = ctx.input(|i| {
            if i.modifiers.command || i.modifiers.alt {
                return (0, 0);
            }
            let presses = |key| i.num_presses(key) as i32;
            let step = if i.modifiers.shift { 10 } else { 1 };
            (
                (presses(ArrowRight) - presses(ArrowLeft)) * step,
                (presses(ArrowDown) - presses(ArrowUp)) * step,
            )
        });
        if (dx, dy) == (0, 0) {
            return;
        }
        let hidden = self.session.doc.active().is_some_and(|l| !l.visible);
        if hidden && self.tools.tool() == Tool::Move {
            self.status = Some("This layer is hidden. Show it to change it".to_owned());
            return;
        }
        self.session.nudge(&self.tools, dx, dy);
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if self.confirm_discard() {
                self.allow_close = true;
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| {
            let file = i.raw.dropped_files.first()?;
            Some(file.path().to_path_buf())
        });
        let Some(path) = dropped else { return };
        if self.dialog.is_some() {
            self.status = Some("Close the open window first, then drop the file again".to_owned());
        } else if self.confirm_discard() {
            self.open_path(&path);
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let dirty = if self.session.is_modified() { "*" } else { "" };
        let title = format!("{dirty}{} - {NAME_AND_VERSION}", self.display_name());
        if title != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }
}

impl eframe::App for PaintApp {
    /// Runs before every `ui`, and alone while the window is minimised or covered. Unsaved
    /// work must be safe then too.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_close_request(ctx);
        self.apply_theme(ctx);
        self.autosave(ctx);
        if let Some(problem) = self.store.take_problem() {
            self.status = Some(problem);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        self.popup_open = egui::Popup::is_any_open(ctx);
        self.handle_dropped_files(ctx);
        self.handle_shortcuts(ctx);
        self.update_title(ctx);

        let mut clicked = self.panels(ui);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::of(ui).desk))
            .show(ui, |ui| self.canvas(ui, ctx));
        if self.thumbs_stale && !ctx.input(|i| i.pointer.any_down()) {
            ctx.request_repaint(); // the layer list was drawn before the change
        }
        if let Some(c) = self.dialogs(ctx) {
            clicked = clicked.or(Some(c));
        }

        // Run after drawing so dialogs never open from inside a menu.
        if let Some(command) = clicked {
            self.dispatch(command, ctx);
        }
        if let Some(path) = self.open_next.take()
            && self.confirm_discard()
        {
            self.open_path(&path);
        }
        self.remember_window(ctx);
        self.autosave(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_settings();
        self.recovery.close();
    }
}

/// A width × height dialog (New, Resize, Canvas size). Returns true when OK is pressed.
fn size_window(
    ctx: &egui::Context,
    title: &str,
    (w, h): (&mut u32, &mut u32),
    keep_ratio: Option<(&mut bool, u32, u32)>,
    see_through: Option<&mut bool>,
    close: &mut bool,
) -> bool {
    let mut ok = false;
    egui::Window::new(title)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            let max = paintrust_core::canvas::MAX_SIDE;
            let (old_w, old_h) = (*w, *h);
            egui::Grid::new(title).num_columns(2).show(ui, |ui| {
                ui.label("Width");
                ui.add(egui::DragValue::new(w).range(1..=max).suffix(" px"));
                ui.end_row();
                ui.label("Height");
                ui.add(egui::DragValue::new(h).range(1..=max).suffix(" px"));
                ui.end_row();
            });
            if let Some((keep, ow, oh)) = keep_ratio {
                ui.checkbox(keep, "Keep aspect ratio");
                if *keep && ow > 0 && oh > 0 {
                    if *w != old_w {
                        *h = ((*w as f32 * oh as f32 / ow as f32).round() as u32).clamp(1, max);
                    } else if *h != old_h {
                        *w = ((*h as f32 * ow as f32 / oh as f32).round() as u32).clamp(1, max);
                    }
                }
            }
            if let Some(see_through) = see_through {
                ui.checkbox(see_through, "Transparent background");
            }
            ui.add_space(6.0);
            ok = ok_or_cancel(ui, close);
            panels::keep_keyboard(ui, 0);
        });
    ok
}

/// The buttons of a dialog, also for Enter and Esc. Returns true for OK.
fn ok_or_cancel(ui: &mut egui::Ui, close: &mut bool) -> bool {
    ui.horizontal(|ui| {
        let (ok, cancel) = panels::main_or_cancel(ui, "OK");
        *close |= cancel;
        ok
    })
    .inner
}

/// Where the handles are on screen: just outside the box, so small pieces can still
/// be dragged by their middle.
fn handle_positions(
    b: &TransformBox,
    panel: ERect,
    to_screen: &dyn Fn(f32, f32) -> Pos2,
) -> Vec<(Handle, Pos2)> {
    let at = |x: f64, y: f64| {
        let p = b.point(x, y);
        to_screen(p.0 as f32, p.1 as f32)
    };
    let (sin, cos) = (b.angle as f32).to_radians().sin_cos();
    let out = |x: f32, y: f32| vec2(x * cos - y * sin, x * sin + y * cos);
    let (wide, high) = (
        at(-1.0, 0.0).distance(at(1.0, 0.0)) > 40.0,
        at(0.0, -1.0).distance(at(0.0, 1.0)) > 40.0,
    );
    let mut list: Vec<_> = Handle::SCALE
        .into_iter()
        .filter_map(|h| match h {
            // No room for the middle handles on small pieces.
            Handle::Scale(0, _) if !wide => None,
            Handle::Scale(_, 0) if !high => None,
            Handle::Scale(x, y) => {
                let away = out(f32::from(x), f32::from(y)) * 4.0;
                Some((h, at(x.into(), y.into()) + away))
            }
            Handle::Rotate => None,
        })
        .collect();
    let top = at(0.0, -1.0);
    let above = top + out(0.0, -28.0);
    // Inside the box when there is no room above it.
    let turn = if panel.shrink(6.0).contains(above) {
        above
    } else {
        top + out(0.0, 28.0)
    };
    list.push((Handle::Rotate, turn));
    list
}

fn handle_at(handles: &[(Handle, Pos2)], p: Pos2) -> Option<Handle> {
    handles
        .iter()
        .map(|(h, at)| (*h, at.distance(p)))
        .filter(|(_, d)| *d <= 10.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(h, _)| h)
}

fn mods_of(ctx: &egui::Context) -> Mods {
    let m = ctx.input(|i| i.modifiers);
    Mods {
        shift: m.shift,
        ctrl: m.command,
    }
}

/// Darkens the picture outside `keep`.
fn shade_around(painter: &egui::Painter, picture: ERect, keep: ERect) {
    let keep = keep.intersect(picture);
    if !keep.is_positive() {
        return;
    }
    let (p, k) = (picture, keep);
    for (min, max) in [
        (p.min, pos2(p.max.x, k.min.y)),
        (pos2(p.min.x, k.max.y), p.max),
        (pos2(p.min.x, k.min.y), pos2(k.min.x, k.max.y)),
        (pos2(k.max.x, k.min.y), pos2(p.max.x, k.max.y)),
    ] {
        let part = ERect::from_min_max(min, max);
        painter.rect_filled(part, 0.0, Color32::from_black_alpha(120));
    }
}

fn resize_cursor(x: i8, y: i8, turned: f64) -> CursorIcon {
    let angle = f64::from(y).atan2(f64::from(x)).to_degrees() + turned;
    match (angle / 45.0).round().rem_euclid(4.0) as u8 {
        0 => CursorIcon::ResizeHorizontal,
        1 => CursorIcon::ResizeNwSe,
        2 => CursorIcon::ResizeVertical,
        _ => CursorIcon::ResizeNeSw,
    }
}

fn draw_handles(
    painter: &egui::Painter,
    b: &TransformBox,
    handles: &[(Handle, Pos2)],
    to_screen: &dyn Fn(f32, f32) -> Pos2,
) {
    let line = Stroke::new(1.0_f32, ACCENT);
    let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| {
        let p = b.point(x, y);
        to_screen(p.0 as f32, p.1 as f32)
    });
    painter.add(egui::Shape::closed_line(corners.to_vec(), line));
    for (handle, at) in handles {
        if *handle == Handle::Rotate {
            let top = b.point(0.0, -1.0);
            painter.line_segment([to_screen(top.0 as f32, top.1 as f32), *at], line);
            painter.circle(*at, 5.0, Color32::WHITE, line);
        } else {
            let square = ERect::from_center_size(*at, Vec2::splat(8.0));
            painter.rect(square, 1.0, Color32::WHITE, line, egui::StrokeKind::Middle);
        }
    }
}

/// Marching ants that stand still: a white line with black dashes, following the
/// edges of the selected pixels. One mesh, so even a ragged outline draws quickly.
fn draw_selection(
    painter: &egui::Painter,
    panel: ERect,
    outline: &Outline<'_>,
    origin: Pos2,
    zoom: f32,
) {
    const DASH: f32 = 4.0;
    let mut mesh = egui::Mesh::default();
    let ppp = painter.ctx().pixels_per_point();
    let snap = |v: f32| (v * ppp).round() / ppp;
    let line = 1.0 / ppp * ppp.round().max(1.0);
    let at = |(x, y): (i32, i32)| {
        pos2(
            snap(origin.x + (outline.origin.0 as f32 + x as f32) * zoom),
            snap(origin.y + (outline.origin.1 as f32 + y as f32) * zoom),
        )
    };
    for &[a, b] in outline.edges {
        let (a, b) = (at(a), at(b));
        let horizontal = a.y == b.y;
        let bar = |from: f32, to: f32| {
            if horizontal {
                ERect::from_min_max(pos2(from, a.y), pos2(to, a.y + line))
            } else {
                ERect::from_min_max(pos2(a.x, from), pos2(a.x + line, to))
            }
        };
        let (from, to, lo, hi) = if horizontal {
            (a.x, b.x, panel.min.x, panel.max.x)
        } else {
            (a.y, b.y, panel.min.y, panel.max.y)
        };
        let (from, to) = (from.max(lo), (to + line).min(hi));
        if to <= from || !panel.intersects(bar(from, to)) {
            continue;
        }
        mesh.add_colored_rect(bar(from, to), Color32::WHITE);
        // Dashes line up across pieces because they follow the screen, not the piece.
        let mut dash = (from / (2.0 * DASH)).floor() * 2.0 * DASH;
        while dash < to {
            let (s, e) = (dash.max(from), (dash + DASH).min(to));
            if e > s {
                mesh.add_colored_rect(bar(s, e), Color32::BLACK);
            }
            dash += 2.0 * DASH;
        }
    }
    painter.add(mesh);
}

fn color_image(w: u32, h: u32, pixels: &[Rgba]) -> ColorImage {
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b, p.a]).collect();
    ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &bytes)
}

/// Consumes the shortcut if it was pressed this frame.
fn consume(ctx: &egui::Context, shortcut: Shortcut) -> bool {
    let mut modifiers = Modifiers::NONE;
    if shortcut.ctrl {
        modifiers |= Modifiers::COMMAND;
    }
    if shortcut.shift {
        modifiers |= Modifiers::SHIFT;
    }
    egui_keys(shortcut.key)
        .iter()
        .any(|key| ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(modifiers, *key))))
}

fn egui_keys(key: Key) -> &'static [egui::Key] {
    use egui::Key as E;
    match key {
        Key::A => &[E::A],
        Key::B => &[E::B],
        Key::C => &[E::C],
        Key::E => &[E::E],
        Key::F => &[E::F],
        Key::G => &[E::G],
        Key::H => &[E::H],
        Key::I => &[E::I],
        Key::J => &[E::J],
        Key::K => &[E::K],
        Key::L => &[E::L],
        Key::N => &[E::N],
        Key::O => &[E::O],
        Key::P => &[E::P],
        Key::Q => &[E::Q],
        Key::R => &[E::R],
        Key::S => &[E::S],
        Key::T => &[E::T],
        Key::U => &[E::U],
        Key::V => &[E::V],
        Key::W => &[E::W],
        Key::X => &[E::X],
        Key::Y => &[E::Y],
        Key::Z => &[E::Z],
        Key::Num0 => &[E::Num0],
        // "=" is the unshifted "+" key on most layouts.
        Key::Plus => &[E::Plus, E::Equals],
        Key::Minus => &[E::Minus],
        Key::PageUp => &[E::PageUp],
        Key::PageDown => &[E::PageDown],
        Key::Delete => &[E::Delete],
        Key::Escape => &[E::Escape],
        Key::Enter => &[E::Enter],
        Key::F11 => &[E::F11],
        Key::F12 => &[E::F12],
    }
}

fn file_name(path: Option<&Path>) -> String {
    path.and_then(Path::file_name).map_or_else(
        || "Untitled".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// "5 minutes ago"
fn age_text(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    let (count, unit) = match minutes {
        0 => return "just now".to_owned(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{s} ago")
}

fn picture_in(file: &Path) -> paintrust_core::Result<Raster> {
    io::open(file)?.flatten()
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

fn show_about() {
    ask::show_message(&format!(
        "{NAME_AND_VERSION}\n\nA small, fast paint app written in Rust.\n\n\
             Left click paints with colour 1, right click with colour 2.\n\
             Ctrl+K opens the command palette."
    ));
}

#[cfg(test)]
mod glitches;
#[cfg(test)]
mod tests;
