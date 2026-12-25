//! Everything around the picture: menu bar, tool strip, options of the current tool,
//! colours, layers, history and the status bar.

use std::cmp::Ordering;
use std::ops::RangeInclusive;

use eframe::egui::{LayerId, Mesh, Response, Role, Shape, StrokeKind, TextWrapMode, WidgetInfo};

use super::*;
use crate::icons::Icon;

/// The tool strip, top to bottom, in groups.
const STRIP: [&[(Icon, Command)]; 4] = [
    &[
        (Icon::Move, Command::ToolMove),
        (Icon::SelectRect, Command::ToolSelectRect),
        (Icon::SelectOval, Command::ToolSelectEllipse),
        (Icon::Lasso, Command::ToolLasso),
        (Icon::Wand, Command::ToolWand),
    ],
    &[
        (Icon::Brush, Command::ToolBrush),
        (Icon::Pencil, Command::ToolPencil),
        (Icon::Eraser, Command::ToolEraser),
        (Icon::Spray, Command::ToolSpray),
        (Icon::Fill, Command::ToolFill),
        (Icon::Picker, Command::ToolPicker),
    ],
    &[
        (Icon::Text, Command::ToolText),
        (Icon::Shapes, Command::ToolShape),
    ],
    &[(Icon::Crop, Command::Crop), (Icon::Hand, Command::ToolHand)],
];
const BUTTON: f32 = 32.0;
const GAP: f32 = 3.0;
const THUMB: Vec2 = vec2(44.0, 32.0);
const STEP_HEIGHT: f32 = 24.0;

/// The first row of the history list, for a picture opened from `path` or a new one.
pub(super) fn history_start(path: Option<&Path>) -> String {
    match path {
        Some(_) => format!("Opened {}", file_name(path)),
        None => "New picture".to_owned(),
    }
}

fn tool_icon(tool: Tool) -> Icon {
    match tool {
        Tool::Pencil => Icon::Pencil,
        Tool::Brush => Icon::Brush,
        Tool::Eraser => Icon::Eraser,
        Tool::Spray => Icon::Spray,
        Tool::Fill => Icon::Fill,
        Tool::Picker => Icon::Picker,
        Tool::Text => Icon::Text,
        Tool::Shape => Icon::Shapes,
        Tool::Move => Icon::Move,
        Tool::SelectRect => Icon::SelectRect,
        Tool::SelectEllipse => Icon::SelectOval,
        Tool::Lasso => Icon::Lasso,
        Tool::Wand => Icon::Wand,
        Tool::Crop => Icon::Crop,
        Tool::Hand => Icon::Hand,
    }
}

fn hint(tool: Tool, selected: bool) -> &'static str {
    match tool {
        Tool::Pencil | Tool::Brush | Tool::Spray => "Left button: colour 1. Right button: colour 2",
        Tool::Eraser => "Right button replaces colour 1 with colour 2",
        Tool::Fill => "Click an area to fill it. Shift fills every matching area",
        Tool::Picker => "Left click sets colour 1, right click colour 2",
        Tool::Text => "Click where the text should start",
        Tool::Shape => "Drag to draw. Shift keeps it regular",
        Tool::Move if selected => {
            "Drag or use the arrow keys to move, handles scale and turn. Enter applies, Esc cancels"
        }
        Tool::Move => "Drag to move the whole layer, or select something first",
        Tool::SelectRect | Tool::SelectEllipse | Tool::Lasso if selected => {
            "Drag inside to move the outline, elsewhere for a new one. Shift adds, Ctrl subtracts"
        }
        Tool::Wand if selected => {
            "Click a colour, or drag inside to move the outline. Shift adds, Ctrl subtracts"
        }
        Tool::SelectRect | Tool::SelectEllipse => "Drag over an area. Shift adds, Ctrl subtracts",
        Tool::Lasso => "Draw around an area. Shift adds, Ctrl subtracts",
        Tool::Wand => "Click a colour to select it. Shift adds, Ctrl subtracts",
        Tool::Crop => "Drag over the part to keep. Enter crops, Esc cancels",
        Tool::Hand => "Drag to move the view. Space does the same with any tool",
    }
}

/// The colour square's own memory: grey has no hue, so it has to be remembered.
#[derive(Default)]
pub struct Picker {
    /// Edits colour 2 instead of colour 1.
    second: bool,
    hsv: (f32, f32, f32),
    /// The colour `hsv` stands for.
    of: Option<Rgba>,
    hex: String,
}

fn color32(c: Rgba) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

fn hex(c: Rgba) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

fn parse_hex(text: &str) -> Option<Rgba> {
    let digits = text.trim().trim_start_matches('#');
    let full = match digits.len() {
        6 => digits.to_owned(),
        3 => digits.chars().flat_map(|c| [c, c]).collect(),
        _ => return None,
    };
    let v = u32::from_str_radix(&full, 16).ok()?;
    let [_, r, g, b] = v.to_be_bytes();
    Some(Rgba::rgb(r, g, b))
}

/// "Lasso (Q)"
pub(super) fn tip(command: Command) -> String {
    commands::spec_of(command).map_or_else(String::new, |s| match s.shortcut {
        Some(key) => format!("{} ({})", s.label.trim_end_matches('…'), key.label()),
        None => s.label.trim_end_matches('…').to_owned(),
    })
}

/// A square button with only an icon; its name shows when pointed at.
fn icon_button(
    ui: &mut egui::Ui,
    icons: &Icons,
    icon: Icon,
    (on, enabled): (bool, bool),
    size: f32,
    name: &str,
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), sense);
    let t = theme::of(ui);
    let fill = if on {
        t.on
    } else if enabled && response.hovered() {
        t.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 6.0, fill);
    if response.has_focus() {
        let line = Stroke::new(1.0_f32, t.accent);
        ui.painter()
            .rect_stroke(rect, 6.0, line, StrokeKind::Inside);
    }
    let color = match (enabled, on) {
        (false, _) => t.text.gamma_multiply(0.35),
        (true, true) => t.on_text,
        (true, false) => t.text,
    };
    icons.paint(ui, icon, rect.center(), 18.0, color);
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, on, name));
    response.on_hover_text(name).clicked()
}

/// A label, a slider and the number, which can also be typed.
pub(super) fn slider<N: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut N,
    range: RangeInclusive<N>,
    suffix: &str,
    logarithmic: bool,
) -> Response {
    let label = ui.weak(label).id;
    let bar = ui
        .scope(|ui| {
            ui.visuals_mut().selection.bg_fill = theme::of(ui).accent;
            ui.visuals_mut().widgets.inactive.bg_fill = theme::of(ui).line;
            ui.add(
                egui::Slider::new(value, range.clone())
                    .show_value(false)
                    .logarithmic(logarithmic),
            )
        })
        .inner
        .labelled_by(label);
    let number = ui
        .add(
            egui::DragValue::new(value)
                .range(range)
                .suffix(suffix)
                .update_while_editing(false),
        )
        .labelled_by(label);
    bar | number
}

/// Choices in one row, of which one is on.
pub(super) fn segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    salt: &str,
    value: &mut T,
    choices: &[(T, &str)],
) {
    let t = theme::of(ui);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let texts: Vec<_> = choices
        .iter()
        .map(|(_, text)| {
            ui.painter()
                .layout_no_wrap((*text).to_owned(), font.clone(), Color32::PLACEHOLDER)
        })
        .collect();
    let height = ui.spacing().interact_size.y;
    let width = texts.iter().map(|g| g.size().x + 20.0).sum();
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    ui.painter().rect_filled(rect, 6.0, t.field);
    let base = ui.scope_id().with(salt);
    let mut x = rect.min.x;
    for (i, ((choice, name), text)) in choices.iter().zip(texts).enumerate() {
        let part = ERect::from_min_size(pos2(x, rect.min.y), vec2(text.size().x + 20.0, height));
        x = part.max.x;
        let on = *value == *choice;
        let response = ui.interact(part, base.with(i), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::Button, true, on, *name));
        if on || response.hovered() {
            let fill = if on { t.on } else { t.hover };
            ui.painter().rect_filled(part, 6.0, fill);
        }
        let color = if on { t.on_text } else { t.text };
        let at = part.center() - text.size() / 2.0;
        ui.painter()
            .galley_with_override_text_color(at, text, color);
        if response.clicked() {
            *value = *choice;
        }
    }
    let line = Stroke::new(1.0_f32, t.line);
    ui.painter()
        .rect_stroke(rect, 6.0, line, StrokeKind::Inside);
}

fn heading(ui: &mut egui::Ui, text: &str) {
    let color = theme::of(ui).text;
    ui.label(egui::RichText::new(text).color(color).size(14.0));
}

/// One row of the history list; `place` is where it stands from the current step.
/// Returns true when clicked.
fn step_row(ui: &egui::Ui, rect: ERect, row: usize, name: &str, place: Ordering) -> bool {
    let response = ui.interact(rect, ui.scope_id().with(("step", row)), Sense::click());
    let current = place == Ordering::Equal;
    response.widget_info(|| {
        WidgetInfo::selected(Role::Button, true, current, format!("Step {row}: {name}"))
    });
    let t = theme::of(ui);
    if current || response.hovered() {
        let fill = if current { t.on } else { t.hover };
        ui.painter().rect_filled(rect, 6.0, fill);
    }
    let color = match place {
        Ordering::Less => t.text,
        Ordering::Equal => t.on_text,
        Ordering::Greater => t.dim,
    };
    let text = egui::WidgetText::from(name).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        rect.width() - 16.0,
        egui::TextStyle::Body,
    );
    let at = pos2(rect.min.x + 8.0, rect.center().y - text.size().y / 2.0);
    ui.painter().galley(at, text, color);
    response.clicked()
}

/// The buttons for Enter and Esc. The first one has a name and an explanation.
fn finish_or_cancel(
    ui: &mut egui::Ui,
    ready: bool,
    (name, explained): (&str, &str),
    cancel: &str,
) -> Option<Command> {
    let main = main_button(ui, name);
    let finish = ui.add_enabled(ready, main).on_hover_text(explained);
    let cancel = ui.button("Cancel").on_hover_text(cancel);
    match (finish.clicked(), cancel.clicked()) {
        (true, _) => Some(Command::Apply),
        (_, true) => Some(Command::CancelMove),
        _ => None,
    }
}

/// The button that Enter stands for.
fn main_button<'a>(ui: &egui::Ui, name: &'a str) -> egui::Button<'a> {
    let t = theme::of(ui);
    egui::Button::new(name)
        .fill(t.on)
        .stroke(Stroke::new(1.0_f32, t.accent))
}

/// Whether Enter means the main button of this window. When Tab has led to another button
/// or a checkbox in it, Enter belongs to that one.
fn enter_is_free(ui: &egui::Ui) -> bool {
    !ui.memory(|m| m.focused())
        .and_then(|id| ui.ctx().read_response(id))
        // Number fields and sliders can also be dragged; they leave Enter alone.
        .is_some_and(|r| {
            r.layer_id == ui.layer_id() && r.sense.senses_click() && !r.sense.senses_drag()
        })
}

pub(super) fn enter_pressed(ui: &egui::Ui) -> bool {
    enter_is_free(ui) && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

/// The main button of a window. It stands out only while Enter would press it.
pub(super) fn default_button(ui: &mut egui::Ui, name: &str) -> Response {
    let button = if enter_is_free(ui) {
        main_button(ui, name)
    } else {
        egui::Button::new(name) // has its own look when Tab led to it
    };
    ui.add(button)
}

/// Which window has the keyboard, and the field in it that Tab may not leave by itself.
#[derive(Clone, Copy)]
struct Keyboard {
    window: LayerId,
    held: Option<egui::Id>,
    /// Gets the keyboard in the next frame: a number is only selected, ready to be typed
    /// over, when its field has the keyboard before it's drawn.
    next: Option<egui::Id>,
}

fn keyboard_id() -> egui::Id {
    egui::Id::unique("keyboard of the open window")
}

/// Keeps the keyboard in this window: the field number `start` gets it first, and Tab
/// goes round without ever leading behind the window. To be called after everything else
/// in the window is drawn.
pub(super) fn keep_keyboard(ui: &egui::Ui, start: usize) {
    let (ctx, window) = (ui.ctx(), ui.layer_id());
    // The title bar, which can be dragged, is wider than what's below it. It's no field.
    let left = ui.min_rect().left() - 1.0;
    let fields: Vec<egui::Id> = ctx.viewport(|v| {
        let all = v.this_pass.widgets.get_layer(window);
        all.filter(|w| w.enabled && w.sense.is_focusable() && w.rect.left() >= left)
            .map(|w| w.id)
            .collect()
    });
    if fields.is_empty() {
        return; // egui only measures a new window at first
    }
    let known = ctx
        .data(|d| d.get_temp::<Keyboard>(keyboard_id()))
        .filter(|k| k.window == window);
    let focused = ctx.memory(|m| m.focused());
    let place = focused.and_then(|id| fields.iter().position(|f| *f == id));
    let (tab, back) = ui.input(|i| (i.key_pressed(egui::Key::Tab), i.modifiers.shift));
    let last = fields.len().saturating_sub(1);
    let next = match (known, place) {
        (None, _) => Some(start),
        // egui left Tab to us.
        (Some(k), Some(at)) if tab && k.held == focused => Some(match (back, at) {
            (true, 0) => last,
            (true, _) => at - 1,
            (false, _) if at == last => 0,
            (false, _) => at + 1,
        }),
        // Tab, or a click behind the window, led out of it.
        (Some(_), None) if focused.is_some() || tab => Some(if back { last } else { 0 }),
        _ => None,
    };
    let next = next.and_then(|i| fields.get(i)).copied();
    let held = focused.filter(|id| {
        // It can be held once it has had the keyboard for a whole frame.
        place.is_some() && next.is_none() && ctx.memory(|m| m.had_focus_last_frame(*id))
    });
    if let Some(id) = held {
        let filter = egui::EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: false,
        };
        ctx.memory_mut(|m| m.set_focus_lock_filter(id, filter));
    }
    let keyboard = Keyboard { window, held, next };
    ctx.data_mut(|d| d.insert_temp(keyboard_id(), keyboard));
    if next.is_some() {
        ctx.request_repaint();
    }
}

/// Gives the keyboard to the field that `keep_keyboard` chose. To be called before the
/// window is drawn.
pub(super) fn hand_over_keyboard(ctx: &egui::Context) {
    let keyboard = ctx.data(|d| d.get_temp::<Keyboard>(keyboard_id()));
    if let Some(id) = keyboard.and_then(|k| k.next) {
        ctx.memory_mut(|m| m.request_focus(id));
    }
}

/// No window is open any more; the next one starts afresh.
pub(super) fn release_keyboard(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Keyboard>(keyboard_id()));
}

/// The main button of a window and Cancel, also for Enter and Esc. Returns whether each
/// was chosen.
pub(super) fn main_or_cancel(ui: &mut egui::Ui, name: &str) -> (bool, bool) {
    let enter = enter_pressed(ui);
    let ok = default_button(ui, name).clicked() || enter;
    let cancel = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape));
    (ok && !cancel, cancel)
}

impl PaintApp {
    pub(super) fn panels(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let t = theme::of(ui);
        let frame = |x, y| {
            egui::Frame::NONE
                .fill(t.panel)
                .inner_margin(egui::Margin::symmetric(x, y))
        };
        // Another tool or layer would end the adjustment being tried out, and dialogs
        // are about the picture as it was when they opened.
        let locked = self.session.is_adjusting() || self.dialog.is_some();
        let mut clicked = None;
        egui::Panel::top("menu")
            .frame(frame(8, 4))
            .show(ui, |ui| clicked = self.menu_bar(ui));
        egui::Panel::top("options")
            .frame(frame(10, 8))
            .show(ui, |ui| {
                if locked {
                    ui.disable();
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    clicked = clicked.or(self.tool_options(ui));
                });
            });
        if self.show_status {
            egui::Panel::bottom("status")
                .frame(frame(10, 2))
                .show(ui, |ui| clicked = clicked.or(self.status_bar(ui)));
        }
        let columns = strip_columns(ui.available_height());
        egui::Panel::left("tools")
            .resizable(false)
            .exact_size(16.0 + columns as f32 * (BUTTON + GAP) - GAP)
            .frame(frame(8, 8))
            .show(ui, |ui| {
                if locked {
                    ui.disable();
                }
                clicked = clicked.or(self.tool_strip(ui, columns));
            });
        egui::Panel::right("side")
            .resizable(false)
            .exact_size(252.0)
            .frame(frame(12, 10))
            .show(ui, |ui| {
                if locked {
                    ui.disable();
                }
                clicked = clicked.or(self.colours(ui));
                ui.add_space(4.0);
                ui.separator();
                // On a small window the layers matter more.
                let space = ui.available_height();
                if self.show_history && space > 280.0 {
                    egui::Panel::bottom("history")
                        .resizable(false)
                        .exact_size((space * 0.42).min(260.0))
                        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                            top: 8,
                            ..Default::default()
                        }))
                        .show(ui, |ui| self.history(ui));
                }
                clicked = clicked.or(self.layers(ui));
            });
        clicked
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut clicked = None;
        let dark = ui.visuals().dark_mode;
        let icons = Rc::clone(&self.icons);
        egui::MenuBar::new().ui(ui, |ui| {
            ui.set_min_height(BUTTON); // words level with the icons
            for menu in Menu::ALL {
                ui.menu_button(menu.label(), |ui| {
                    for spec in commands::in_menu(menu) {
                        if spec.separator_before {
                            ui.separator();
                        }
                        let mut button =
                            egui::Button::new(spec.label).wrap_mode(TextWrapMode::Extend);
                        if let Some(shortcut) = spec.shortcut {
                            button = button.shortcut_text(shortcut.label());
                        }
                        if let Some(on) = self.checked(spec.command, dark) {
                            button = button.selected(on);
                        }
                        if ui.add_enabled(self.enabled(spec.command), button).clicked() {
                            clicked = Some(spec.command);
                            ui.close();
                        }
                        if spec.command == Command::Open {
                            self.recent_menu(ui);
                        }
                    }
                });
            }
            ui.separator();
            ui.spacing_mut().item_spacing.x = GAP;
            for (icon, command) in [
                (Icon::New, Command::New),
                (Icon::Open, Command::Open),
                (Icon::Save, Command::Save),
                (Icon::Undo, Command::Undo),
                (Icon::Redo, Command::Redo),
            ] {
                let state = (false, self.enabled(command));
                if icon_button(ui, &icons, icon, state, BUTTON, &tip(command)) {
                    clicked = Some(command);
                }
            }
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.available_width() > 330.0 && search_field(ui, &icons) {
                    clicked = Some(Command::CommandPalette);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add_space(6.0);
                    let mut name = self.display_name();
                    if self.session.is_modified() {
                        name.push_str("  •");
                    }
                    ui.add(egui::Label::new(name).truncate());
                });
            });
        });
        clicked
    }

    fn recent_menu(&mut self, ui: &mut egui::Ui) {
        let recent = &self.store.saved.recent;
        let mut clear = false;
        ui.add_enabled_ui(!recent.is_empty(), |ui| {
            ui.menu_button("Open recent", |ui| {
                for path in recent {
                    let name =
                        egui::Button::new(file_name(Some(path))).wrap_mode(TextWrapMode::Extend);
                    let row = ui.add(name).on_hover_text(path.to_string_lossy());
                    if row.clicked() {
                        self.open_next = Some(path.clone());
                        ui.close();
                    }
                }
                ui.separator();
                clear = ui.button("Clear this list").clicked();
            });
        });
        if clear {
            self.store.clear_recent();
            ui.close();
        }
    }

    fn enabled(&self, command: Command) -> bool {
        if !self.allowed(command) {
            return false;
        }
        match command {
            Command::Undo => self.session.can_undo(),
            Command::Redo => self.session.history().can_redo(),
            Command::Cut | Command::Copy | Command::DeleteSelection | Command::Deselect => {
                self.session.has_selection()
            }
            Command::Apply | Command::CancelMove => self.session.is_unfinished(&self.tools),
            Command::EnlargeToFit => self.session.floating_sticks_out(),
            Command::GrowSelection => self.session.has_selection(),
            Command::LayerDelete | Command::LayerFlatten => self.session.doc.layers().len() > 1,
            Command::LayerDown | Command::LayerMergeDown => self.session.doc.active_index() > 0,
            Command::LayerUp => {
                self.session.doc.active_index() + 1 < self.session.doc.layers().len()
            }
            _ => true,
        }
    }

    fn tool_strip(&mut self, ui: &mut egui::Ui, columns: usize) -> Option<Command> {
        let mut clicked = None;
        let icons = Rc::clone(&self.icons);
        ui.spacing_mut().item_spacing = Vec2::splat(GAP);
        for (i, group) in STRIP.iter().enumerate() {
            if i > 0 {
                ui.add(egui::Separator::default().horizontal().spacing(8.0));
            }
            for row in group.chunks(columns.max(1)) {
                ui.horizontal(|ui| {
                    for &(icon, command) in row {
                        let on = self.checked(command, false).unwrap_or(false);
                        let state = (on, self.enabled(command));
                        if icon_button(ui, &icons, icon, state, BUTTON, &tip(command)) {
                            clicked = Some(command);
                        }
                    }
                });
            }
        }
        clicked
    }

    /// Settings of the current tool only.
    fn tool_options(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut clicked = None;
        let tool = self.tools.tool();
        let (spot, _) = ui.allocate_exact_size(vec2(18.0, 26.0), Sense::hover());
        let t = theme::of(ui);
        self.icons
            .paint(ui, tool_icon(tool), spot.center(), 18.0, t.text);
        heading(ui, tool.label());
        ui.separator();
        match tool {
            Tool::Move => return self.move_options(ui),
            Tool::Crop => return self.crop_options(ui),
            Tool::Text => {
                self.text_options(ui);
                return None;
            }
            _ => {}
        }
        let s = &mut self.tools.settings;
        match tool {
            Tool::Move | Tool::Text | Tool::Crop | Tool::Picker | Tool::Hand => {
                ui.weak(hint(tool, false));
            }
            Tool::SelectRect | Tool::SelectEllipse | Tool::Lasso | Tool::Wand => {
                let modes = SelectMode::ALL.map(|m| (m, m.label()));
                segmented(ui, "mode", &mut s.select_mode, &modes);
                ui.separator();
                if tool == Tool::Lasso {
                    ui.checkbox(&mut s.lasso_corners, "Click corners")
                        .on_hover_text(
                            "Straight lines from click to click. Click the first corner or press Enter to finish",
                        );
                }
                if tool == Tool::Wand {
                    slider(ui, "Tolerance", &mut s.wand_tolerance, 0..=255, "", false);
                    ui.checkbox(&mut s.wand_connected, "Connected only");
                    ui.checkbox(&mut s.wand_all_layers, "All layers");
                    ui.separator();
                }
                slider(
                    ui,
                    "Soft edge",
                    &mut s.feather,
                    0..=MAX_FEATHER,
                    " px",
                    false,
                );
                if tool != Tool::SelectRect {
                    ui.checkbox(&mut s.smooth_selection, "Smooth outline");
                }
            }
            Tool::Fill => {
                slider(ui, "Tolerance", &mut s.tolerance, 0..=255, "", false);
                slider(ui, "Opacity", &mut s.opacity, 1..=100, "%", false);
            }
            Tool::Pencil | Tool::Brush | Tool::Eraser | Tool::Spray | Tool::Shape => {
                if tool == Tool::Shape {
                    let old = s.shape;
                    let mut shape = old;
                    let label = ui.weak("Shape").id;
                    egui::ComboBox::from_id_salt("shape")
                        .selected_text(shape.label())
                        .height(420.0)
                        .show_ui(ui, |ui| {
                            for kind in ShapeKind::ALL {
                                ui.selectable_value(&mut shape, kind, kind.label());
                            }
                        })
                        .response
                        .labelled_by(label);
                    s.shape = shape;
                    let styles = [ShapeStyle::Outline, ShapeStyle::Fill, ShapeStyle::Both]
                        .map(|v| (v, v.label()));
                    segmented(ui, "style", &mut s.shape_style, &styles);
                    ui.separator();
                }
                slider(ui, "Size", &mut s.size, 1..=MAX_BRUSH, " px", true);
                slider(ui, "Opacity", &mut s.opacity, 1..=100, "%", false);
                if tool == Tool::Shape {
                    let has_line = !s.shape.is_closed() || s.shape_style != ShapeStyle::Fill;
                    ui.add_enabled(has_line, egui::Checkbox::new(&mut s.dashed, "Dashed"));
                }
                if tool == Tool::Brush {
                    let mut percent = (s.hardness * 100.0).round();
                    if slider(ui, "Hardness", &mut percent, 0.0..=100.0, "%", false).changed() {
                        s.hardness = percent / 100.0;
                    }
                }
                if tool == Tool::Eraser {
                    slider(ui, "Tolerance", &mut s.tolerance, 0..=255, "", false).on_hover_text(
                        "For the right button, which replaces colour 1 with colour 2",
                    );
                }
                if tool != Tool::Shape {
                    slider(ui, "Smoothing", &mut s.stabilizer, 0..=100, "%", false);
                }
                let mut pixel_art = s.pixel_art;
                ui.checkbox(&mut pixel_art, "Pixel art")
                    .on_hover_text("Crisp pixels and a grid when zoomed in (Ctrl+Shift+P)");
                if pixel_art != s.pixel_art {
                    clicked = Some(Command::PixelArt);
                }
            }
        }
        clicked
    }

    fn text_options(&mut self, ui: &mut egui::Ui) {
        let library = self.fonts.get_or_insert_with(fonts::Library::scan);
        let s = &mut self.tools.settings;
        let current = library.resolve(&s.font).to_owned();
        let filter = &mut self.font_filter;
        let was_open = self.font_list_open;
        let mut hover = None;
        let mut changed = false;
        let label = ui.weak("Font");
        let list = egui::ComboBox::from_id_salt("font")
            .width(200.0)
            .height(360.0)
            .selected_text(&current)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                let search = ui.add(egui::TextEdit::singleline(filter).hint_text("Search fonts"));
                if !was_open {
                    search.request_focus();
                }
                let wanted = filter.to_lowercase();
                for name in library.families() {
                    if !name.to_lowercase().contains(&wanted) {
                        continue;
                    }
                    let row = ui.selectable_label(*name == current, name);
                    if !was_open && *name == current {
                        row.scroll_to_me(Some(Align::Center));
                    }
                    if row.hovered() {
                        hover = Some(name.clone());
                    }
                    if row.clicked() {
                        s.font.clone_from(name);
                        changed = true;
                        ui.close();
                    }
                }
            });
        list.response.labelled_by(label.id);
        self.font_list_open = list.inner.is_some();
        if !self.font_list_open {
            filter.clear();
        }
        self.font_hover = hover;
        let label = ui.weak("Size");
        ui.add(
            egui::DragValue::new(&mut s.text_size)
                .range(text::MIN_SIZE..=text::MAX_SIZE)
                .max_decimals(0)
                .suffix(" px"),
        )
        .labelled_by(label.id);
        let bold = egui::RichText::new("Bold").strong();
        changed |= ui.toggle_value(&mut s.bold, bold).changed();
        let italic = egui::RichText::new("Italic").italics();
        changed |= ui.toggle_value(&mut s.italic, italic).changed();
        slider(ui, "Opacity", &mut s.opacity, 1..=100, "%", false);
        if let Some(tb) = self.text_box.as_mut() {
            tb.focus |= changed; // back to typing
        }
    }

    fn crop_options(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let frame = self.session.crop_box();
        match frame {
            Some(b) => ui.weak(format!("{} × {} px", b.size.0, b.size.1)),
            None => ui.weak("Drag over the part to keep"),
        };
        ui.separator();
        finish_or_cancel(
            ui,
            frame.is_some(),
            ("Crop", "Keep only what's inside the frame (Enter)"),
            "Leave the picture as it is (Esc)",
        )
    }

    fn move_options(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut clicked = None;
        if let Some(b) = self.session.transform_box(&self.tools) {
            let max = paintrust_core::canvas::MAX_SIDE;
            let (mut w, mut h, mut angle) = (b.size.0, b.size.1, b.angle);
            let ratio = f64::from(w) / f64::from(h);
            let keep = &mut self.tools.settings.keep_ratio;
            let other = |v: f64| (v.round() as u32).clamp(1, max);
            let size = |v| egui::DragValue::new(v).range(1..=max).suffix(" px");
            let label = ui.weak("Width");
            let wide = ui.add(size(&mut w)).labelled_by(label.id).changed();
            let label = ui.weak("Height");
            let high = ui.add(size(&mut h)).labelled_by(label.id).changed();
            ui.checkbox(keep, "Keep proportions")
                .on_hover_text("For the corner handles, hold Shift to do the opposite");
            if *keep && wide {
                h = other(f64::from(w) / ratio);
            } else if *keep && high {
                w = other(f64::from(h) * ratio);
            }
            let label = ui.weak("Angle");
            let turned = ui
                .add(
                    egui::DragValue::new(&mut angle)
                        .speed(0.5)
                        .max_decimals(1)
                        .suffix("°"),
                )
                .labelled_by(label.id)
                .changed();
            let mut place = b;
            if wide || high {
                place = place.with_size(w, h);
            }
            if turned {
                place = place.with_angle(angle);
            }
            if place != b {
                let result = self.session.place_floating(&self.tools, place);
                self.report(result);
            }
            ui.separator();
        }
        if self.session.is_floating() {
            clicked = finish_or_cancel(
                ui,
                true,
                ("Apply", "Put the pixels down here (Enter)"),
                "Take it back (Esc)",
            );
            if self.session.floating_sticks_out() {
                let label =
                    egui::RichText::new("Enlarge canvas to fit").color(theme::of(ui).on_text);
                if ui
                    .button(label)
                    .on_hover_text("Part of this is outside the picture and would be cut off")
                    .clicked()
                {
                    clicked = Some(Command::EnlargeToFit);
                }
            }
        }
        let s = &mut self.tools.settings;
        ui.checkbox(&mut s.transparent_selection, "Colour 2 is see-through")
            .on_hover_text("For the next paste or move");
        clicked
    }

    // ---- Colours ---------------------------------------------------------------------------

    fn colour(&mut self, second: bool) -> &mut Rgba {
        let s = &mut self.tools.settings;
        if second { &mut s.color2 } else { &mut s.color1 }
    }

    fn colours(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut clicked = None;
        let icons = Rc::clone(&self.icons);
        ui.horizontal(|ui| {
            heading(ui, "Colours");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let name = tip(Command::SwapColors);
                if icon_button(ui, &icons, Icon::Swap, (false, true), 26.0, &name) {
                    clicked = Some(Command::SwapColors);
                }
            });
        });
        let second = self.picker.second;
        let now = *self.colour(second);
        if self.picker.of != Some(now) {
            let (h, s, v) = now.to_hsv();
            // Grey and black keep the hue (and black the saturation) chosen before.
            let old = self.picker.hsv;
            self.picker.hsv = match (s > 0.0, v > 0.0) {
                (true, true) => (h, s, v),
                (false, true) => (old.0, 0.0, v),
                _ => (old.0, old.1, 0.0),
            };
            self.picker.hex = hex(now);
            self.picker.of = Some(now);
        }
        ui.horizontal(|ui| {
            self.colour_wells(ui);
            ui.add_space(6.0);
            let width = ui.available_width();
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.picker.hex)
                    .desired_width(width)
                    .margin(egui::Margin::symmetric(9, 6))
                    .hint_text("#RRGGBB"),
            );
            field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "Colour code"));
            if field.changed()
                && let Some(c) = parse_hex(&self.picker.hex)
            {
                *self.colour(second) = c;
                self.picker.of = Some(c);
                self.picker.hsv = c.to_hsv();
            }
            if field.lost_focus() {
                self.picker.of = None; // shows the colour that's really in use
            }
        });
        // On a small window the layers matter more.
        if ui.available_height() > 380.0 {
            ui.add_space(2.0);
            self.colour_square(ui);
        }
        ui.add_space(2.0);
        self.palette(ui);
        clicked
    }

    /// Colour 1 in front of colour 2; clicking one makes the square edit it.
    fn colour_wells(&mut self, ui: &mut egui::Ui) {
        let (area, _) = ui.allocate_exact_size(vec2(66.0, 54.0), Sense::hover());
        let t = theme::of(ui);
        let front = ERect::from_min_size(area.min + vec2(2.0, 2.0), Vec2::splat(36.0));
        let back = front.translate(vec2(24.0, 14.0));
        for (second, rect, name) in [
            (true, back, "Colour 2 (right button)"),
            (false, front, "Colour 1 (left button)"),
        ] {
            let on = self.picker.second == second;
            let response = ui.interact(rect, ui.scope_id().with(("well", second)), Sense::click());
            response.widget_info(|| WidgetInfo::selected(Role::Button, true, on, name));
            let line = if on {
                t.accent
            } else if response.hovered() {
                t.text
            } else {
                t.line
            };
            let painter = ui.painter();
            painter.rect_filled(rect.expand(3.0), 8.0, t.panel);
            painter.rect_filled(rect, 6.0, color32(*self.colour(second)));
            painter.rect_stroke(
                rect.expand(1.0),
                7.0,
                Stroke::new(2.0_f32, line),
                StrokeKind::Middle,
            );
            if response.on_hover_text(name).clicked() {
                self.picker.second = second;
                self.picker.of = None;
            }
        }
    }

    /// Saturation and brightness in a square, hue in a bar below.
    fn colour_square(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let (square, a) = ui.allocate_exact_size(vec2(width, 120.0), Sense::click_and_drag());
        let (bar, b) = ui.allocate_exact_size(vec2(width, 14.0), Sense::click_and_drag());
        a.widget_info(|| WidgetInfo::labeled(Role::ColorWell, true, "Colour shade"));
        b.widget_info(|| WidgetInfo::labeled(Role::ColorWell, true, "Hue"));
        let (mut h, mut s, mut v) = self.picker.hsv;
        let part = |p: f32, from: f32, size: f32| ((p - from) / size).clamp(0.0, 1.0);
        let mut changed = false;
        if let Some(p) = a.interact_pointer_pos() {
            s = part(p.x, square.min.x, square.width());
            v = 1.0 - part(p.y, square.min.y, square.height());
            changed = true;
        }
        if let Some(p) = b.interact_pointer_pos() {
            h = part(p.x, bar.min.x, bar.width()) * 359.9;
            changed = true;
        }
        if changed {
            let c = Rgba::from_hsv(h, s, v);
            self.picker.hsv = (h, s, v);
            self.picker.of = Some(c);
            self.picker.hex = hex(c);
            let second = self.picker.second;
            *self.colour(second) = c;
        }

        let hue = |h: f32| color32(Rgba::from_hsv(h, 1.0, 1.0));
        let painter = ui.painter();
        // White to the hue from left to right, then clear to black from top to bottom.
        let across = [Color32::WHITE, hue(h)];
        painter.add(gradient(square, &across, false));
        painter.add(gradient(
            square,
            &[Color32::TRANSPARENT, Color32::BLACK],
            true,
        ));
        let hues: Vec<_> = (0..=6).map(|i| hue(i as f32 * 60.0)).collect();
        painter.add(gradient(bar, &hues, false));
        let line = Stroke::new(1.0_f32, theme::of(ui).line);
        painter.rect_stroke(square, 0.0, line, StrokeKind::Outside);
        painter.rect_stroke(bar, 0.0, line, StrokeKind::Outside);
        let ring = |at: Pos2| {
            painter.circle_stroke(at, 6.0, Stroke::new(3.0_f32, Color32::BLACK));
            painter.circle_stroke(at, 6.0, Stroke::new(1.5_f32, Color32::WHITE));
        };
        ring(pos2(
            square.min.x + s * square.width(),
            square.min.y + (1.0 - v) * square.height(),
        ));
        ring(pos2(bar.min.x + h / 360.0 * bar.width(), bar.center().y));
    }

    fn palette(&mut self, ui: &mut egui::Ui) {
        const GAP: f32 = 4.0;
        const COLUMNS: usize = 10;
        let side = (ui.available_width() - GAP * (COLUMNS - 1) as f32) / COLUMNS as f32;
        ui.spacing_mut().item_spacing = Vec2::splat(GAP);
        for row in PAINT_PALETTE.chunks(COLUMNS) {
            ui.horizontal(|ui| {
                ui.set_min_height(side);
                for &c in row {
                    let (rect, r) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
                    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, hex(c)));
                    let t = theme::of(ui);
                    let line = if r.hovered() { t.text } else { t.line };
                    ui.painter().rect(
                        rect,
                        4.0,
                        color32(c),
                        Stroke::new(1.0_f32, line),
                        StrokeKind::Inside,
                    );
                    let second = self.picker.second;
                    if r.clicked() {
                        *self.colour(second) = c;
                    }
                    if r.secondary_clicked() {
                        *self.colour(!second) = c;
                    }
                    r.on_hover_text("Right click sets the other colour");
                }
            });
        }
    }

    // ---- Layers ----------------------------------------------------------------------------

    fn layers(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut clicked = None;
        let icons = Rc::clone(&self.icons);
        if self.thumbs_stale && !ui.input(|i| i.pointer.any_down()) {
            self.refresh_thumbs(ui);
        }
        egui::Panel::bottom("layer-buttons")
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = (ui.available_width() - 6.0 * BUTTON) / 5.0;
                    for (icon, command) in [
                        (Icon::Plus, Command::LayerNew),
                        (Icon::Duplicate, Command::LayerDuplicate),
                        (Icon::Up, Command::LayerUp),
                        (Icon::Down, Command::LayerDown),
                        (Icon::Merge, Command::LayerMergeDown),
                        (Icon::Delete, Command::LayerDelete),
                    ] {
                        let state = (false, self.enabled(command));
                        if icon_button(ui, &icons, icon, state, BUTTON, &tip(command)) {
                            clicked = Some(command);
                        }
                    }
                });
            });
        heading(ui, "Layers");
        let active = self.session.doc.active_index();
        if let Some(layer) = self.session.doc.active() {
            let mut opacity = (layer.opacity * 100.0).round();
            ui.horizontal(|ui| {
                let r = slider(ui, "Opacity", &mut opacity, 0.0..=100.0, "%", false);
                if r.changed() {
                    self.session.set_layer_opacity(active, opacity / 100.0);
                }
                // One drag is one undo step.
                if r.drag_stopped() || (r.changed() && !r.dragged()) {
                    self.session.finish_opacity();
                }
            });
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for i in (0..self.session.doc.layers().len()).rev() {
                    self.layer_row(ui, &icons, i, i == active);
                }
            });
        clicked
    }

    fn layer_row(&mut self, ui: &mut egui::Ui, icons: &Icons, index: usize, active: bool) {
        let Some(layer) = self.session.doc.layer(index) else {
            return;
        };
        let (name, visible) = (layer.name.clone(), layer.visible);
        let t = theme::of(ui);
        let size = vec2(ui.available_width(), THUMB.y + 10.0);
        let (row, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::Button, true, active, &name));
        let eye = ERect::from_min_size(row.min, vec2(30.0, row.height()));
        let eye_id = ui.scope_id().with(("eye", index));
        let shown = ui.interact(eye, eye_id, Sense::click());
        if active || response.hovered() {
            let fill = if active { t.on } else { t.hover };
            ui.painter().rect_filled(row, 6.0, fill);
        }
        let color = if active { t.on_text } else { t.text };
        if shown.hovered() {
            ui.painter()
                .rect_filled(eye, 6.0, color.gamma_multiply(0.15));
        }
        let action = if visible { "Hide" } else { "Show" };
        shown.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{action} {name}")));
        let (icon, tint) = if visible {
            (Icon::Eye, color)
        } else {
            (Icon::EyeOff, t.dim)
        };
        icons.paint(ui, icon, eye.center(), 16.0, tint);

        let thumb = ERect::from_min_size(row.min + vec2(32.0, 5.0), THUMB);
        if let Some(texture) = self.thumbs.get(index) {
            let size = texture.resolution_vec2() / ui.pixels_per_point();
            let rect = ERect::from_center_size(thumb.center(), size);
            let all = ERect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
            let painter = ui.painter();
            painter.image(texture.id(), rect, all, Color32::WHITE);
            let line = Stroke::new(1.0_f32, t.line);
            painter.rect_stroke(rect, 0.0, line, StrokeKind::Outside);
        }

        let mut text = row.with_min_x(thumb.max.x + 9.0).shrink2(vec2(0.0, 7.0));
        text.max.x -= 6.0;
        if let Some((_, draft)) = self.renaming.as_mut().filter(|(i, _)| *i == index) {
            let edit = ui.put(text, egui::TextEdit::singleline(draft));
            edit.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "Layer name"));
            if edit.lost_focus() {
                let keep = !ui.input(|i| i.key_pressed(egui::Key::Escape));
                if let Some((_, draft)) = self.renaming.take().filter(|_| keep) {
                    self.session.rename_layer(index, &draft);
                }
            } else if !edit.has_focus() {
                edit.request_focus();
            }
        } else {
            let body = egui::TextStyle::Body;
            let name = egui::WidgetText::from(name.as_str()).into_galley(
                ui,
                Some(TextWrapMode::Truncate),
                text.width(),
                body,
            );
            let at = pos2(text.min.x, text.center().y - name.size().y / 2.0);
            ui.painter().galley(at, name, color);
        }

        if shown.on_hover_text(action).clicked() {
            self.session.set_layer_visible(index, !visible);
        } else if response.double_clicked() {
            self.renaming = Some((index, name));
        } else if response.clicked() && !active {
            self.session.select_layer(index);
        }
        response.on_hover_text("Double-click to rename");
    }

    fn refresh_thumbs(&mut self, ui: &egui::Ui) {
        self.thumbs_stale = false;
        let layers = self.session.doc.layers();
        self.thumbs.truncate(layers.len());
        for (i, layer) in layers.iter().enumerate() {
            let image = thumbnail(&layer.raster, THUMB * ui.pixels_per_point());
            if let Some(t) = self.thumbs.get_mut(i) {
                t.set(image, TextureOptions::LINEAR);
            } else {
                let t = ui.load_texture("layer", image, TextureOptions::LINEAR);
                self.thumbs.push(t);
            }
        }
    }

    // ---- History ---------------------------------------------------------------------------

    /// Every step so far, oldest first. Clicking one goes back, or forward, to it.
    fn history(&mut self, ui: &mut egui::Ui) {
        heading(ui, "History");
        let history = self.session.history();
        let done = history.len();
        let pending = self.session.pending_step();
        // Row 0 is the picture before any step. An unfinished piece takes the place of
        // the undone steps, as those are gone once it's put down.
        let (rows, current) = match pending {
            Some(_) => (done + 2, done + 1),
            None => (history.total() + 1, done),
        };
        let mut chosen = None;
        egui::ScrollArea::vertical()
            .animated(false)
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, view| {
                ui.set_height(rows as f32 * STEP_HEIGHT);
                let area = ui.max_rect();
                let row_at = |row: usize| {
                    let top = area.top() + row as f32 * STEP_HEIGHT;
                    ERect::from_min_size(pos2(area.left(), top), vec2(area.width(), STEP_HEIGHT))
                };
                let first = (view.min.y / STEP_HEIGHT).max(0.0) as usize;
                let last = ((view.max.y / STEP_HEIGHT).max(0.0).ceil() as usize).min(rows);
                for row in first..last {
                    let name = match row.checked_sub(1) {
                        None if history.dropped() > 0 => "Oldest step kept",
                        None => self.history_start.as_str(),
                        Some(i) if i == done && pending.is_some() => pending.unwrap_or_default(),
                        Some(i) => history.label(i).unwrap_or_default(),
                    };
                    if step_row(ui, row_at(row), row, name, row.cmp(&current)) {
                        chosen = Some(row);
                    }
                }
                if self.history_row != current {
                    ui.scroll_to_rect(row_at(current), None);
                }
            });
        self.history_row = current;
        if let Some(row) = chosen.filter(|&row| row != current) {
            self.session.go_to_step(row);
        }
    }

    // ---- Status bar ------------------------------------------------------------------------

    fn status_bar(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut clicked = None;
        let icons = Rc::clone(&self.icons);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let fit = egui::Button::new("Fit").frame_when_inactive(false);
                if ui
                    .add(fit)
                    .on_hover_text("Show the whole picture")
                    .clicked()
                {
                    clicked = Some(Command::ZoomFit);
                }
                let zoom = |ui: &mut egui::Ui, icon, command| {
                    icon_button(ui, &icons, icon, (false, true), 24.0, &tip(command))
                };
                if zoom(ui, Icon::ZoomIn, Command::ZoomIn) {
                    clicked = Some(Command::ZoomIn);
                }
                let percent = format!("{:.0}%", self.view.zoom * 100.0);
                let percent = egui::Button::new(percent).frame_when_inactive(false);
                if ui.add(percent).on_hover_text("Back to 100%").clicked() {
                    clicked = Some(Command::Zoom100);
                }
                if zoom(ui, Icon::ZoomOut, Command::ZoomOut) {
                    clicked = Some(Command::ZoomOut);
                }
                ui.separator();
                let (w, h) = (self.session.doc.width(), self.session.doc.height());
                ui.weak(format!("{w} × {h} px"));
                if let Some(Outline { size: (w, h), .. }) = self.session.selection_outline() {
                    ui.separator();
                    ui.weak(format!("Selection {w} × {h}"));
                }
                if let Some((x, y)) = self.hover {
                    ui.separator();
                    ui.weak(format!("{}, {}", x.floor() as i64, y.floor() as i64));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let tool = self.tools.tool();
                    let hint = if self.session.corners().is_some() {
                        "Click the next corner. The first corner or Enter finishes, Esc cancels"
                    } else {
                        hint(tool, self.session.has_selection())
                    };
                    let text = match &self.status {
                        Some(message) => egui::RichText::new(message).color(theme::of(ui).on_text),
                        None => egui::RichText::new(format!("{} · {hint}", tool.label())),
                    };
                    ui.add(egui::Label::new(text).truncate());
                });
            });
        });
        clicked
    }
}

/// How many columns the tool strip needs to fit `height`.
fn strip_columns(height: f32) -> usize {
    let needs = |columns: usize| {
        let rows: usize = STRIP.iter().map(|g| g.len().div_ceil(columns)).sum();
        rows as f32 * (BUTTON + GAP) + (STRIP.len() - 1) as f32 * (8.0 + GAP) + 16.0
    };
    (1..=3).find(|c| needs(*c) <= height).unwrap_or(4)
}

/// Looks like a search field, opens the command list.
fn search_field(ui: &mut egui::Ui, icons: &Icons) -> bool {
    let t = theme::of(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(210.0, 28.0), Sense::click());
    let name = "Find a command";
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let line = if response.hovered() { t.dim } else { t.line };
    let line = Stroke::new(1.0_f32, line);
    ui.painter()
        .rect(rect, 6.0, t.field, line, StrokeKind::Inside);
    let middle = rect.center().y;
    icons.paint(
        ui,
        Icon::Search,
        pos2(rect.min.x + 16.0, middle),
        14.0,
        t.text,
    );
    let font = egui::TextStyle::Body.resolve(ui.style());
    let key = commands::spec_of(Command::CommandPalette)
        .and_then(|s| s.shortcut)
        .map(Shortcut::label)
        .unwrap_or_default();
    let write = |x: f32, side: Align2, text: &str| {
        ui.painter()
            .text(pos2(x, middle), side, text, font.clone(), t.dim);
    };
    write(rect.min.x + 30.0, Align2::LEFT_CENTER, name);
    write(rect.max.x - 10.0, Align2::RIGHT_CENTER, &key);
    response.clicked()
}

/// Evenly spaced colours blended across (or down) a rectangle.
fn gradient(rect: ERect, colours: &[Color32], down: bool) -> Shape {
    let mut mesh = Mesh::default();
    let last = colours.len().saturating_sub(1).max(1) as f32;
    for (i, &c) in colours.iter().enumerate() {
        let at = i as f32 / last;
        let (a, b) = if down {
            let y = rect.min.y + at * rect.height();
            (pos2(rect.min.x, y), pos2(rect.max.x, y))
        } else {
            let x = rect.min.x + at * rect.width();
            (pos2(x, rect.min.y), pos2(x, rect.max.y))
        };
        mesh.colored_vertex(a, c);
        mesh.colored_vertex(b, c);
        if i > 0 {
            let n = i as u32 * 2;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n, n + 1);
        }
    }
    mesh.into()
}

/// A layer shrunk to fit `space` (in screen pixels), on a checkerboard. Looks at a few
/// spots per pixel instead of all of them, so it stays quick for huge pictures.
fn thumbnail(raster: &Raster, space: Vec2) -> ColorImage {
    const SPOTS: usize = 3;
    let (w, h) = (raster.width() as f32, raster.height() as f32);
    let scale = (space.x / w).min(space.y / h);
    let side = |v: f32| ((v * scale).round() as usize).max(1);
    let (tw, th) = (side(w), side(h));
    let spot = |i: usize, count: usize, size: f32| {
        ((i as f32 + 0.5) / (count * SPOTS) as f32 * size) as u32
    };
    let mut pixels = Vec::with_capacity(tw * th);
    for y in 0..th {
        for x in 0..tw {
            let paper = if (x / 5 + y / 5) % 2 == 0 { 255 } else { 204 };
            let paper = Rgba::rgb(paper, paper, paper);
            let mut sum = [0_u32; 3];
            for sy in 0..SPOTS {
                for sx in 0..SPOTS {
                    let at = (spot(x * SPOTS + sx, tw, w), spot(y * SPOTS + sy, th, h));
                    let c = raster.get(at.0, at.1).unwrap_or(Rgba::TRANSPARENT);
                    let c = c.over(paper);
                    for (total, v) in sum.iter_mut().zip([c.r, c.g, c.b]) {
                        *total += u32::from(v);
                    }
                }
            }
            let [r, g, b] = sum.map(|v| (v / (SPOTS * SPOTS) as u32) as u8);
            pixels.push(Color32::from_rgb(r, g, b));
        }
    }
    ColorImage::new([tw, th], pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_codes() {
        let c = Rgba::rgb(216, 58, 52);
        assert_eq!(hex(c), "#D83A34");
        for text in ["#D83A34", "d83a34", " #d83a34 "] {
            assert_eq!(parse_hex(text), Some(c));
        }
        assert_eq!(parse_hex("#f0a"), Some(Rgba::rgb(255, 0, 170)));
        for text in ["", "#", "12345", "zzzzzz", "#1234567", "żół"] {
            assert_eq!(parse_hex(text), None);
        }
    }

    #[test]
    fn thumbnails_fit_and_show_the_layer() {
        let mut r = Raster::new(4000, 1000, Rgba::TRANSPARENT).unwrap();
        r.fill_rect(
            paintrust_core::canvas::Rect::new(0, 0, 2000, 1000),
            Rgba::rgb(255, 0, 0),
        );
        let t = thumbnail(&r, THUMB);
        assert_eq!(t.resolution(), [44, 11]);
        assert_eq!(t.pixels()[0], Color32::from_rgb(255, 0, 0));
        assert_ne!(t.pixels()[43], Color32::from_rgb(255, 0, 0));
        let tiny = thumbnail(&Raster::new(1, 5000, Rgba::BLACK).unwrap(), THUMB);
        assert_eq!(tiny.resolution(), [1, 32]);
    }

    #[test]
    fn tool_strip_always_fits() {
        assert_eq!(strip_columns(748.0), 1);
        assert!(strip_columns(300.0) <= 3);
    }
}
