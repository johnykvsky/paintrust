//! Questions and messages in windows of their own. Tests answer the questions themselves
//! and never open a real window.

use rfd::MessageDialogResult;

#[cfg(not(test))]
pub use real::{question, show_error, show_message, what_to_open, where_to_save};
#[cfg(test)]
pub use scripted::{question, show_error, show_message, what_to_open, where_to_save};

#[cfg(not(test))]
mod real {
    use std::path::{Path, PathBuf};

    use rfd::{FileDialog, MessageDialog, MessageLevel};

    use super::MessageDialogResult;
    use crate::app::APP_NAME;

    pub fn show_error(message: &str) {
        MessageDialog::new()
            .set_level(MessageLevel::Error)
            .set_title(APP_NAME)
            .set_description(message)
            .show();
    }

    pub fn show_message(message: &str) {
        MessageDialog::new()
            .set_title(APP_NAME)
            .set_description(message)
            .show();
    }

    /// Yes, No or Cancel.
    pub fn question(text: &str) -> MessageDialogResult {
        MessageDialog::new()
            .set_level(MessageLevel::Warning)
            .set_title(APP_NAME)
            .set_description(text)
            .set_buttons(rfd::MessageButtons::YesNoCancel)
            .show()
    }

    fn files(folder: Option<&Path>) -> FileDialog {
        match folder {
            Some(folder) => FileDialog::new().set_directory(folder),
            None => FileDialog::new(),
        }
    }

    pub fn what_to_open(folder: Option<&Path>) -> Option<PathBuf> {
        files(folder)
            .add_filter(
                "Pictures",
                &["png", "jpg", "jpeg", "webp", "bmp", "gif", "paintrust"],
            )
            .add_filter("Paintrust project", &["paintrust"])
            .add_filter("All files", &["*"])
            .pick_file()
    }

    pub fn where_to_save(folder: Option<&Path>, name: &str) -> Option<PathBuf> {
        files(folder)
            .add_filter("PNG", &["png"])
            .add_filter("Paintrust project (keeps layers)", &["paintrust"])
            .add_filter("JPEG", &["jpg", "jpeg"])
            .add_filter("WebP", &["webp"])
            .add_filter("Bitmap", &["bmp"])
            .add_filter("GIF", &["gif"])
            .set_file_name(name)
            .save_file()
    }
}

#[cfg(test)]
pub mod scripted {
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::path::{Path, PathBuf};

    use super::MessageDialogResult;

    thread_local! {
        /// What is expected to be asked, and the answers.
        pub static ANSWERS: RefCell<VecDeque<(&'static str, MessageDialogResult)>> = RefCell::default();
        /// Cancels every question and accepts every message.
        pub static CALM: Cell<bool> = const { Cell::new(false) };
        pub static PLACES: RefCell<VecDeque<PathBuf>> = RefCell::default();
        /// The name that was suggested last.
        pub static SUGGESTED: RefCell<String> = RefCell::default();
    }

    pub fn question(text: &str) -> MessageDialogResult {
        if CALM.get() {
            return MessageDialogResult::Cancel;
        }
        let next = ANSWERS.with_borrow_mut(VecDeque::pop_front);
        let (expected, answer) = next.unwrap_or_else(|| panic!("unexpected question: {text}"));
        assert!(text.contains(expected), "{text}");
        answer
    }

    pub fn show_error(message: &str) {
        panic!("unexpected error: {message}");
    }

    pub fn show_message(message: &str) {
        assert!(CALM.get(), "unexpected message: {message}");
    }

    pub fn what_to_open(_: Option<&Path>) -> Option<PathBuf> {
        PLACES.with_borrow_mut(VecDeque::pop_front)
    }

    pub fn where_to_save(_: Option<&Path>, name: &str) -> Option<PathBuf> {
        SUGGESTED.set(name.to_owned());
        PLACES.with_borrow_mut(VecDeque::pop_front)
    }
}
