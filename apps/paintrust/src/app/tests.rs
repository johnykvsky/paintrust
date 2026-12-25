use super::*;
use eframe::App as _;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use std::cell::RefCell;
use std::rc::Rc;

use crate::store::tests::TempDir;

/// An app that neither reads nor writes any files of its own.
pub(super) fn app() -> Harness<'static, TestApp> {
    start(Store::open(None, None), None)
}

/// The app in a test window. It is there from the first frame on.
///
/// `build_eframe` of `egui_kittest` would do the same, but it turns accesskit on, and that brings in zbus 5.
pub(super) struct TestApp(Option<PaintApp>);

impl std::ops::Deref for TestApp {
    type Target = PaintApp;
    fn deref(&self) -> &PaintApp {
        self.0.as_ref().unwrap()
    }
}

impl std::ops::DerefMut for TestApp {
    fn deref_mut(&mut self) -> &mut PaintApp {
        self.0.as_mut().unwrap()
    }
}

pub(super) fn start(store: Store, file: Option<PathBuf>) -> Harness<'static, TestApp> {
    let made = Rc::new(RefCell::new(None));
    let new = made.clone();
    let mut frame = eframe::Frame::_new_kittest();
    let mut h = Harness::builder()
        .with_size(vec2(1360.0, 860.0))
        .with_step_dt(1.0 / 60.0) // quick enough for double clicks
        .with_context_setup(move |ctx| {
            let cc = eframe::CreationContext::_new_kittest(ctx.clone());
            *new.borrow_mut() = Some(PaintApp::new(&cc, store, file));
        })
        .build_ui_state(
            move |ui, app: &mut TestApp| {
                let app = app.0.get_or_insert_with(|| made.take().unwrap());
                app.logic(ui, &mut frame);
                // The whole window, as in the real one: `ui` has a margin.
                let window = egui::UiBuilder::new().max_rect(ui.ctx().viewport_rect());
                let mut root = egui::Ui::new(ui.ctx().clone(), egui::Id::unique("window"), window);
                app.ui(&mut root, &mut frame);
            },
            TestApp(None),
        );
    h.run();
    h
}

/// Where a picture position is on screen.
pub(super) fn screen(h: &Harness<'_, TestApp>, x: f32, y: f32) -> Pos2 {
    let v = &h.state().view;
    v.panel.min + v.offset + vec2(x, y) * v.zoom
}

pub(super) fn drag(h: &mut Harness<'_, TestApp>, points: &[(f32, f32)], modifiers: Modifiers) {
    let at: Vec<Pos2> = points.iter().map(|p| screen(h, p.0, p.1)).collect();
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
    };
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::PointerMoved(at[0]));
    h.step();
    h.event(button(at[0], true));
    h.step();
    for &p in &at {
        h.event(egui::Event::PointerMoved(p));
        h.step();
    }
    h.event(button(at[at.len() - 1], false));
    h.step();
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.step();
}

/// With PAINTRUST_SHOTS=folder, saves what the window looks like.
pub(super) fn shot(h: &mut Harness<'_, TestApp>, name: &str) {
    if let Some(dir) = std::env::var_os("PAINTRUST_SHOTS") {
        let image = h.render().unwrap();
        image.save(Path::new(&dir).join(name)).unwrap();
    }
}

#[test]
fn lasso_brush_and_move_through_the_window() {
    let mut h = app();
    h.key_press(egui::Key::Q);
    h.step();
    assert_eq!(h.state().tools.tool(), Tool::Lasso);
    let ring: Vec<(f32, f32)> = (0..40)
        .map(|i| {
            let a = std::f32::consts::TAU * i as f32 / 40.0;
            (500.0 + 220.0 * a.cos(), 350.0 + 160.0 * a.sin())
        })
        .collect();
    drag(&mut h, &ring, Modifiers::NONE);
    assert!(h.state().session.has_selection());
    // Ctrl cuts a corner out.
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    h.key_press(egui::Key::S);
    h.step();
    drag(&mut h, &[(500.0, 350.0), (760.0, 560.0)], ctrl);
    shot(&mut h, "select.png");

    h.key_press(egui::Key::B);
    h.step();
    h.state_mut().tools.settings.size = 60;
    h.state_mut().tools.settings.color1 = Rgba::rgb(216, 58, 52);
    drag(&mut h, &[(100.0, 300.0), (1100.0, 420.0)], Modifiers::NONE);
    let doc = &h.state().session.doc;
    assert_eq!(doc.sample(400, 336), Some(Rgba::rgb(216, 58, 52)));
    assert_eq!(doc.sample(150, 306), Some(Rgba::WHITE)); // outside
    assert_eq!(doc.sample(600, 370), Some(Rgba::WHITE)); // cut out
    shot(&mut h, "brush.png");

    h.key_press(egui::Key::V);
    h.step();
    drag(&mut h, &[(400.0, 336.0), (800.0, 436.0)], Modifiers::NONE);
    let doc = &h.state().session.doc;
    assert_eq!(doc.sample(800, 436), Some(Rgba::rgb(216, 58, 52)));
    shot(&mut h, "move.png");
}

#[test]
fn paste_enlarge_scale_and_turn_through_the_window() {
    let mut h = app();
    let (red, blue) = (Rgba::rgb(216, 58, 52), Rgba::rgb(40, 90, 200));
    let mut piece = Raster::new(1600, 400, red).unwrap();
    piece.fill_rect(Rect::new(0, 0, 200, 400), blue);
    let app = &mut **h.state_mut();
    app.session.paste(&mut app.tools, piece, [0.0; 4]);
    h.run();
    shot(&mut h, "paste.png");
    h.get_by_label("Enlarge canvas to fit").click();
    h.run();
    assert_eq!(h.state().session.doc.width(), 1600);
    assert!(h.query_by_label("Enlarge canvas to fit").is_none());

    // Drag the bottom-right handle to half the size.
    let b = h.state().session.transform_box(&h.state().tools).unwrap();
    let (x, y) = b.point(1.0, 1.0);
    let (from, to) = ((x as f32, y as f32), (x as f32 - 800.0, y as f32 - 200.0));
    drag(&mut h, &[from, to], Modifiers::NONE);
    let b = h.state().session.transform_box(&h.state().tools).unwrap();
    assert_eq!(b.size, (800, 200));

    // Turn it with Shift, from the handle above to the right.
    let app = h.state();
    let v = &app.view;
    let list = handle_positions(&b, v.panel, &|x, y| screen(&h, x, y));
    let turn = list.last().unwrap().1 - v.panel.min.to_vec2() - v.offset;
    let from = (turn.x / v.zoom, turn.y / v.zoom);
    let to = (b.centre.0 as f32 + 300.0, b.centre.1 as f32 - 290.0);
    drag(&mut h, &[from, to], Modifiers::SHIFT);
    let b = h.state().session.transform_box(&h.state().tools).unwrap();
    assert_eq!((b.angle, b.size), (45.0, (800, 200)));
    shot(&mut h, "turn.png");

    h.key_press(egui::Key::Enter);
    h.run();
    assert!(!h.state().session.is_floating());
    let p = b.point(-0.9, 0.0);
    let doc = &h.state().session.doc;
    assert_eq!(doc.sample(p.0 as u32, p.1 as u32), Some(blue));

    // Esc takes back a move that isn't put down.
    let before = doc.clone();
    drag(&mut h, &[(600.0, 300.0), (700.0, 350.0)], Modifiers::NONE);
    assert!(h.state().session.doc != before);
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.state().session.doc == before);
    assert!(h.state().session.has_selection());
}

fn type_text(h: &mut Harness<'_, TestApp>, text: &str) {
    h.event(egui::Event::Text(text.to_owned()));
    h.run();
}

#[test]
fn text_is_typed_restyled_and_dragged_live() {
    let mut h = app();
    let clean = h.state().session.doc.clone();
    h.key_press(egui::Key::T);
    h.run();
    drag(&mut h, &[(200.0, 200.0)], Modifiers::NONE);
    h.run();
    h.state_mut().tools.settings.text_size = 90.0;
    type_text(&mut h, "Zażółć gęślą");
    let typed = h.state().session.doc.clone();
    assert!(typed != clean);
    h.get_by_label("Bold").click();
    h.run();
    h.get_by_label("Italic").click();
    h.run();
    assert!(h.state().session.doc != typed);
    // Focus went back to the box, so typing goes on.
    type_text(&mut h, " jaźń");
    assert_eq!(
        h.state().text_box.as_ref().unwrap().content,
        "Zażółć gęślą jaźń"
    );
    drag(&mut h, &[(260.0, 250.0), (360.0, 350.0)], Modifiers::NONE);
    h.run();
    assert_eq!(h.state().text_box.as_ref().unwrap().at, (300.0, 300.0));
    shot(&mut h, "text.png");
    // Letters go to the text, not to tools; clicking elsewhere puts it down.
    assert_eq!(h.state().tools.tool(), Tool::Text);
    drag(&mut h, &[(100.0, 650.0)], Modifiers::NONE);
    h.run();
    assert!(h.state().text_box.is_none());
    assert_eq!(h.state().session.history().len(), 1);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert!(h.state().session.doc == clean);

    // Esc takes text back.
    drag(&mut h, &[(200.0, 200.0)], Modifiers::NONE);
    h.run();
    type_text(&mut h, "oops");
    assert!(h.state().session.doc != clean);
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.state().session.doc == clean);
    assert!(h.state().text_box.is_none());
}

#[test]
fn font_list_searches_and_previews() {
    let mut h = app();
    h.key_press(egui::Key::T);
    h.run();
    let families = h.state().fonts.as_ref().unwrap().families().to_vec();
    let Some(pick) = families.iter().find(|f| f.contains("Mono")).cloned() else {
        return; // no such font here
    };
    drag(&mut h, &[(200.0, 200.0)], Modifiers::NONE);
    h.run();
    type_text(&mut h, "Preview");
    let before = h.state().session.doc.clone();
    let current = h.state().fonts.as_ref().unwrap().resolve("").to_owned();
    h.get_by_value(&current).click();
    h.run();
    type_text(&mut h, &pick);
    h.get_by_label(&pick).hover();
    h.run();
    assert!(h.state().session.doc != before); // shown while only hovering
    shot(&mut h, "fonts.png");
    h.get_by_label(&pick).click();
    h.run();
    assert_eq!(h.state().tools.settings.font, pick);
    assert_eq!(h.state().text_box.as_ref().unwrap().content, "Preview");
}

#[test]
fn dragging_opacity_is_one_undo_step() {
    let mut h = app();
    let v = h.state().view.panel;
    let bar = h
        .get_all_by_role_and_label(egui::Role::Slider, "Opacity")
        .map(|bar| bar.rect())
        .find(|bar| bar.min.x > v.max.x) // not the brush's
        .unwrap();
    assert!(bar.min.x > v.max.x);
    let at = |part: f32| pos2(bar.min.x + part * bar.width(), bar.center().y);
    for (event, pos) in [
        (Some(true), at(0.9)),
        (None, at(0.6)),
        (None, at(0.4)),
        (Some(false), at(0.4)),
    ] {
        h.event(egui::Event::PointerMoved(pos));
        if let Some(pressed) = event {
            h.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        h.step();
    }
    h.run();
    let faded = h.state().session.doc.layer(0).unwrap().opacity;
    assert!(faded > 0.1 && faded < 0.8, "{faded}");
    assert_eq!(h.state().session.history().len(), 1);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert_eq!(h.state().session.doc.layer(0).unwrap().opacity, 1.0);
}

#[test]
fn crop_button_frames_and_crops() {
    let mut h = app();
    let button = "Crop (Ctrl+Shift+X)";
    h.get_by_label(button).click();
    h.run();
    assert_eq!(h.state().tools.tool(), Tool::Crop);
    drag(&mut h, &[(200.0, 100.0), (900.0, 500.0)], Modifiers::NONE);
    // The right edge, by its handle.
    drag(&mut h, &[(900.0, 300.0), (1000.0, 300.0)], Modifiers::NONE);
    h.run();
    let size = |h: &Harness<'_, TestApp>| h.state().session.crop_box().map(|b| b.size);
    assert_eq!(size(&h), Some((800, 400)));
    shot(&mut h, "crop.png");
    h.key_press(egui::Key::Enter);
    h.run();
    let doc = &h.state().session.doc;
    assert_eq!((doc.width(), doc.height()), (800, 400));
    assert_eq!(h.state().tools.tool(), Tool::Brush);

    h.get_by_label(button).click();
    h.run();
    drag(&mut h, &[(100.0, 100.0), (300.0, 300.0)], Modifiers::NONE);
    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!((size(&h), h.state().tools.tool()), (None, Tool::Brush));
    assert_eq!(h.state().session.doc.width(), 800);
}

#[test]
fn lasso_corners_and_moving_the_outline_through_the_window() {
    let mut h = app();
    h.key_press(egui::Key::Q);
    h.run();
    h.get_by_label("Click corners").click();
    h.run();
    let click = |h: &mut Harness<'_, TestApp>, x, y| drag(h, &[(x, y)], Modifiers::NONE);
    for (x, y) in [
        (200.0, 100.0),
        (700.0, 150.0),
        (600.0, 500.0),
        (250.0, 400.0),
    ] {
        click(&mut h, x, y);
    }
    // The line follows the mouse without a button pressed.
    let mouse = screen(&h, 150.0, 300.0);
    h.event(egui::Event::PointerMoved(mouse));
    h.run();
    let last = *h.state().session.drag_outline().unwrap().last().unwrap();
    assert!((last.0 - 150.0).abs() < 1.0 && (last.1 - 300.0).abs() < 1.0);
    shot(&mut h, "corners.png");
    click(&mut h, 202.0, 101.0); // the first corner closes it
    assert!(h.state().session.corners().is_none());
    let origin = |h: &Harness<'_, TestApp>| {
        let outline = h.state().session.selection_outline().unwrap();
        (outline.origin, outline.size)
    };
    let before = origin(&h);
    let doc = h.state().session.doc.clone();
    drag(&mut h, &[(400.0, 300.0), (500.0, 350.0)], Modifiers::NONE);
    let after = origin(&h);
    assert_eq!(after.1, before.1);
    assert_eq!((after.0.0 - before.0.0, after.0.1 - before.0.1), (100, 50));
    assert!(h.state().session.doc == doc);
    shot(&mut h, "outline.png");
}

#[test]
fn new_pictures_can_be_transparent() {
    let mut h = app();
    for (tick, background) in [(true, Rgba::TRANSPARENT), (false, Rgba::WHITE)] {
        let ctx = h.ctx.clone();
        h.state_mut().run(Command::New, &ctx);
        h.run();
        if tick {
            h.get_by_label("Transparent background").click();
            h.run();
            shot(&mut h, "new.png");
        }
        h.get_by_label("OK").click();
        h.run();
        assert!(h.state().dialog.is_none() && !h.state().session.is_modified());
        // Erasing leaves the background it started with.
        for key in [egui::Key::B, egui::Key::E] {
            h.key_press(key);
            h.run();
            drag(&mut h, &[(300.0, 300.0), (500.0, 300.0)], Modifiers::NONE);
        }
        let doc = &h.state().session.doc;
        assert_eq!(h.state().session.history().len(), 2);
        let (erased, untouched) = (doc.sample(400, 300), doc.sample(5, 5));
        assert_eq!(untouched, Some(background));
        assert_eq!(erased.map(|c| c.a), Some(background.a));
        answer(&[("save changes", MessageDialogResult::No)]);
        assert!(h.state_mut().confirm_discard());
        h.state_mut().show_picture(Session::default());
        h.run();
    }
}

#[test]
fn selection_shrinks_through_its_window() {
    let mut h = app();
    h.key_press(egui::Key::S);
    h.run();
    drag(&mut h, &[(200.0, 100.0), (600.0, 400.0)], Modifiers::NONE);
    open_menu_item(&mut h, "Select", "Grow or shrink…");
    h.get_by_label("Shrink").click();
    h.run();
    shot(&mut h, "grow.png");
    h.get_by_label("OK").click();
    h.run();
    assert!(h.state().dialog.is_none());
    let size = h.state().session.selection_outline().unwrap().size;
    assert_eq!(size, (396, 296));
}

#[test]
fn see_through_and_dashed_painting_through_the_window() {
    let mut h = app();
    let s = &mut h.state_mut().tools.settings;
    (s.size, s.opacity, s.color1) = (60, 50, Rgba::rgb(216, 58, 52));
    drag(&mut h, &[(100.0, 150.0), (1100.0, 250.0)], Modifiers::NONE);
    drag(&mut h, &[(300.0, 80.0), (500.0, 400.0)], Modifiers::NONE);
    shot(&mut h, "opacity.png");
    let s = &mut h.state_mut().tools.settings;
    (s.size, s.opacity, s.dashed) = (8, 100, true);
    for (kind, from, to) in [
        (ShapeKind::Line, (100.0, 500.0), (500.0, 450.0)),
        (ShapeKind::LineArrow, (100.0, 600.0), (500.0, 560.0)),
        (ShapeKind::Rectangle, (600.0, 330.0), (850.0, 600.0)),
        (ShapeKind::Ellipse, (900.0, 330.0), (1200.0, 600.0)),
    ] {
        let app = &mut **h.state_mut();
        app.session.set_shape(&mut app.tools, kind);
        drag(&mut h, &[from, to], Modifiers::NONE);
    }
    h.run();
    shot(&mut h, "dashed.png");
    assert_eq!(h.state().session.history().len(), 6);
}

#[test]
fn the_window_rests_when_nothing_changes() {
    let mut h = app();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    // `run` panics if the app keeps asking to be redrawn (an animation would).
    h.run();
    assert!(h.state().session.has_selection());
}

#[test]
fn panels_drive_layers_colours_and_view() {
    let mut h = app();
    let click = |h: &mut Harness<'_, TestApp>, name: &str| {
        h.get_by_label(name).click();
        h.run();
    };
    click(&mut h, "New layer (Ctrl+Shift+N)");
    assert_eq!(h.state().session.doc.layers().len(), 2);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert_eq!(h.state().session.doc.layers().len(), 1);
    click(&mut h, "New layer (Ctrl+Shift+N)");

    // Colours: palette, second colour, typed code.
    click(&mut h, "#ED1C24");
    assert_eq!(h.state().tools.settings.color1, Rgba::rgb(237, 28, 36));
    click(&mut h, "Colour 2 (right button)");
    click(&mut h, "#22B14C");
    assert_eq!(h.state().tools.settings.color2, Rgba::rgb(34, 177, 76));
    click(&mut h, "Colour 1 (left button)");
    h.get_by_label("Colour code").focus();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    type_text(&mut h, "#3a7bd5");
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(h.state().tools.settings.color1, Rgba::rgb(0x3a, 0x7b, 0xd5));
    // Typing a code must not switch tools (A, B, D… are also shortcuts).
    assert_eq!(h.state().tools.tool(), Tool::Brush);

    h.state_mut().tools.settings.size = 40;
    let line = [(200.0, 200.0), (600.0, 420.0), (1000.0, 240.0)];
    drag(&mut h, &line, Modifiers::NONE);
    h.run();
    assert!(!h.state().thumbs_stale);

    // Rename by double-clicking.
    let row = h.get_by_label("Layer 2").rect().center();
    for pressed in [true, false, true, false] {
        h.event(egui::Event::PointerMoved(row));
        h.event(egui::Event::PointerButton {
            pos: row,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    h.run();
    assert!(h.state().renaming.is_some());
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    type_text(&mut h, "Blue line");
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(h.state().session.doc.layer(1).unwrap().name, "Blue line");
    // Menu words and icons share one middle line.
    let middle = |name: &str| h.get_by_label(name).rect().center().y;
    assert!((middle("File") - middle("Save (Ctrl+S)")).abs() < 1.5);
    shot(&mut h, "layout-dark.png");

    click(&mut h, "Hide Background");
    assert!(!h.state().session.doc.layer(0).unwrap().visible);
    click(&mut h, "Show Background");
    click(&mut h, "Background");
    assert_eq!(h.state().session.doc.active_index(), 0);

    // The hand moves the view and leaves the picture alone.
    let before = (h.state().session.doc.clone(), h.state().view.offset);
    click(&mut h, "Hand (move the view) (H)");
    drag(&mut h, &[(300.0, 300.0), (360.0, 340.0)], Modifiers::NONE);
    assert!(h.state().session.doc == before.0);
    assert!((h.state().view.offset - before.1).length() > 30.0);
    click(&mut h, "Fit");

    h.ctx.set_theme(egui::Theme::Light);
    h.key_press(egui::Key::Q);
    h.run();
    drag(
        &mut h,
        &[(300.0, 150.0), (900.0, 200.0), (700.0, 560.0)],
        Modifiers::NONE,
    );
    h.run();
    shot(&mut h, "layout-light.png");
    h.ctx.set_theme(egui::Theme::Dark);
    h.key_press(egui::Key::W);
    h.set_size(MIN_WINDOW.into());
    h.run();
    shot(&mut h, "layout-small.png");
    // Every tool is still inside the window.
    for command in [Command::ToolMove, Command::ToolHand] {
        let button = h.get_by_label(&panels::tip(command)).rect();
        assert!(button.max.y < MIN_WINDOW[1]);
    }
    // So is a layer, above the buttons.
    let buttons = h.get_by_label("New layer (Ctrl+Shift+N)").rect();
    assert!(h.get_by_label("Blue line").rect().max.y <= buttons.min.y);
}

pub(super) fn wait_for(
    h: &mut Harness<'_, TestApp>,
    seconds: f32,
    done: impl Fn(&PaintApp) -> bool,
) {
    for _ in 0..(seconds * 60.0) as u32 {
        h.step();
    }
    let start = std::time::Instant::now();
    while !done(h.state()) {
        assert!(start.elapsed().as_secs() < 20, "took too long");
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
}

#[test]
fn unsaved_work_survives_a_crash() {
    let dir = TempDir::new("app-crash");
    let file = dir.0.join("photo.png");
    let white = Document::new(400, 300, Rgba::WHITE).unwrap();
    io::save(&white, &file).unwrap();
    let mut h = start(dir.store(), Some(file.clone()));
    assert!(h.state().dialog.is_none());
    h.state_mut().tools.settings.size = 33;
    drag(&mut h, &[(50.0, 50.0), (300.0, 200.0)], Modifiers::NONE);
    let painted = h.state().session.doc.clone();
    assert!(h.state().recovery.leftovers().is_empty());
    wait_for(&mut h, 4.0, |a| !a.recovery.is_busy());
    drop(h); // no normal exit

    let mut h = start(dir.store(), None);
    assert_eq!(h.state().tools.settings.size, 33);
    h.get_by_label("photo.png");
    shot(&mut h, "recover.png");
    h.get_by_label("Open").click();
    h.run();
    let s = &h.state().session;
    assert!(s.doc == painted && s.is_modified());
    assert_eq!(s.path.as_deref(), Some(file.as_path()));
    // Saving makes the copy unnecessary.
    assert!(h.state_mut().save());
    drop(h);
    let h = start(dir.store(), None);
    assert!(h.state().dialog.is_none());
    assert!(io::open(&file).unwrap() == painted);
}

#[test]
fn settings_and_recent_files_come_back_after_closing() {
    let dir = TempDir::new("app-close");
    let file = dir.0.join("one.png");
    let red = Document::new(40, 30, Rgba::rgb(255, 0, 0)).unwrap();
    io::save(&red, &file).unwrap();
    let mut h = start(dir.store(), Some(file.clone()));
    h.state_mut().tools.settings.color1 = Rgba::rgb(9, 8, 7);
    let ctx = h.ctx.clone();
    h.state_mut().run(Command::DarkTheme, &ctx);
    h.state_mut().run(Command::Gridlines, &ctx);
    h.get_by_label("Step 0: Opened one.png");
    h.state_mut().run(Command::HistoryList, &ctx);
    h.run();
    assert!(h.query_by_label("Step 0: Opened one.png").is_none());
    drag(&mut h, &[(5.0, 5.0)], Modifiers::NONE);
    wait_for(&mut h, 4.0, |a| !a.recovery.is_busy());
    h.state_mut().on_exit(None);
    drop(h);

    let mut h = start(dir.store(), None);
    assert!(h.state().dialog.is_none()); // a normal end keeps no copies
    assert_eq!(h.state().tools.settings.color1, Rgba::rgb(9, 8, 7));
    assert!(h.state().show_grid && !h.state().show_history);
    assert_eq!(h.state().store.saved.dark, Some(false));
    h.get_by_label("File").click();
    h.run();
    h.get_by_label("Open recent").click();
    h.run();
    shot(&mut h, "recent.png");
    h.get_by_label("one.png").click();
    h.run();
    assert_eq!(h.state().session.path.as_deref(), Some(file.as_path()));
}

#[test]
fn ages_read_well() {
    let text = |seconds| age_text(Duration::from_secs(seconds));
    assert_eq!(text(20), "just now");
    assert_eq!(text(65), "1 minute ago");
    assert_eq!(text(7300), "2 hours ago");
    assert_eq!(text(90_000), "1 day ago");
}

fn open_menu_item(h: &mut Harness<'_, TestApp>, menu: &str, item: &str) {
    h.get_by_label(menu).click();
    h.run();
    h.get_by_label(item).click();
    h.run_steps(8); // the open number changes the layout once more
}

#[test]
fn adjustments_show_a_preview_and_lock_the_rest() {
    let mut h = app();
    drag(&mut h, &[(200.0, 200.0), (900.0, 500.0)], Modifiers::NONE);
    let original = h.state().session.doc.clone();

    open_menu_item(&mut h, "Adjust", "Levels…");
    shot(&mut h, "levels.png");
    h.get_by_label("Cancel").click();
    h.run();
    assert!(h.state().dialog.is_none() && h.state().session.doc == original);

    open_menu_item(&mut h, "Adjust", "Pixelate…");
    let preview = h.state().session.doc.clone();
    assert!(preview != original);
    // Neither drawing nor commands get through.
    drag(&mut h, &[(300.0, 100.0), (500.0, 100.0)], Modifiers::NONE);
    let ctx = h.ctx.clone();
    h.state_mut().dispatch(Command::LayerNew, &ctx);
    h.state_mut().dispatch(Command::Undo, &ctx);
    h.run();
    assert!(h.state().session.doc == preview);
    h.get_by_label("Preview").click();
    h.run();
    assert!(h.state().session.doc == original);
    h.get_by_label("OK").click();
    h.run();
    assert!(h.state().session.doc == preview && h.state().dialog.is_none());
    h.state_mut().dispatch(Command::Undo, &ctx);
    assert!(h.state().session.doc == original);

    open_menu_item(&mut h, "Adjust", "Hue and saturation…");
    h.get_by_role_and_label(egui::Role::Slider, "Hue");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.state().dialog.is_none() && !h.state().session.is_adjusting());
}

#[test]
fn every_adjustment_window_opens_and_applies() {
    let mut h = app();
    h.state_mut().tools.settings.shape = ShapeKind::LineArrow;
    h.state_mut().tools.settings.size = 12;
    h.state_mut().tools.settings.color1 = Rgba::rgb(200, 60, 30);
    let ctx = h.ctx.clone();
    h.state_mut().dispatch(Command::ToolShape, &ctx);
    drag(&mut h, &[(200.0, 500.0), (700.0, 200.0)], Modifiers::NONE);
    for (item, name) in [
        ("Brightness and contrast…", "brightness.png"),
        ("Hue and saturation…", "hue.png"),
        ("Blur…", "blur.png"),
        ("Sharpen…", "sharpen.png"),
        ("Pixelate…", "pixelate.png"),
    ] {
        open_menu_item(&mut h, "Adjust", item);
        shot(&mut h, name);
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(h.state().dialog.is_none(), "{item}");
    }
}

#[test]
fn opening_an_animation_says_so() {
    let dir = TempDir::new("animated");
    let file = dir.0.join("wave.gif");
    std::fs::write(&file, include_bytes!("two-frames.gif")).unwrap();
    let h = start(dir.store(), Some(file));
    h.get_by_label("Animated picture: only the first frame was opened");
}

pub(super) fn answer(answers: &[(&'static str, MessageDialogResult)]) {
    ask::scripted::ANSWERS.with_borrow_mut(|a| a.extend(answers.iter().cloned()));
}

fn all_asked() -> bool {
    ask::scripted::ANSWERS.with_borrow(|a| a.is_empty())
}

#[test]
fn merged_layers_are_never_lost_silently() {
    let dir = TempDir::new("layers");
    let (png, project) = (dir.0.join("a.png"), dir.0.join("a.paintrust"));
    io::save(&Document::new(40, 30, Rgba::WHITE).unwrap(), &png).unwrap();
    let mut h = start(dir.store(), Some(png.clone()));
    let ctx = h.ctx.clone();
    let app = &mut **h.state_mut();
    app.run(Command::LayerNew, &ctx);
    assert!(app.save()); // no question while working
    assert_eq!(io::open(&png).unwrap().layers().len(), 1);
    assert!(app.session.is_modified());

    answer(&[("layers merged", MessageDialogResult::Cancel)]);
    assert!(!app.confirm_discard());
    answer(&[("layers merged", MessageDialogResult::No)]);
    assert!(app.confirm_discard());
    // After another change there are two things to ask about.
    app.run(Command::InvertColors, &ctx);
    app.run(Command::LayerNew, &ctx);
    answer(&[
        ("save changes", MessageDialogResult::Yes),
        ("layers merged", MessageDialogResult::Yes),
    ]);
    ask::scripted::PLACES.with_borrow_mut(|p| p.push_back(project.clone()));
    assert!(app.confirm_discard() && all_asked());
    assert!(!app.session.is_modified());
    assert_eq!(io::open(&project).unwrap().layers().len(), 3);
    // Exporting a project leaves the project as the file to save to.
    app.run(Command::LayerNew, &ctx);
    assert!(app.save_to(png));
    assert_eq!(app.session.path.as_ref(), Some(&project));
    assert!(app.save() && !app.session.is_modified());
}

#[test]
fn changes_by_other_programs_are_noticed() {
    let dir = TempDir::new("outside");
    let (file, other) = (dir.0.join("a.png"), dir.0.join("b.png"));
    let doc = |c| Document::new(40, 30, c).unwrap();
    io::save(&doc(Rgba::WHITE), &file).unwrap();
    let mut h = start(dir.store(), Some(file.clone()));
    let ctx = h.ctx.clone();
    let app = &mut **h.state_mut();
    app.run(Command::InvertColors, &ctx);
    assert!(app.save()); // our own saves are no surprise
    app.run(Command::InvertColors, &ctx);
    let theirs = doc(Rgba::rgb(1, 2, 3));
    std::fs::write(&file, io::encode(&theirs, FileKind::Png).unwrap()).unwrap();

    answer(&[("another program", MessageDialogResult::Cancel)]);
    assert!(!app.save() && app.session.is_modified());
    answer(&[("another program", MessageDialogResult::No)]);
    ask::scripted::PLACES.with_borrow_mut(|p| p.push_back(other.clone()));
    assert!(app.save() && all_asked());
    assert!(io::open(&file).unwrap() == theirs);
    assert!(io::open(&other).unwrap() == doc(Rgba::WHITE));
    std::fs::remove_file(&other).unwrap();
    assert!(app.save()); // a deleted file is simply written again
}

#[test]
fn jpeg_quality_is_asked_and_kept_for_the_picture() {
    let dir = TempDir::new("jpeg");
    let place = |name: &str| {
        let path = dir.0.join(name);
        ask::scripted::PLACES.with_borrow_mut(|p| p.push_back(path.clone()));
        path
    };
    let size = |path: &Path| std::fs::metadata(path).unwrap().len();
    let mut h = start(dir.store(), None);
    let ctx = h.ctx.clone();
    h.state_mut().tools.settings.size = 40;
    drag(&mut h, &[(100.0, 100.0), (900.0, 600.0)], Modifiers::NONE);

    let first = place("first.jpg");
    h.state_mut().run(Command::SaveAs, &ctx);
    h.run();
    assert!(!first.exists()); // asks first
    let measured = |a: &PaintApp| matches!(&a.dialog, Some(Dialog::Jpeg(j)) if j.is_measured());
    wait_for(&mut h, 0.0, measured);
    h.run();
    shot(&mut h, "jpeg.png");
    h.get_by_label("Save").click();
    h.run();
    assert!(h.state().dialog.is_none() && !h.state().session.is_modified());
    assert_eq!(h.state().session.jpeg_quality, Some(io::JPEG_QUALITY));

    // Lower quality makes a smaller file, and Save keeps using it without asking.
    let second = place("second.jpg");
    h.state_mut().run(Command::SaveAs, &ctx);
    if let Some(Dialog::Jpeg(j)) = h.state_mut().dialog.as_mut() {
        j.set_quality(20);
    }
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    let small = size(&second);
    assert!(small < size(&first));
    assert!(h.state_mut().save());
    assert_eq!(size(&second), small);

    // Esc writes nothing.
    let third = place("third.jpg");
    h.state_mut().run(Command::SaveAs, &ctx);
    h.run();
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.state().dialog.is_none() && !third.exists());

    // Another picture doesn't get the low quality without being asked, even when
    // it's saved while closing.
    let app = &mut **h.state_mut();
    app.show_picture(Session::default());
    app.run(Command::InvertColors, &ctx);
    app.run(Command::InvertColors, &ctx);
    let fourth = place("fourth.jpg");
    answer(&[("save changes", MessageDialogResult::Yes)]);
    assert!(app.confirm_discard() && all_asked());
    assert_eq!(app.session.jpeg_quality, None);
    let expected = io::encode_jpeg(&app.session.doc, io::JPEG_QUALITY).unwrap();
    assert_eq!(std::fs::read(&fourth).unwrap(), expected);
    // The window starts from the last choice, though.
    assert_eq!(app.store.saved.jpeg_quality, Some(20));
}

#[test]
fn saving_over_an_animation_asks_first() {
    let dir = TempDir::new("over-animation");
    let file = dir.0.join("wave.gif");
    let bytes = include_bytes!("two-frames.gif");
    std::fs::write(&file, bytes).unwrap();
    let mut h = start(dir.store(), Some(file.clone()));
    let app = &mut **h.state_mut();
    answer(&[("is animated", MessageDialogResult::Cancel)]);
    assert!(!app.save());
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    answer(&[("is animated", MessageDialogResult::Yes)]);
    assert!(app.save() && app.save() && all_asked()); // asked only once
}

#[test]
fn pictures_larger_than_the_graphics_card_allows() {
    let build = |limit: usize| {
        let mut h = app();
        h.input_mut().max_texture_side = Some(limit);
        h.run();
        let mut doc = Document::new(3000, 700, Rgba::WHITE).unwrap();
        let red = Rgba::rgb(250, 30, 20);
        let layer = &mut doc.layer_mut(0).unwrap().raster;
        layer.fill_rect(Rect::new(1000, 100, 100, 500), red); // across an edge
        h.state_mut().show_picture(Session::new(doc, None));
        h.state_mut().tools.settings.size = 60;
        h.run();
        drag(&mut h, &[(200.0, 600.0), (2800.0, 100.0)], Modifiers::NONE);
        h.run();
        h
    };
    let (mut whole, mut parts) = (build(8192), build(1024));
    assert_eq!(
        (whole.state().tiles.len(), parts.state().tiles.len()),
        (1, 3)
    );
    let (a, b) = (whole.render().unwrap(), parts.render().unwrap());
    // Only the few pixels along the edges between the parts may differ, and barely.
    let different = a
        .pixels()
        .zip(b.pixels())
        .filter(|(a, b)| a.0.iter().zip(b.0).any(|(x, y)| x.abs_diff(y) > 40));
    assert!(different.count() < 40);
}

#[test]
fn a_copied_file_pastes_as_its_picture() {
    let dir = TempDir::new("paste-file");
    let file = dir.0.join("a.png");
    io::save(&Document::new(40, 30, Rgba::rgb(5, 6, 7)).unwrap(), &file).unwrap();
    let mut h = app();
    h.state_mut().paste_piece(picture_in(&file));
    assert!(h.state().session.is_floating());
    h.state_mut().session.settle();
    h.state_mut()
        .paste_piece(picture_in(&dir.0.join("missing.png")));
    assert!(h.state().status.is_some() && !h.state().session.is_floating());
}

#[test]
fn the_history_list_shows_steps_and_goes_to_them() {
    let mut h = app();
    let click = |h: &mut Harness<'_, TestApp>, name: &str| {
        h.get_by_label(name).click();
        h.run();
    };
    h.state_mut().tools.settings.size = 30;
    let start = h.state().session.doc.clone();
    let stroke = |h: &mut Harness<'_, TestApp>, y: f32| {
        drag(h, &[(200.0, y), (900.0, y)], Modifiers::NONE);
        h.run();
    };
    for y in [100.0, 180.0, 260.0] {
        stroke(&mut h, y);
    }
    let three = h.state().session.doc.clone();
    click(&mut h, "New layer (Ctrl+Shift+N)");
    let ctx = h.ctx.clone();
    h.state_mut().run(Command::ToolPencil, &ctx);
    stroke(&mut h, 180.0);
    h.get_by_label("Step 5: Pencil");

    click(&mut h, "Step 3: Brush");
    assert_eq!(h.state().session.doc, three);
    h.get_by_label("Step 5: Pencil"); // still there, to go forward to
    shot(&mut h, "history.png");
    click(&mut h, "Step 0: New picture");
    assert_eq!(h.state().session.doc, start);
    click(&mut h, "Step 5: Pencil");
    assert_eq!(h.state().session.history().len(), 5);
    click(&mut h, "Step 2: Brush");
    stroke(&mut h, 340.0);
    assert!(h.query_by_label("Step 4: New layer").is_none());

    // A loose piece is listed at once, and Esc takes it off again.
    let piece = Raster::new(80, 80, Rgba::rgb(216, 58, 52)).unwrap();
    let app = &mut **h.state_mut();
    app.session.paste(&mut app.tools, piece, [0.0; 4]);
    h.run();
    h.get_by_label("Step 4: Paste");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.query_by_label("Step 4: Paste").is_none());

    // A long list follows the newest step.
    h.key_press(egui::Key::B);
    h.step();
    for i in 0..20 {
        stroke(&mut h, 100.0 + 25.0 * i as f32);
    }
    h.get_by_label("Step 23: Brush");
    assert!(h.query_by_label("Step 0: New picture").is_none());
    shot(&mut h, "history-long.png");
}

/// What the window library does when a minimised window is asked to close, or just gets time.
fn while_minimised(h: &mut Harness<'_, TestApp>, close: bool) -> Vec<egui::ViewportCommand> {
    let mut raw = egui::RawInput::default();
    let window = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
    window.minimized = Some(true);
    if close {
        window.events.push(egui::ViewportEvent::Close);
    }
    let ctx = h.ctx.clone();
    let mut frame = eframe::Frame::_new_kittest();
    let mut out = ctx.run_logic(&raw, |ctx| h.state_mut().logic(ctx, &mut frame));
    out.viewport_commands
        .remove(&egui::ViewportId::ROOT)
        .unwrap_or_default()
}

#[test]
fn closing_a_minimised_window_asks_about_unsaved_work() {
    let cancelled = |commands: &[_]| commands.contains(&egui::ViewportCommand::CancelClose);
    let mut h = app();
    drag(&mut h, &[(50.0, 50.0), (300.0, 200.0)], Modifiers::NONE);
    answer(&[("save changes", MessageDialogResult::Cancel)]);
    let commands = while_minimised(&mut h, true);
    assert!(cancelled(&commands) && all_asked());
    assert!(commands.contains(&egui::ViewportCommand::Minimized(false)));
    assert!(h.state().session.is_modified());

    answer(&[("save changes", MessageDialogResult::No)]);
    assert!(!cancelled(&while_minimised(&mut h, true)) && all_asked());
}

#[test]
fn safety_copies_are_made_while_minimised() {
    let dir = TempDir::new("app-minimised");
    let mut h = start(dir.store(), None);
    drag(&mut h, &[(50.0, 50.0), (300.0, 200.0)], Modifiers::NONE);
    while_minimised(&mut h, false);
    assert!(!h.state().recovery.is_busy());
    let start = Instant::now(); // the window's own clock stands still now
    let folder = dir.0.join("state/recovery");
    let copied = || {
        let slots = std::fs::read_dir(&folder).into_iter().flatten().flatten();
        slots
            .into_iter()
            .any(|s| s.path().join("picture.paintrust").exists())
    };
    while !copied() {
        assert!(start.elapsed().as_secs() < 20, "no copy");
        std::thread::sleep(Duration::from_millis(50));
        while_minimised(&mut h, false);
    }
    assert!(start.elapsed().as_secs_f32() > 1.0, "during a pause only");
}

#[test]
fn the_theme_follows_the_desktop_until_one_is_chosen() {
    let mut h = app();
    let ctx = h.ctx.clone();
    let dark = |h: &mut Harness<'_, TestApp>| {
        h.run();
        h.ctx.theme() == egui::Theme::Dark
    };
    assert!(dark(&mut h), "dark if the desktop doesn't say");
    let desktop = h.state().system.clone().unwrap();
    desktop.set(Some(false));
    assert!(!dark(&mut h));
    h.state_mut().run(Command::DarkTheme, &ctx);
    assert!(dark(&mut h));
    assert_eq!(h.state().store.saved.dark, Some(true));
    h.state_mut().run(Command::DesktopTheme, &ctx);
    assert!(!dark(&mut h));
    assert_eq!(h.state().store.saved.dark, None);
    h.state_mut().run(Command::DesktopTheme, &ctx); // keeps what's shown
    desktop.set(Some(true));
    assert!(!dark(&mut h));
}

#[test]
fn a_picture_named_on_the_command_line_keeps_its_folder() {
    let mut h = app();
    let dir = TempDir::new("app-relative");
    let file = dir.0.join("a.png");
    io::save(&Document::new(4, 4, Rgba::WHITE).unwrap(), &file).unwrap();
    let up = std::env::current_dir().unwrap().components().count() - 1;
    let up: PathBuf = std::iter::repeat_n("..", up).collect();
    let relative = up.join(file.strip_prefix("/").unwrap());
    h.state_mut().open_path(&relative);
    let path = h.state().session.path.clone().unwrap();
    assert!(path.is_absolute() && path.exists(), "{path:?}");
}
