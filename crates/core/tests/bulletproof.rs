//! Damaged files and random use must never crash, and undo must always lead back.
//! Everything is repeatable: the "random" numbers are the same every time.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use paintrust_core::canvas::Raster;
use paintrust_core::color::Rgba;
use paintrust_core::commands::{CATALOG, Command};
use paintrust_core::document::Document;
use paintrust_core::filters::Filter;
use paintrust_core::io::{self, FileKind};
use paintrust_core::session::{Button, Mods, Session};
use paintrust_core::shapes::ShapeKind;
use paintrust_core::toolbox::{Tool, Toolbox};

struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        Self((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    /// Less than `n`.
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 8) % n as u64) as usize
    }

    fn pick<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    /// Somewhere in or around a 90 × 60 picture.
    fn point(&mut self) -> (f32, f32) {
        let mut at = |size| self.below(size) as f32 - 25.0;
        (at(140), at(110))
    }
}

#[test]
fn damaged_files_never_crash() {
    let mut doc = Document::new(40, 20, Rgba::rgb(9, 99, 200)).unwrap();
    doc.add_layer().unwrap();
    let kinds = [
        ("png", FileKind::Png),
        ("jpg", FileKind::Jpeg),
        ("webp", FileKind::Webp),
        ("gif", FileKind::Gif),
        ("bmp", FileKind::Bmp),
        ("paintrust", FileKind::Project),
    ];
    std::thread::scope(|s| {
        for (ending, kind) in kinds {
            let good = io::encode(&doc, kind).unwrap();
            s.spawn(move || {
                let name = format!("paintrust-test-{}-bad.{ending}", std::process::id());
                let path = std::env::temp_dir().join(name);
                let mut random = Random::new(good.len() as u64);
                for _ in 0..4000 {
                    let mut bytes = good.clone();
                    for _ in 0..=random.below(6) {
                        let at = random.below(bytes.len());
                        bytes[at] = random.below(256) as u8;
                    }
                    if random.one_in(4) {
                        bytes.truncate(random.below(bytes.len()));
                    }
                    std::fs::write(&path, &bytes).unwrap();
                    let _ = io::open(&path);
                    io::is_animated(&path);
                }
                std::fs::remove_file(&path).unwrap();
            });
        }
    });
}

#[test]
fn random_use_can_always_be_undone() {
    std::thread::scope(|s| {
        for part in 0..4 {
            s.spawn(move || (0..150).for_each(|i| use_randomly(part * 1000 + i)));
        }
    });
}

fn use_randomly(seed: u64) {
    let tools = [
        Tool::Brush,
        Tool::Pencil,
        Tool::Eraser,
        Tool::Spray,
        Tool::Shape,
        Tool::Fill,
        Tool::Wand,
        Tool::Move,
        Tool::SelectRect,
        Tool::SelectEllipse,
        Tool::Lasso,
        Tool::Crop,
        Tool::Picker,
    ];
    let filters = [Filter::BLUR, Filter::SHARPEN, Filter::PIXELATE, Filter::HUE];
    let mut random = Random::new(seed);
    let start = Document::new(90, 60, Rgba::WHITE).unwrap();
    let mut s = Session::new(start.clone(), None);
    let mut t = Toolbox::default();
    for _ in 0..60 {
        if random.one_in(4) {
            s.nudge(&t, random.below(41) as i32 - 20, random.below(9) as i32 - 4);
        }
        if random.one_in(12) {
            // Mid-stroke, as when Esc is pressed while the button is down.
            s.pointer_down(&mut t, random.point(), Button::Primary, Mods::default());
            s.pointer_move(&t, random.point(), Mods::default());
            let _ = s.run(&mut t, Command::CancelMove);
        }
        if random.one_in(8) {
            let _ = s.grow_selection(random.below(30) as i32 - 15);
        }
        match random.below(10) {
            0..=4 => {
                t.settings.size = 1 + random.below(25) as u32;
                t.settings.feather = random.pick(&[0, 0, 0, 5]);
                t.settings.color1 = Rgba::rgb(random.below(256) as u8, 90, 7);
                t.settings.opacity = random.pick(&[100, 100, 40]);
                t.settings.dashed = random.one_in(3);
                t.settings.lasso_corners = random.one_in(2);
                t.settings.shape = random.pick(&ShapeKind::ALL);
                let button = random.pick(&[Button::Primary, Button::Primary, Button::Secondary]);
                let mods = Mods {
                    shift: random.one_in(4),
                    ctrl: random.one_in(5),
                };
                s.set_tool(&mut t, random.pick(&tools));
                s.pointer_down(&mut t, random.point(), button, mods);
                s.pointer_move(&t, random.point(), mods);
                s.pointer_up(&t, random.point(), mods);
                if random.one_in(2) {
                    // More corners, or a drag inside the frame or selection just made.
                    for _ in 0..3 {
                        s.pointer_down(&mut t, random.point(), button, mods);
                        s.pointer_up(&t, random.point(), mods);
                    }
                    let _ = s.run(&mut t, Command::Apply);
                }
            }
            5..=7 => {
                // Some need a selection or another layer, and say so.
                let _ = s.run(&mut t, CATALOG[random.below(CATALOG.len())].command);
            }
            8 => {
                let (w, h) = (1 + random.below(120) as u32, 1 + random.below(90) as u32);
                let piece = Raster::new(w, h, Rgba::rgb(9, 200, 9)).unwrap();
                s.paste(&mut t, piece, [0.0, 0.0, 90.0, 60.0]);
            }
            _ => {
                let filter = random.pick(&filters);
                s.begin_adjust().unwrap();
                s.preview(Some(filter));
                if !random.one_in(3) {
                    s.finish_adjust(filter);
                }
            }
        }
    }
    s.settle();
    let end = s.doc.clone();
    let mut steps = 0;
    while s.can_undo() {
        s.undo();
        steps += 1;
    }
    assert!(s.doc == start, "undo didn't lead back, seed {seed}");
    for _ in 0..steps {
        s.redo();
    }
    assert!(s.doc == end, "redo didn't lead forward, seed {seed}");
}
