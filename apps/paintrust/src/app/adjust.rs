//! The window for adjustments and effects, with the result shown on the picture.

use eframe::egui::{self, Align2, Sense, pos2, vec2};
use paintrust_core::filters::{self, Filter, MAX_BLOCK, MAX_RADIUS};

use super::panels::{keep_keyboard, main_or_cancel, slider};
use super::{Dialog, PaintApp};
use crate::theme;

impl PaintApp {
    pub(super) fn adjust_window(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Adjust(mut a)) = self.dialog.take() else {
            return;
        };
        if !self.session.is_adjusting() {
            return; // something else ended it
        }
        let (mut ok, mut cancel) = (false, false);
        // In a corner, so it covers little of the picture. It can be moved.
        egui::Window::new(a.filter.label())
            .pivot(Align2::RIGHT_TOP)
            .default_pos(self.view.panel.right_top() + vec2(-16.0, 16.0))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                if let Some(counts) = &a.histogram {
                    draw_histogram(ui, counts);
                    ui.add_space(4.0);
                }
                ui.spacing_mut().slider_width = 180.0;
                egui::Grid::new("adjust")
                    .num_columns(3)
                    .show(ui, |ui| sliders(ui, &mut a.filter));
                ui.add_space(4.0);
                ui.checkbox(&mut a.preview, "Preview")
                    .on_hover_text("Untick to compare with the original");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    (ok, cancel) = main_or_cancel(ui, "OK");
                    if ui.button("Reset").clicked() {
                        a.filter = a.filter.reset();
                    }
                    if let Some(counts) = &a.histogram
                        && ui
                            .button("Auto")
                            .on_hover_text("Use the full range from black to white")
                            .clicked()
                    {
                        a.filter = filters::auto_levels(counts);
                    }
                });
                keep_keyboard(ui, 1); // the first number, after its slider
            });
        if cancel {
            self.session.cancel_adjust();
        } else if ok {
            self.session.finish_adjust(a.filter);
        } else {
            let wanted = a.preview.then_some(a.filter);
            if a.shown != wanted {
                self.session.preview(wanted);
                a.shown = wanted;
                ctx.request_repaint(); // the picture was drawn before this window
            }
            self.dialog = Some(Dialog::Adjust(a));
            return;
        }
        ctx.request_repaint();
    }
}

fn sliders(ui: &mut egui::Ui, filter: &mut Filter) {
    let mut row = |label: &str, value: &mut i32, low: i32, high: i32, unit: &str| {
        slider(ui, label, value, low..=high, unit, false);
        ui.end_row();
    };
    match filter {
        Filter::Brightness {
            brightness,
            contrast,
        } => {
            row("Brightness", brightness, -100, 100, "");
            row("Contrast", contrast, -100, 100, "");
        }
        Filter::Hue {
            hue,
            saturation,
            lightness,
        } => {
            row("Hue", hue, -180, 180, "°");
            row("Saturation", saturation, -100, 100, "");
            row("Lightness", lightness, -100, 100, "");
        }
        Filter::Levels {
            black,
            white,
            middle,
        } => {
            let highest = white.saturating_sub(1);
            slider(ui, "Black", black, 0..=highest, "", false);
            ui.end_row();
            slider(ui, "Middle", middle, 0.1..=10.0, "", true);
            ui.end_row();
            let lowest = black.saturating_add(1);
            slider(ui, "White", white, lowest..=255, "", false);
            ui.end_row();
        }
        Filter::Blur { radius } => {
            slider(ui, "Radius", radius, 1..=MAX_RADIUS, " px", true);
        }
        Filter::Sharpen { amount, radius } => {
            slider(ui, "Amount", amount, 0..=500, "%", false);
            ui.end_row();
            slider(ui, "Radius", radius, 1..=20, " px", false);
        }
        Filter::Pixelate { size } => {
            slider(ui, "Block size", size, 2..=MAX_BLOCK, " px", true);
        }
    }
}

fn draw_histogram(ui: &mut egui::Ui, counts: &[u32; 256]) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width().max(256.0), 64.0), Sense::hover());
    let colours = theme::of(ui);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, colours.line);
    // Large even areas would flatten everything else, so draw square roots.
    let highest = counts.iter().copied().max().unwrap_or(0).max(1) as f32;
    for (x, &n) in counts.iter().enumerate() {
        let height = (n as f32 / highest).sqrt() * rect.height();
        let step = rect.width() / 256.0;
        let x = rect.left() + x as f32 * step;
        let bar = egui::Rect::from_min_max(
            pos2(x, rect.bottom() - height),
            pos2(x + step, rect.bottom()),
        );
        painter.rect_filled(bar, 0.0, colours.accent);
    }
}
