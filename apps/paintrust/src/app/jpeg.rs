//! The window that asks for the quality when saving as JPEG.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use eframe::egui::{self, Align2, Vec2};
use paintrust_core::io;

use super::panels::{keep_keyboard, main_or_cancel, slider};
use super::{Dialog, PaintApp, file_name};

pub(super) struct Jpeg {
    path: PathBuf,
    quality: u8,
    /// The quality last measured, and the size of the file it gives.
    measured: Option<(u8, Option<usize>)>,
    measuring: Option<Receiver<(u8, Option<usize>)>>,
}

impl Jpeg {
    pub fn new(path: PathBuf, quality: u8) -> Self {
        Self {
            path,
            quality,
            measured: None,
            measuring: None,
        }
    }

    #[cfg(test)]
    pub fn is_measured(&self) -> bool {
        self.measured.is_some()
    }

    #[cfg(test)]
    pub fn set_quality(&mut self, quality: u8) {
        self.quality = quality;
    }
}

impl PaintApp {
    pub(super) fn jpeg_window(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Jpeg(mut j)) = self.dialog.take() else {
            return;
        };
        self.measure(&mut j, ctx);
        let (mut save, mut cancel) = (false, false);
        egui::Window::new("Save as JPEG")
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(file_name(Some(&j.path)));
                ui.add_space(4.0);
                ui.spacing_mut().slider_width = 180.0;
                ui.horizontal(|ui| slider(ui, "Quality", &mut j.quality, 1..=100, "", false));
                ui.weak("Lower makes a smaller file, but blurs details");
                ui.label(match j.measured {
                    Some((_, Some(bytes))) => format!("File size: {}", size_text(bytes)),
                    _ => "File size: …".to_owned(),
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| (save, cancel) = main_or_cancel(ui, "Save"));
                keep_keyboard(ui, 1); // the number, after its slider
            });
        if save {
            self.session.jpeg_quality = Some(j.quality);
            self.store.saved.jpeg_quality = Some(j.quality);
            self.save_to(j.path);
        } else if !cancel {
            self.dialog = Some(Dialog::Jpeg(j));
        }
    }

    /// Finds out the file size in the background, one quality at a time.
    fn measure(&self, j: &mut Jpeg, ctx: &egui::Context) {
        if let Some(done) = j.measuring.as_ref().and_then(|r| r.try_recv().ok()) {
            j.measured = Some(done);
            j.measuring = None;
        }
        let quality = j.quality;
        if j.measuring.is_some() || j.measured.is_some_and(|(q, _)| q == quality) {
            return;
        }
        let (send, receive) = channel();
        let (doc, ctx) = (self.session.doc.clone(), ctx.clone());
        thread::spawn(move || {
            let size = io::encode_jpeg(&doc, quality).ok().map(|b| b.len());
            let _ = send.send((quality, size)); // the window may be closed by now
            ctx.request_repaint();
        });
        j.measuring = Some(receive);
    }
}

fn size_text(bytes: usize) -> String {
    match bytes {
        0..1_000 => format!("{bytes} bytes"),
        1_000..999_500 => format!("{:.0} KB", bytes as f64 / 1e3),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::size_text;

    #[test]
    fn sizes_read_well() {
        let texts = [999, 1_000, 84_400, 999_499, 999_500, 2_340_000].map(size_text);
        assert_eq!(
            texts,
            ["999 bytes", "1 KB", "84 KB", "999 KB", "1.0 MB", "2.3 MB"]
        );
    }
}
