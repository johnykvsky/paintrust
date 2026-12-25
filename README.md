# Paintrust

A small, fast paint app for Linux, written in Rust. It draws no animations and only
redraws when something changes.

[![CI](https://github.com/johnykvsky/paintrust/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/johnykvsky/paintrust/actions/workflows/ci.yml)
![Version](https://img.shields.io/badge/version-v0.0.5-brightgreen)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Language](https://img.shields.io/badge/language-Rust-orange)
![GUI](https://img.shields.io/badge/GUI-egui%20%2F%20eframe-blue)

---

![screenshot](screenshot.png)

    make run                      # build and start (FILE=picture.png opens a picture)
    make install                  # build and install to ~/.local
    make uninstall                # remove it again
    make clean                    # delete build files

On computers with more than one graphics card, Paintrust uses the system's default card.
An option to choose the card may be added later.

## What it does

- **Draw:** brush, pencil, eraser, spray, fill, colour picker, text and 13 shapes, with
  opacity, smoothing, dashed lines and a pixel-art mode.
- **Select:** rectangle, oval, lasso (freehand or corner to corner) and magic wand. Add,
  subtract, invert, grow or shrink, and move, scale or turn what's selected.
- **Picture:** crop, trim empty borders, resize, canvas size, rotate, flip.
- **Adjust:** brightness and contrast, hue and saturation, levels, invert, blur, sharpen,
  pixelate.
- **Layers:** add, copy, reorder, hide, rename, opacity, merge down, flatten all.
- **Files:** PNG, JPEG (with a quality slider), WebP, BMP and GIF, and `.paintrust` projects,
  which keep the layers. Transparent pictures stay transparent.

## Keys and mouse

The menus show every shortcut, and Ctrl+K finds any command by name. The ones worth knowing:

| Keys | What they do |
|---|---|
| Left / right button | Paint with colour 1 / colour 2 |
| B, P, E, A, F, I, T | Brush, pencil, eraser, spray, fill, picker, text |
| S, Shift+S, Q, W | Rectangle select, oval select, lasso, magic wand |
| V, U, H | Move, shapes, hand |
| L, R, O | Line, rectangle, oval |
| X | Swap the colours |
| Ctrl+Plus, Ctrl+Minus | Bigger or smaller brush |
| Shift, Ctrl while selecting | Add to or subtract from the selection |
| Arrow keys | Move by 1 pixel, with Shift by 10: pixels with the Move tool, the outline with a selection tool, the frame with Crop |
| Enter | Finish moving, cropping or selecting; in a window, press the highlighted button |
| Tab, Shift+Tab | In a window, go to the next or previous field; the first number can be typed right away |
| Esc | Take back what's unfinished (a stroke, a move, a crop), otherwise deselect |
| Ctrl+Shift+X | Crop to the selection, or drag a frame when nothing is selected |
| Space+drag, middle button | Move the view |
| Ctrl+wheel, Ctrl+PgUp, Ctrl+PgDn | Zoom |

## Good to know

- Hidden layers can't be painted on or moved, and Merge down needs both layers visible. The
  status bar says so when that's why nothing happens.
- With a selection, only the selected part can be painted.
- While a window like Resize is open, only the view can be changed.
- JPEG and BMP have no transparency: see-through parts are saved on white. Only `.paintrust`
  keeps layers; Paintrust asks before saving them merged.
- Drop a picture file on the window to open it. If you drop several, only the first is
  opened. This doesn't work on Wayland yet, because the window library (winit) doesn't
  support it there; use File > Open instead.
- A JPEG photo keeps its details (date, place, camera) when it's saved as JPEG again or as a
  project. Other file types don't get them. The small preview inside is removed, because it
  would still show what you painted over or cropped away.
- Only the first frame of an animated picture is opened.
- WebP files can be at most 16,383 pixels wide or high.
- While there is unsaved work, a safety copy is written during pauses. After a crash, use
  File > Recover unsaved pictures. The copies are in `~/.local/state/paintrust/recovery`,
  the settings in `~/.config/paintrust/settings.json`. If that file is damaged, it's renamed
  to `settings.json.broken` and Paintrust starts with the usual settings.
- The theme is the same as the desktop's until you choose one in the View menu.

## Code

- `crates/core`: the engine, without any interface code. `Session` is one open picture;
  `Toolbox` holds the tool and its settings, shared by all pictures.
- `apps/paintrust`: the window (egui). Questions and file windows all go through
  `src/app/ask.rs`, so that tests can answer them.
- `assets`: the app icon, and the toolbar icons in one picture.
- `design`: the drawings of those icons, and `make-icons.sh`, which builds `assets` from them.
- `packaging`: the menu entry.

Checks:

    make check                    # what CI runs: make lint, then make test
    cargo run --release -p paintrust-core --example speed

Tests open no windows and leave the clipboard alone. Some of them use the app at random and
then check that undo leads back to the start. For a longer run of those (each number is one
random session):

    PAINTRUST_SEEDS=100..140 cargo test -p paintrust on_request -- --nocapture

MIT licensed. See `NOTICE` for the projects it builds on.
