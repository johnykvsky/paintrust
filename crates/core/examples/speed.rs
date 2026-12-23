//! Prints how long common actions take on a 4K picture:
//! `cargo run --release -p paintrust-core --example speed`
#![allow(clippy::unwrap_used)]

use std::time::Instant;

use paintrust_core::canvas::Rect;
use paintrust_core::color::Rgba;
use paintrust_core::commands::Command;
use paintrust_core::document::Document;
use paintrust_core::filters::Filter;
use paintrust_core::session::{Button, Mods, Session};
use paintrust_core::toolbox::{Tool, Toolbox};
use paintrust_core::transform::Handle;

/// Milliseconds for `f` plus redrawing what it changed, as the app would.
fn time(s: &mut Session, t: &mut Toolbox, f: impl FnOnce(&mut Session, &mut Toolbox)) -> f64 {
    let start = Instant::now();
    f(s, t);
    for r in s.take_dirty() {
        std::hint::black_box(s.doc.composite_rect(r));
    }
    start.elapsed().as_secs_f64() * 1000.0
}

/// Average and worst milliseconds of 100 moves along a diagonal.
fn drag(s: &mut Session, t: &mut Toolbox, label: &str) {
    let m = Mods::default();
    let down = time(s, t, |s, t| {
        s.pointer_down(t, (200.0, 200.0), Button::Primary, m);
    });
    let moves: Vec<f64> = (1..=100)
        .map(|i| {
            let p = (200.0 + i as f32 * 20.0, 200.0 + i as f32 * 12.0);
            time(s, t, |s, t| s.pointer_move(t, p, m))
        })
        .collect();
    let up = time(s, t, |s, t| s.pointer_up(t, (2200.0, 1400.0), m));
    let average = moves.iter().sum::<f64>() / moves.len() as f64;
    let worst = moves.iter().copied().fold(0.0, f64::max);
    println!(
        "{label:34} start {down:6.1}  move {average:6.2} (worst {worst:6.2})  end {up:6.1} ms"
    );
}

fn main() {
    for layers in [1, 5] {
        println!("-- 3840 x 2160, {layers} layer(s)");
        let mut s = Session::new(Document::new(3840, 2160, Rgba::WHITE).unwrap(), None);
        let mut t = Toolbox::default();
        for _ in 1..layers {
            s.run(&mut t, Command::LayerNew).unwrap();
        }
        s.take_dirty();
        t.settings.size = 30;
        drag(&mut s, &mut t, "brush");
        s.set_tool(&mut t, Tool::SelectEllipse);
        drag(&mut s, &mut t, "select oval 2000 x 1200");
        s.set_tool(&mut t, Tool::Brush);
        drag(&mut s, &mut t, "brush inside the oval");
        s.set_tool(&mut t, Tool::Move);
        drag(&mut s, &mut t, "move the oval's pixels");
        let handles = [
            (Handle::Scale(1, 1), "scale them"),
            (Handle::Rotate, "turn them"),
        ];
        for (handle, label) in handles {
            // Fully inside the picture, so all of it has to be drawn.
            let mut b = s.transform_box(&t).unwrap();
            b.centre = (1920.0, 1080.0);
            s.place_floating(&t, b).unwrap();
            let grab = (1920.0, 480.0);
            s.grab_handle(&t, handle, grab);
            let times: Vec<f64> = (1..=20)
                .map(|i| {
                    let p = (grab.0 + i as f32 * 9.0, grab.1 + i as f32 * 5.0);
                    time(&mut s, &mut t, |s, t| s.pointer_move(t, p, Mods::default()))
                })
                .collect();
            s.pointer_up(&t, (grab.0 + 180.0, grab.1 + 100.0), Mods::default());
            let average = times.iter().sum::<f64>() / times.len() as f64;
            let b = s.transform_box(&t).unwrap();
            let (size, angle) = (b.size, b.angle);
            println!("{label:34} {average:6.1} ms per move, ends {size:?} at {angle:.1}°");
        }
        s.run(&mut t, Command::Deselect).unwrap();
        t.settings.feather = 20;
        s.set_tool(&mut t, Tool::SelectEllipse);
        drag(&mut s, &mut t, "select oval, 20 px soft edge");
        s.run(&mut t, Command::Deselect).unwrap();
        t.settings.feather = 0;
        // Something busy for the wand and fill to look through.
        let raster = &mut s.doc.active_mut().unwrap().raster;
        for i in 0..20_000u32 {
            raster.fill_rect(Rect::new(i * 97 % 3840, i * 61 % 2160, 3, 3), Rgba::BLACK);
        }
        // Click between the dots, so the search covers nearly the whole picture.
        let raster = &s.doc.active().unwrap().raster;
        let empty = |x: &u32| raster.get(*x, 1).is_some_and(|c| c != Rgba::BLACK);
        let x = (0..3840).find(empty).unwrap() as f32;
        for (tool, label) in [(Tool::Wand, "magic wand"), (Tool::Fill, "fill")] {
            s.set_tool(&mut t, tool);
            let ms = time(&mut s, &mut t, |s, t| {
                s.pointer_down(t, (x, 1.0), Button::Primary, Mods::default());
            });
            println!("{label:34} {ms:6.1} ms");
        }
        let ms = time(&mut s, &mut t, |s, _| s.undo());
        println!("{:34} {ms:6.1} ms", "undo");
        for (command, label) in [
            (Command::LayerDuplicate, "duplicate layer"),
            (Command::LayerDown, "move layer down"),
            (Command::LayerMergeDown, "merge down"),
        ] {
            let ms = time(&mut s, &mut t, |s, t| {
                let _ = s.run(t, command); // the lowest layer can't always move
            });
            println!("{label:34} {ms:6.1} ms");
        }
        t.settings.size = 30;
        s.begin_adjust().unwrap();
        for f in [
            Filter::BRIGHTNESS,
            Filter::Hue {
                hue: 40,
                saturation: 20,
                lightness: 5,
            },
            Filter::BLUR,
            Filter::Blur { radius: 100 },
            Filter::SHARPEN,
            Filter::PIXELATE,
        ] {
            let times = [(); 5].map(|()| time(&mut s, &mut t, |s, _| s.preview(Some(f))));
            let ms = times.iter().sum::<f64>() / 5.0;
            println!("preview: {:25} {ms:6.1} ms", f.label());
        }
        s.cancel_adjust();
        let start = Instant::now();
        let copy = s.doc.clone();
        let cloned = start.elapsed().as_secs_f64() * 1000.0;
        let file = std::env::temp_dir().join("paintrust-speed.paintrust");
        paintrust_core::io::save_quickly(&copy, &file).unwrap();
        let total = start.elapsed().as_secs_f64() * 1000.0;
        std::fs::remove_file(&file).unwrap();
        println!("safety copy: {cloned:.1} ms pause, {total:.0} ms in the background");
    }
}
