//! Fonts the computer already has, on Windows, macOS and Linux. Paintrust ships
//! no font files: the interface and the Text tool use these, and fall back to
//! egui's built-in font when none are found.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use paintrust_core::text::Face;

/// Families to start with, best first.
const DEFAULTS: &[&str] = &[
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
    "Segoe UI",
    "Arial",
    "Helvetica",
];
/// Font files kept in memory: enough to flick between a few without re-reading.
const KEEP: usize = 6;

/// All fonts installed on the computer, for the Text tool.
pub struct Library {
    db: fontdb::Database,
    families: Vec<String>,
    default: String,
    recent: Vec<(fontdb::ID, FontFile)>,
}

#[derive(Clone)]
pub struct FontFile {
    data: Arc<Vec<u8>>,
    index: u32,
    bold: bool,
    italic: bool,
}

impl FontFile {
    pub fn face(&self) -> Face<'_> {
        Face {
            data: &self.data,
            index: self.index,
            bold: self.bold,
            italic: self.italic,
        }
    }
}

impl Library {
    /// Looks through the font folders. Takes a moment, so only the Text tool does it.
    pub fn scan() -> Self {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let mut families: Vec<String> = db
            .faces()
            .filter_map(|f| f.families.first().map(|(name, _)| name.clone()))
            .filter(|name| !name.starts_with('.'))
            .collect();
        families.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
        families.dedup();
        let default = DEFAULTS
            .iter()
            .find(|d| families.iter().any(|f| f == *d))
            .map(|d| (*d).to_owned())
            .or_else(|| families.first().cloned())
            .unwrap_or_default();
        Self {
            db,
            families,
            default,
            recent: Vec::new(),
        }
    }

    pub fn families(&self) -> &[String] {
        &self.families
    }

    /// `name`, or the default font if that isn't installed.
    pub fn resolve<'a>(&'a self, name: &'a str) -> &'a str {
        if self.families.iter().any(|f| f == name) {
            name
        } else {
            &self.default
        }
    }

    /// The best match for the family and style, then the default font for letters the
    /// first one lacks.
    pub fn load(&mut self, name: &str, bold: bool, italic: bool) -> Vec<FontFile> {
        let first = self.resolve(name).to_owned();
        let mut names = vec![first];
        if names.first() != Some(&self.default) {
            names.push(self.default.clone());
        }
        names
            .iter()
            .filter_map(|name| self.file(name, bold, italic))
            .collect()
    }

    fn file(&mut self, name: &str, bold: bool, italic: bool) -> Option<FontFile> {
        let id = self.db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(name)],
            weight: if bold {
                fontdb::Weight::BOLD
            } else {
                fontdb::Weight::NORMAL
            },
            stretch: fontdb::Stretch::Normal,
            style: if italic {
                fontdb::Style::Italic
            } else {
                fontdb::Style::Normal
            },
        })?;
        if let Some(at) = self.recent.iter().position(|(i, _)| *i == id) {
            let entry = self.recent.remove(at);
            let file = entry.1.clone();
            self.recent.push(entry);
            return Some(file);
        }
        let info = self.db.face(id)?;
        let (bold, italic) = (
            info.weight.0 >= fontdb::Weight::SEMIBOLD.0,
            info.style != fontdb::Style::Normal,
        );
        let (data, index) = self.db.with_face_data(id, |d, i| (d.to_vec(), i))?;
        let file = FontFile {
            data: Arc::new(data),
            index,
            bold,
            italic,
        };
        if self.recent.len() >= KEEP {
            self.recent.remove(0);
        }
        self.recent.push((id, file.clone()));
        Some(file)
    }
}

/// Interface fonts: (egui name, candidates, used for monospace too?).
const UI_TEXT: &[&str] = &[
    "segoeui.ttf",
    "SFNS.ttf",
    "Helvetica.ttc",
    "DejaVuSans.ttf",
    "NotoSans-Regular.ttf",
    "LiberationSans-Regular.ttf",
];
const UI_SYMBOLS: &[&str] = &[
    "seguisym.ttf",
    "Apple Symbols.ttf",
    "DejaVuSans.ttf",
    "NotoSansSymbols2-Regular.ttf",
];
const UI_EMOJI: &[&str] = &["seguiemj.ttf", "NotoEmoji-Regular.ttf"];

fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(windir) = std::env::var_os("WINDIR") {
        dirs.push(Path::new(&windir).join("Fonts"));
    }
    for d in [
        "/System/Library/Fonts",
        "/System/Library/Fonts/Supplemental",
        "/Library/Fonts",
        "/usr/share/fonts",
        "/usr/local/share/fonts",
    ] {
        dirs.push(PathBuf::from(d));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join("Library").join("Fonts"));
        dirs.push(home.join(".local").join("share").join("fonts"));
        dirs.push(home.join(".fonts"));
    }
    dirs
}

/// Finds the first candidate file name anywhere under the font folders
/// (Linux keeps fonts in sub-folders, so the search goes a few levels deep).
fn find(candidates: &[&str]) -> Option<PathBuf> {
    let dirs = font_dirs();
    for name in candidates {
        for dir in &dirs {
            if let Some(found) = search(dir, name, 4, &mut 0) {
                return Some(found);
            }
        }
    }
    None
}

fn search(dir: &Path, name: &str, depth: u32, budget: &mut u32) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        *budget += 1;
        if *budget > 20_000 {
            return None;
        }
        let path = entry.path();
        if path.is_dir()
            && let Some(found) = search(&path, name, depth - 1, budget)
        {
            return Some(found);
        }
    }
    None
}

/// Sets the interface fonts. Anything missing is skipped.
pub fn install_ui_fonts(ctx: &eframe::egui::Context) {
    use eframe::egui::{
        FontData, FontDefinitions, FontFamily::Monospace, FontFamily::Proportional,
    };
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, candidates: &[&str], first: bool| {
        let Some(bytes) = find(candidates).and_then(|p| std::fs::read(p).ok()) else {
            return;
        };
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
        for family in [Proportional, Monospace] {
            let list = fonts.families.entry(family.clone()).or_default();
            if first && family == Proportional {
                list.insert(0, name.to_owned());
            } else {
                list.push(name.to_owned());
            }
        }
    };
    add("ui-text", UI_TEXT, true);
    add("ui-symbols", UI_SYMBOLS, false);
    add("ui-emoji", UI_EMOJI, false);
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_fonts_load_in_every_style() {
        let start = std::time::Instant::now();
        let mut lib = Library::scan();
        println!("{} families in {:?}", lib.families().len(), start.elapsed());
        if lib.families().is_empty() {
            return; // a computer without fonts
        }
        let names = lib.families().to_vec();
        for name in &names {
            for (bold, italic) in [(false, false), (true, true)] {
                let files = lib.load(name, bold, italic);
                assert!(!files.is_empty(), "{name}");
            }
        }
        assert!(lib.recent.len() <= KEEP);
        assert_eq!(lib.resolve("no such font"), lib.default);
    }
}
