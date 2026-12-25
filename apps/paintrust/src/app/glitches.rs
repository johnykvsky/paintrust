//! Small things that would annoy: every test here is about one of them.

use super::tests::{TestApp, answer, app, drag, screen, start};
use super::*;
use crate::store::tests::TempDir;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type App = Harness<'static, TestApp>;

const RED: Rgba = Rgba::rgb(216, 58, 52);

fn button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn steps(h: &App) -> usize {
    h.state().session.history().len()
}

fn sample(h: &App, x: u32, y: u32) -> Rgba {
    h.state().session.doc.sample(x, y).unwrap()
}

#[test]
fn quick_strokes_follow_every_mouse_event() {
    let mut h = app();
    h.state_mut().tools.settings.size = 20;
    let at = [(200.0, 200.0), (400.0, 500.0), (600.0, 200.0)].map(|p| screen(&h, p.0, p.1));
    h.event(egui::Event::PointerMoved(at[0]));
    h.step();
    // All of this within one frame.
    h.input_mut().events.extend([
        button(at[0], true),
        egui::Event::PointerMoved(at[1]),
        egui::Event::PointerMoved(at[2]),
        button(at[2], false),
        egui::Event::PointerMoved(at[0]),
    ]);
    h.run();
    for (x, y) in [(200, 200), (400, 498), (300, 350), (500, 350), (600, 200)] {
        assert_eq!(sample(&h, x, y), Rgba::BLACK, "{x}, {y}");
    }
    // Nothing is drawn after the button was let go.
    assert_eq!(sample(&h, 400, 200), Rgba::WHITE);
    assert_eq!(steps(&h), 1);
}

#[test]
fn clicking_a_menu_away_does_not_paint() {
    let mut h = app();
    h.get_by_label("Image").click();
    h.run();
    drag(&mut h, &[(900.0, 500.0)], Modifiers::NONE);
    h.run();
    assert_eq!(steps(&h), 0);
    drag(&mut h, &[(900.0, 500.0)], Modifiers::NONE);
    assert_eq!(steps(&h), 1);
}

#[test]
fn esc_closes_a_menu_and_keeps_the_selection() {
    let mut h = app();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_label("Image").click();
    h.run();
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.state().session.has_selection());
    assert!(h.query_by_label("Resize…").is_none());
}

#[test]
fn nothing_changes_behind_an_open_dialog() {
    let mut h = app();
    let ctx = h.ctx.clone();
    h.state_mut().run(Command::Resize, &ctx);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, egui::Key::N);
    h.run();
    h.get_by_label("New layer (Ctrl+Shift+N)").click();
    h.run();
    assert_eq!(h.state().session.doc.layers().len(), 1);
    assert!(h.state().dialog.is_some());
}

#[test]
fn esc_takes_back_an_unfinished_stroke() {
    let mut h = app();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    let clean = h.state().session.doc.clone();
    let before = steps(&h);
    let (a, b) = (screen(&h, 200.0, 200.0), screen(&h, 600.0, 400.0));
    h.event(egui::Event::PointerMoved(a));
    h.event(button(a, true));
    h.step();
    h.event(egui::Event::PointerMoved(b));
    h.step();
    assert!(h.state().session.doc != clean);
    h.key_press(egui::Key::Escape);
    h.step();
    h.event(egui::Event::PointerMoved(a));
    h.step();
    h.event(button(a, false));
    h.run();
    assert!(h.state().session.doc == clean);
    assert!(h.state().session.has_selection());
    assert_eq!(steps(&h), before);
}

#[test]
fn a_hidden_layer_is_not_painted_on_unseen() {
    let mut h = app();
    h.state_mut().session.set_layer_visible(0, false);
    let before = steps(&h);
    drag(&mut h, &[(200.0, 200.0), (300.0, 300.0)], Modifiers::NONE);
    h.run();
    assert_eq!(steps(&h), before);
    assert!(h.state().status.as_ref().unwrap().contains("hidden"));
}

#[test]
fn messages_go_away_when_work_goes_on() {
    let mut h = app();
    h.state_mut().status = Some("Saved".to_owned());
    drag(&mut h, &[(200.0, 200.0), (300.0, 300.0)], Modifiers::NONE);
    assert_eq!(h.state().status, None);
}

#[test]
fn a_name_without_type_never_overwrites_unasked() {
    let dir = TempDir::new("no-type");
    let mut h = start(dir.store(), None);
    let ctx = h.ctx.clone();
    let old = dir.0.join("cat v1.2.png");
    std::fs::write(&old, b"precious").unwrap();
    let place = |name: &str| {
        let path = dir.0.join(name);
        ask::scripted::PLACES.with_borrow_mut(|p| p.push_back(path));
    };
    place("cat v1.2");
    answer(&[("already exists", MessageDialogResult::Cancel)]);
    h.state_mut().run(Command::SaveAs, &ctx);
    assert_eq!(std::fs::read(&old).unwrap(), b"precious");
    place("dog v1.2");
    h.state_mut().run(Command::SaveAs, &ctx);
    assert!(dir.0.join("dog v1.2.png").exists());
}

#[test]
fn undoing_back_to_the_saved_picture_leaves_nothing_to_save() {
    let dir = TempDir::new("undo-saved");
    let mut h = start(dir.store(), None);
    let line = [(200.0, 200.0), (300.0, 300.0)];
    drag(&mut h, &line, Modifiers::NONE);
    assert!(h.state().session.is_modified());
    h.state_mut().session.undo();
    assert!(!h.state().session.is_modified());
    h.state_mut().session.redo();
    assert!(h.state().session.is_modified());
    let file = dir.0.join("a.png");
    assert!(h.state_mut().save_to(file));
    assert!(!h.state().session.is_modified());
    h.state_mut().session.undo();
    assert!(h.state().session.is_modified());
    h.state_mut().session.redo();
    assert!(!h.state().session.is_modified());
    // The same number of steps isn't the same picture.
    h.state_mut().session.undo();
    drag(&mut h, &[(500.0, 200.0), (300.0, 300.0)], Modifiers::NONE);
    assert!(h.state().session.is_modified());
}

#[test]
fn the_picture_cannot_be_lost_out_of_view() {
    let mut h = app();
    let middle = h.state().view.panel.center();
    h.event(egui::Event::PointerMoved(middle));
    for _ in 0..200 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(-300.0, -300.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        });
        h.step();
    }
    let v = &h.state().view;
    let size = vec2(1280.0, 720.0) * v.zoom;
    let picture = ERect::from_min_size(v.panel.min + v.offset, size);
    assert!(picture.intersect(v.panel).is_positive(), "{picture:?}");
}

#[test]
fn moving_the_whole_layer_leaves_no_selection_behind() {
    let mut h = app();
    h.state_mut().tools.settings.size = 40;
    drag(&mut h, &[(200.0, 200.0), (300.0, 300.0)], Modifiers::NONE);
    h.key_press(egui::Key::V);
    h.run();
    drag(&mut h, &[(600.0, 400.0)], Modifiers::NONE); // only a click
    h.run();
    assert_eq!(steps(&h), 1);
    assert!(!h.state().session.has_selection());
    drag(&mut h, &[(200.0, 200.0), (500.0, 200.0)], Modifiers::NONE);
    h.key_press(egui::Key::B);
    h.run();
    assert_eq!(steps(&h), 2);
    assert_eq!(sample(&h, 550, 250), Rgba::BLACK);
    // The strip that became empty can be painted.
    drag(&mut h, &[(100.0, 600.0), (150.0, 600.0)], Modifiers::NONE);
    assert_eq!(sample(&h, 120, 600), Rgba::BLACK);
}

#[test]
fn panning_shows_a_hand_with_every_tool() {
    let mut h = app();
    let at = screen(&h, 400.0, 300.0);
    h.event(egui::Event::PointerMoved(at));
    h.step();
    h.key_down(egui::Key::Space);
    h.step();
    h.step();
    let icon = h.output().platform_output.cursor_icon;
    assert_eq!(icon, CursorIcon::Grab);
}

#[test]
fn a_typed_number_counts_when_enter_closes_the_window() {
    let mut h = app();
    let ctx = h.ctx.clone();
    h.state_mut().run(Command::Resize, &ctx);
    h.run();
    h.get_all_by_value("1280").next().unwrap().click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.event(egui::Event::Text("640".to_owned()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(h.state().dialog.is_none());
    let doc = &h.state().session.doc;
    assert_eq!((doc.width(), doc.height()), (640, 360));
}

#[test]
fn a_typed_slider_value_counts_when_enter_closes_the_window() {
    let mut h = app();
    drag(&mut h, &[(200.0, 200.0), (300.0, 300.0)], Modifiers::NONE);
    let ctx = h.ctx.clone();
    h.state_mut().run(Command::Brightness, &ctx);
    h.run();
    let spots: Vec<_> = h
        .get_all_by_role(egui::Role::SpinButton)
        .map(|n| n.rect())
        .collect();
    let v = h.state().view.panel;
    let spot = spots
        .iter()
        .find(|r| v.contains(r.center()))
        .unwrap()
        .center();
    for pressed in [true, false] {
        h.event(egui::Event::PointerMoved(spot));
        h.event(button(spot, pressed));
        h.step();
    }
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.event(egui::Event::Text("-100".to_owned()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(h.state().dialog.is_none());
    assert_eq!(steps(&h), 2);
    assert!(sample(&h, 900, 600).r < 200);
}

#[test]
fn picking_from_an_empty_spot_keeps_a_colour_that_paints() {
    let mut h = app();
    let mut doc = Document::new(400, 300, Rgba::TRANSPARENT).unwrap();
    doc.layer_mut(0)
        .unwrap()
        .raster
        .set(5, 5, RED.with_alpha(90));
    h.state_mut().show_picture(Session::new(doc, None));
    h.state_mut().tools.settings.color1 = RED;
    h.run();
    for at in [(100.5, 100.5), (5.5, 5.5)] {
        h.key_press(egui::Key::I);
        h.run();
        drag(&mut h, &[at], Modifiers::NONE);
        assert_eq!(h.state().tools.settings.color1, RED);
    }
}

#[test]
fn a_held_spray_keeps_spraying() {
    let mut h = app();
    h.key_press(egui::Key::A);
    h.step();
    h.state_mut().tools.settings.size = 30;
    let at = screen(&h, 400.0, 300.0);
    h.event(egui::Event::PointerMoved(at));
    h.event(button(at, true));
    h.step();
    let dots = |h: &App| {
        let doc = &h.state().session.doc;
        let raster = &doc.layer(0).unwrap().raster;
        raster
            .pixels()
            .iter()
            .filter(|p| **p == Rgba::BLACK)
            .count()
    };
    let first = dots(&h);
    for _ in 0..60 {
        h.step();
    }
    assert!(dots(&h) > first * 5, "{first} {}", dots(&h));
    h.event(button(at, false));
    h.run();
    assert_eq!(steps(&h), 1);
}

#[test]
fn arrow_keys_reach_the_picture() {
    let mut h = app();
    h.key_press(egui::Key::S);
    h.run();
    drag(&mut h, &[(200.0, 100.0), (600.0, 400.0)], Modifiers::NONE);
    let origin = |h: &App| h.state().session.selection_outline().unwrap().origin;
    assert_eq!(origin(&h), (200, 100));
    h.key_press(egui::Key::ArrowRight);
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::ArrowDown);
    h.run();
    assert_eq!(origin(&h), (201, 110));
    assert_eq!(steps(&h), 2);
}

#[test]
fn save_as_suggests_the_type_the_picture_has() {
    let dir = TempDir::new("suggest");
    let file = dir.0.join("photo.jpg");
    io::save(&Document::new(40, 30, Rgba::WHITE).unwrap(), &file).unwrap();
    let mut h = start(dir.store(), Some(file));
    let ctx = h.ctx.clone();
    let suggested = || ask::scripted::SUGGESTED.with_borrow(Clone::clone);
    h.state_mut().run(Command::SaveAs, &ctx);
    assert_eq!(suggested(), "photo.jpg");
    assert_eq!(h.state().usual_folder().as_deref(), Some(dir.0.as_path()));
    h.state_mut().run(Command::LayerNew, &ctx);
    h.state_mut().run(Command::SaveAs, &ctx);
    assert_eq!(suggested(), "photo.paintrust");
}

/// Clicks, drags, types and runs commands at random, then undoes everything. Leaves out
/// what opens windows of the system or touches files and the clipboard.
fn use_the_window_randomly(seed: u64, rounds: usize) {
    use egui::Key as K;
    const KEYS: [egui::Key; 30] = [
        K::A,
        K::B,
        K::E,
        K::F,
        K::H,
        K::I,
        K::L,
        K::O,
        K::P,
        K::Q,
        K::R,
        K::S,
        K::T,
        K::U,
        K::V,
        K::W,
        K::X,
        K::Enter,
        K::Escape,
        K::Delete,
        K::ArrowLeft,
        K::ArrowRight,
        K::ArrowUp,
        K::ArrowDown,
        K::Space,
        K::Tab,
        K::Num5,
        K::Backspace,
        K::Enter,
        K::Escape,
    ];
    const WITH_CTRL: [egui::Key; 9] = [
        K::A,
        K::Z,
        K::Z,
        K::Y,
        K::I,
        K::J,
        K::G,
        K::PageUp,
        K::PageDown,
    ];
    let mut state = (seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut below = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        ((state >> 8) % n as u64) as usize
    };
    let commands: Vec<Command> = CATALOG
        .iter()
        .map(|s| s.command)
        .filter(|c| {
            !matches!(
                c,
                Command::New
                    | Command::Open
                    | Command::Save
                    | Command::SaveAs
                    | Command::Recover
                    | Command::Exit
                    | Command::Cut
                    | Command::Copy
                    | Command::Paste
                    | Command::FullScreen
                    | Command::About
            )
        })
        .collect();
    let mut h = app();
    let ctx = h.ctx.clone();
    ask::scripted::CALM.set(true);
    let clean = Document::new(160, 100, Rgba::WHITE).unwrap();
    h.state_mut()
        .show_picture(Session::new(clean.clone(), None));
    h.run_steps(2);
    for _ in 0..rounds {
        // Mostly on the picture, sometimes on the panels, never on the menu bar.
        let mut spot = |on_picture: bool| {
            if on_picture {
                pos2(48.0 + below(1060) as f32, 84.0 + below(740) as f32)
            } else {
                pos2(below(1360) as f32, 44.0 + below(810) as f32)
            }
        };
        let (a, b, c) = (spot(true), spot(true), spot(false));
        let modifiers = [
            Modifiers::NONE,
            Modifiers::NONE,
            Modifiers::SHIFT,
            Modifiers::COMMAND,
        ][below(4)];
        match below(12) {
            0..=4 => {
                let right = below(4) == 0;
                let press = |pos, pressed| egui::Event::PointerButton {
                    pos,
                    button: if right {
                        egui::PointerButton::Secondary
                    } else {
                        egui::PointerButton::Primary
                    },
                    pressed,
                    modifiers,
                };
                h.event(egui::Event::ModifiersChanged(modifiers));
                h.event(egui::Event::PointerMoved(a));
                h.event(press(a, true));
                h.step();
                h.event(egui::Event::PointerMoved(b));
                h.step();
                if below(5) == 0 {
                    // Something else while the button is down.
                    h.key_press(KEYS[below(KEYS.len())]);
                    h.step();
                }
                h.event(press(b, false));
                h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
            }
            5..=6 => {
                h.event(egui::Event::PointerMoved(c));
                h.event(button(c, true));
                h.event(button(c, false));
            }
            7..=8 => h.key_press(KEYS[below(KEYS.len())]),
            9 => h.key_press_modifiers(Modifiers::COMMAND, WITH_CTRL[below(WITH_CTRL.len())]),
            10 => {
                let command = commands[below(commands.len())];
                let app = h.state_mut();
                if app.allowed(command) {
                    app.run(command, &ctx);
                }
            }
            _ => h.event(egui::Event::Text("Hi 7".to_owned())),
        }
        h.step();
        let app = h.state();
        assert!(app.view.zoom.is_finite() && app.view.offset.x.is_finite());
    }
    // Close what's open, let everything go, and go all the way back.
    h.key_press(K::Escape);
    h.run_steps(3);
    let app = h.state_mut();
    app.dialog = None;
    app.session.settle();
    let end = app.session.doc.clone();
    let mut count = 0;
    while app.session.can_undo() {
        app.session.undo();
        count += 1;
    }
    assert!(
        app.session.doc == clean,
        "undo didn't lead back, seed {seed}"
    );
    assert!(!app.session.is_modified(), "seed {seed}");
    for _ in 0..count {
        app.session.redo();
    }
    assert!(
        app.session.doc == end,
        "redo didn't lead forward, seed {seed}"
    );
}

#[test]
fn random_use_of_the_window_a() {
    use_the_window_randomly(1, 400);
}

#[test]
fn random_use_of_the_window_b() {
    use_the_window_randomly(2, 400);
}

/// More of the same, for longer: PAINTRUST_SEEDS=100..140
#[test]
fn random_use_of_the_window_on_request() {
    let Ok(range) = std::env::var("PAINTRUST_SEEDS") else {
        return;
    };
    let (from, to) = range.split_once("..").unwrap();
    for seed in from.parse().unwrap()..to.parse().unwrap() {
        println!("seed {seed}");
        use_the_window_randomly(seed, 400);
    }
}

#[test]
fn how_a_filled_smooth_outline_looks() {
    let mut h = app();
    let settings = &mut h.state_mut().tools.settings;
    settings.shape = paintrust_core::shapes::ShapeKind::Ellipse;
    settings.size = 6;
    h.key_press(egui::Key::U);
    h.run();
    drag(&mut h, &[(300.0, 200.0), (380.0, 260.0)], Modifiers::NONE);
    h.key_press(egui::Key::F);
    h.state_mut().tools.settings.color1 = RED;
    h.run();
    drag(&mut h, &[(340.0, 230.0)], Modifiers::NONE);
    h.key_press(egui::Key::E);
    h.run();
    h.state_mut().view.zoom = 8.0;
    h.state_mut().view.fit = false;
    h.state_mut().view.offset = vec2(-2300.0, -1500.0);
    h.run();
    super::tests::shot(&mut h, "fill-edge.png");
    assert_eq!(steps(&h), 2);
}

#[test]
fn the_title_bar_names_the_picture_and_the_version() {
    let mut h = app();
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        h.state().window_title,
        format!("Untitled - Paintrust {version}")
    );
    drag(&mut h, &[(200.0, 200.0), (300.0, 300.0)], Modifiers::NONE);
    h.run();
    assert_eq!(
        h.state().window_title,
        format!("*Untitled - Paintrust {version}")
    );
}

/// Tabs to the button or box called `label` in the open window and presses Enter.
fn enter_on(h: &mut App, label: &str) {
    h.get_by_label(label).focus();
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
}

#[test]
fn enter_presses_the_button_that_tab_led_to() {
    let size = |h: &App| h.state().session.doc.width();
    for command in [Command::New, Command::Resize, Command::CanvasSize] {
        let mut h = app();
        let ctx = h.ctx.clone();
        for (label, width) in [("Cancel", 1280), ("OK", 300)] {
            h.state_mut().run(command, &ctx);
            h.run();
            if let Some(
                Dialog::New { w, .. } | Dialog::Resize { w, .. } | Dialog::CanvasSize { w, .. },
            ) = h.state_mut().dialog.as_mut()
            {
                *w = 300;
            }
            h.run();
            if command == Command::New {
                // A box is ticked, and the window stays.
                enter_on(&mut h, "Transparent background");
                assert!(h.state().dialog.is_some());
            }
            enter_on(&mut h, label);
            assert!(h.state().dialog.is_none());
            assert_eq!(size(&h), width, "{command:?} {label}");
        }
    }
}

#[test]
fn enter_on_cancel_changes_and_writes_nothing() {
    let dir = TempDir::new("enter-cancel");
    let mut h = start(dir.store(), None);
    let ctx = h.ctx.clone();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    let before = steps(&h);
    for command in [Command::GrowSelection, Command::Pixelate, Command::Levels] {
        h.state_mut().run(command, &ctx);
        h.run();
        if command == Command::Levels {
            enter_on(&mut h, "Reset");
            assert!(h.state().dialog.is_some());
        }
        enter_on(&mut h, "Cancel");
        assert!(h.state().dialog.is_none());
        assert_eq!(steps(&h), before, "{command:?}");
    }
    let file = dir.0.join("a.jpg");
    for (label, written) in [("Cancel", false), ("Save", true)] {
        let ask = jpeg::Jpeg::new(file.clone(), 90);
        h.state_mut().dialog = Some(Dialog::Jpeg(ask));
        h.run_steps(3);
        enter_on(&mut h, label);
        assert!(h.state().dialog.is_none());
        assert_eq!(file.exists(), written);
    }
}

#[test]
fn enter_works_after_opening_a_window_by_keyboard() {
    let mut h = app();
    enter_on(&mut h, "New (Ctrl+N)");
    assert!(h.state().dialog.is_some());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().dialog.is_none());
}

#[test]
fn enter_opens_the_first_recovered_picture() {
    let dir = TempDir::new("enter-recover");
    let mut h = start(dir.store(), None);
    drag(&mut h, &[(50.0, 50.0), (300.0, 200.0)], Modifiers::NONE);
    let painted = h.state().session.doc.clone();
    super::tests::wait_for(&mut h, 4.0, |a| !a.recovery.is_busy());
    drop(h); // no normal exit

    let mut h = start(dir.store(), None);
    h.run();
    enter_on(&mut h, "Later");
    assert!(h.state().dialog.is_none());
    assert!(h.state().session.doc != painted);
    assert_eq!(h.state().recovery.leftovers().len(), 1);
    drop(h);

    let mut h = start(dir.store(), None);
    h.run();
    super::tests::shot(&mut h, "enter-recover.png");
    assert!(h.get_by_label("Open").is_focused());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().dialog.is_none());
    assert!(h.state().session.doc == painted);
}

#[test]
fn how_the_main_button_looks() {
    let mut h = app();
    let ctx = h.ctx.clone();
    h.state_mut().run(Command::New, &ctx);
    h.run();
    super::tests::shot(&mut h, "enter-new.png");
}

fn type_in(h: &mut App, text: &str) {
    h.event(egui::Event::Text(text.to_owned()));
    h.run_steps(3);
}

fn press(h: &mut App, key: egui::Key) {
    h.key_press(key);
    h.run_steps(3);
}

/// The layer and the id of what has the keyboard.
fn keyboard(h: &App) -> Option<(egui::LayerId, egui::Id)> {
    let id = h.ctx.memory(|m| m.focused())?;
    Some((h.ctx.read_response(id)?.layer_id, id))
}

#[test]
fn a_size_can_be_typed_right_away() {
    for (command, by_tab) in [
        (Command::New, (800, 600)),
        (Command::CanvasSize, (800, 600)),
        (Command::Resize, (1067, 600)), // keeps the proportions
    ] {
        let mut h = app();
        let ctx = h.ctx.clone();
        h.state_mut().run(command, &ctx);
        h.run_steps(4);
        type_in(&mut h, "800");
        press(&mut h, egui::Key::Tab);
        type_in(&mut h, "600");
        press(&mut h, egui::Key::Enter);
        assert!(h.state().dialog.is_none());
        let doc = &h.state().session.doc;
        assert_eq!((doc.width(), doc.height()), by_tab, "{command:?}");
    }
}

#[test]
fn numbers_can_be_typed_right_away_in_the_other_windows() {
    let dir = TempDir::new("type-away");
    let mut h = start(dir.store(), None);
    let ctx = h.ctx.clone();
    drag(&mut h, &[(200.0, 200.0), (300.0, 300.0)], Modifiers::NONE);
    h.state_mut().run(Command::Brightness, &ctx);
    h.run_steps(4);
    type_in(&mut h, "-100");
    press(&mut h, egui::Key::Enter);
    assert!(sample(&h, 900, 600).r < 200);

    h.key_press(egui::Key::S);
    h.run();
    drag(&mut h, &[(200.0, 100.0), (600.0, 400.0)], Modifiers::NONE);
    h.state_mut().run(Command::GrowSelection, &ctx);
    h.run_steps(4);
    type_in(&mut h, "30");
    press(&mut h, egui::Key::Enter);
    let origin = h.state().session.selection_outline().unwrap().origin;
    assert_eq!(origin, (170, 70));

    let file = dir.0.join("a.jpg");
    h.state_mut().dialog = Some(Dialog::Jpeg(jpeg::Jpeg::new(file.clone(), 90)));
    h.run_steps(4);
    type_in(&mut h, "35");
    press(&mut h, egui::Key::Enter);
    assert_eq!(h.state().session.jpeg_quality, Some(35));
    assert!(file.exists());
}

#[test]
fn tab_stays_in_the_open_window() {
    let dir = TempDir::new("tab-inside");
    for command in [
        Some(Command::New),
        Some(Command::Resize),
        Some(Command::GrowSelection),
        Some(Command::Levels),
        Some(Command::CommandPalette),
        None, // saving as JPEG
    ] {
        let mut h = app();
        let ctx = h.ctx.clone();
        h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
        h.run();
        if let Some(command) = command {
            h.state_mut().run(command, &ctx);
        } else {
            let ask = jpeg::Jpeg::new(dir.0.join("a.jpg"), 90);
            h.state_mut().dialog = Some(Dialog::Jpeg(ask));
        }
        h.run_steps(4);
        let first = keyboard(&h).unwrap();
        assert_eq!(first.0.order, egui::Order::Middle, "{command:?}");
        let mut seen = vec![first];
        loop {
            press(&mut h, egui::Key::Tab);
            let now = keyboard(&h).unwrap();
            assert_eq!(now.0, first.0, "{command:?}");
            if now == first {
                break;
            }
            assert!(!seen.contains(&now) && seen.len() < 50, "{command:?}");
            seen.push(now);
        }
        assert!(seen.len() >= 4, "{command:?} {}", seen.len());
        // And the same way back.
        for expected in seen.iter().rev() {
            h.key_press_modifiers(Modifiers::SHIFT, egui::Key::Tab);
            h.run_steps(3);
            assert_eq!(keyboard(&h), Some(*expected), "{command:?}");
        }
        // Arrow keys don't lead out either, and Esc still closes the window.
        for key in [egui::Key::ArrowUp, egui::Key::ArrowLeft] {
            press(&mut h, key);
            assert_eq!(keyboard(&h).unwrap().0, first.0);
        }
        press(&mut h, egui::Key::Escape);
        assert!(h.state().dialog.is_none());
        assert_eq!(keyboard(&h), None);
        // Tool keys work again.
        press(&mut h, egui::Key::E);
        assert_eq!(h.state().tools.tool(), Tool::Eraser);
    }
}

#[test]
fn the_picture_can_be_zoomed_and_moved_while_adjusting() {
    let mut h = app();
    let ctx = h.ctx.clone();
    h.state_mut().run(Command::Pixelate, &ctx);
    h.run_steps(4);
    let (zoom, offset) = (h.state().view.zoom, h.state().view.offset);
    h.event(egui::Event::PointerMoved(screen(&h, 300.0, 400.0)));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -60.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    });
    h.run_steps(10);
    assert!(h.state().view.offset != offset);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::PageUp);
    h.run_steps(3);
    assert!(h.state().view.zoom > zoom);
    assert!(h.state().dialog.is_some());
}

#[test]
fn how_the_keyboard_focus_looks() {
    let mut h = app();
    let ctx = h.ctx.clone();
    h.state_mut().run(Command::Resize, &ctx);
    h.run_steps(5);
    super::tests::shot(&mut h, "focus-number.png");
    for _ in 0..3 {
        press(&mut h, egui::Key::Tab);
    }
    super::tests::shot(&mut h, "focus-button.png");
    press(&mut h, egui::Key::Tab);
    super::tests::shot(&mut h, "focus-cancel.png");
}
