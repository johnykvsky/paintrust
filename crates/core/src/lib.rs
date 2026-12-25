//! Engine for Paintrust. Everything here works without a window, so the desktop
//! app and the tests share it. Nothing in this crate may depend on egui,
//! eframe, winit or rfd.

pub mod canvas;
pub mod color;
pub mod commands;
pub mod document;
pub mod error;
mod exif;
pub mod fill;
pub mod filters;
pub mod history;
pub mod image_ops;
pub mod io;
pub mod mask;
mod parallel;
pub mod selection;
pub mod session;
pub mod shapes;
pub mod stabilizer;
mod stroke;
pub mod text;
pub mod toolbox;
pub mod transform;

pub use error::{Error, Result};
