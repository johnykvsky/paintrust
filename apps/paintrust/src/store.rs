//! What Paintrust remembers between runs: settings and recent files, in one small file.

use std::env;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use paintrust_core::io::write_atomically;
use paintrust_core::toolbox::Settings;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub const MAX_RECENT: usize = 10;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub size: [f32; 2],
    pub maximized: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Saved {
    pub tools: Settings,
    /// Dark or light theme, once chosen; otherwise the desktop decides.
    pub dark: Option<bool>,
    pub grid: bool,
    pub hide_status: bool,
    pub hide_history: bool,
    pub window: Option<Window>,
    /// Chosen last time; the next picture saved as JPEG starts from it.
    pub jpeg_quality: Option<u8>,
    /// Newest first.
    pub recent: Vec<PathBuf>,
}

impl Saved {
    /// Reads every part on its own, so one bad or outdated value costs only that part.
    fn parse(json: &[u8]) -> Self {
        fn part<T: DeserializeOwned + Default>(all: &serde_json::Value, name: &str) -> T {
            all.get(name)
                .and_then(|v| T::deserialize(v).ok())
                .unwrap_or_default()
        }
        let all = serde_json::from_slice(json).unwrap_or_default();
        let mut recent: Vec<PathBuf> = part(&all, "recent");
        recent.truncate(MAX_RECENT);
        Self {
            tools: part::<Settings>(&all, "tools").checked(),
            dark: part(&all, "dark"),
            grid: part(&all, "grid"),
            hide_status: part(&all, "hide_status"),
            hide_history: part(&all, "hide_history"),
            window: part(&all, "window"),
            jpeg_quality: part::<Option<u8>>(&all, "jpeg_quality").map(|q| q.clamp(1, 100)),
            recent,
        }
    }
}

pub struct Store {
    pub saved: Saved,
    /// Nowhere (nothing is remembered) if the computer names no folder for it.
    file: Option<PathBuf>,
    written: Vec<u8>,
    /// What the user should know about the settings file, until it's shown.
    problem: Option<String>,
    /// The last try to write failed, and that was said already.
    failing: bool,
    recovery: Option<PathBuf>,
}

impl Store {
    /// The usual folders of this user.
    pub fn open_default() -> Self {
        let folder = |variable: &str, fallback: &str| {
            env::var_os(variable)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(fallback)))
                .map(|p| p.join("paintrust"))
        };
        Self::open(
            folder("XDG_CONFIG_HOME", ".config").as_deref(),
            folder("XDG_STATE_HOME", ".local/state").as_deref(),
        )
    }

    pub fn open(config: Option<&Path>, state: Option<&Path>) -> Self {
        let mut file = config.map(|d| d.join("settings.json"));
        let (saved, problem) = match file.as_deref().map(read) {
            None => (Saved::default(), None),
            Some(Ok(saved)) => (saved, None),
            Some(Err(Unusable {
                problem,
                in_the_way,
            })) => {
                if in_the_way {
                    file = None; // never write over what might be repaired
                }
                (Saved::default(), Some(problem))
            }
        };
        Self {
            saved,
            file,
            written: Vec::new(),
            problem,
            failing: false,
            recovery: state.map(|d| d.join("recovery")),
        }
    }

    /// Something about the settings file that the user should know, once.
    pub fn take_problem(&mut self) -> Option<String> {
        self.problem.take()
    }

    /// Where unsaved pictures are kept.
    pub fn recovery_folder(&self) -> Option<PathBuf> {
        self.recovery.clone()
    }

    /// Puts `path` on top of the recent files.
    pub fn add_recent(&mut self, path: &Path) {
        let Ok(path) = std::path::absolute(path) else {
            return;
        };
        if path.to_str().is_none() {
            return; // can't be written down in the settings file
        }
        self.change_recent(|list| {
            list.retain(|p| *p != path);
            list.insert(0, path);
            list.truncate(MAX_RECENT);
        });
    }

    pub fn remove_recent(&mut self, path: &Path) {
        self.change_recent(|list| list.retain(|p| p != path));
    }

    pub fn clear_recent(&mut self) {
        self.change_recent(Vec::clear);
    }

    fn change_recent(&mut self, change: impl FnOnce(&mut Vec<PathBuf>)) {
        self.refresh_recent();
        change(&mut self.saved.recent);
        self.write();
    }

    /// Another Paintrust window may have opened files meanwhile.
    fn refresh_recent(&mut self) {
        if let Some(json) = self.file.as_deref().and_then(|f| std::fs::read(f).ok()) {
            self.saved.recent = Saved::parse(&json).recent;
        }
    }

    pub fn save(&mut self) {
        self.refresh_recent();
        self.write();
    }

    /// Settings are a convenience: if they can't be written, painting goes on. It's said once.
    fn write(&mut self) {
        let Some(file) = &self.file else { return };
        let Ok(json) = serde_json::to_vec_pretty(&self.saved) else {
            return;
        };
        if json == self.written {
            return;
        }
        let folder = file.parent().map_or(Ok(()), std::fs::create_dir_all);
        let result = folder
            .map_err(Into::into)
            .and_then(|()| write_atomically(file, &json));
        match result {
            Ok(()) => (self.written, self.failing) = (json, false),
            Err(e) if !self.failing => {
                self.problem = Some(format!("The settings could not be saved: {e}"));
                self.failing = true;
            }
            Err(_) => {}
        }
    }
}

struct Unusable {
    problem: String,
    /// The file is still there.
    in_the_way: bool,
}

/// Reads the settings. A broken file gets another name, so that it can be repaired.
fn read(file: &Path) -> Result<Saved, Unusable> {
    let json = match std::fs::read(file) {
        Ok(json) => json,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Saved::default()),
        Err(e) => {
            return Err(Unusable {
                problem: format!("The settings can't be read, so changes won't be kept: {e}"),
                in_the_way: true,
            });
        }
    };
    if serde_json::from_slice::<serde_json::Map<_, _>>(&json).is_ok() {
        return Ok(Saved::parse(&json));
    }
    let aside = file.with_extension("json.broken");
    Err(match std::fs::rename(file, &aside) {
        Ok(()) => Unusable {
            problem: "The settings file was damaged. It's now settings.json.broken".to_owned(),
            in_the_way: false,
        },
        Err(e) => Unusable {
            problem: format!("The settings file is damaged, so changes won't be kept: {e}"),
            in_the_way: true,
        },
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use paintrust_core::color::Rgba;

    /// A folder that is removed again after the test.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(name: &str) -> Self {
            let name = format!("paintrust-test-{}-{name}", std::process::id());
            let dir = env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        pub fn store(&self) -> Store {
            Store::open(Some(&self.0.join("config")), Some(&self.0.join("state")))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn settings_come_back() {
        let dir = TempDir::new("settings");
        let mut a = dir.store();
        a.saved.tools.color1 = Rgba::rgb(1, 2, 3);
        a.saved.tools.size = 77;
        a.saved.dark = Some(false);
        a.save();
        let b = dir.store().saved;
        assert_eq!((b.tools.color1, b.tools.size), (Rgba::rgb(1, 2, 3), 77));
        assert_eq!(b.dark, Some(false));
    }

    #[test]
    fn damaged_parts_fall_back_alone() {
        let s =
            Saved::parse(br#"{"tools":{"size":9999,"hardness":0.5},"grid":"?","recent":["/a"]}"#);
        assert_eq!(s.tools.size, paintrust_core::toolbox::MAX_BRUSH);
        assert_eq!((s.tools.hardness, s.grid, s.recent.len()), (0.5, false, 1));
        let s = Saved::parse(br#"{"tools":{"shape":"Teapot"},"dark":true}"#);
        assert_eq!(
            (s.tools.size, s.dark),
            (Settings::default().size, Some(true))
        );
        for junk in [&b""[..], b"[]", b"{", b"null"] {
            assert!(Saved::parse(junk).recent.is_empty());
        }
    }

    #[test]
    fn a_broken_file_is_set_aside() {
        let dir = TempDir::new("broken");
        let folder = dir.0.join("config");
        std::fs::create_dir_all(&folder).unwrap();
        let (file, aside) = (
            folder.join("settings.json"),
            folder.join("settings.json.broken"),
        );
        assert_eq!(dir.store().take_problem(), None); // a first start is no problem
        std::fs::write(&file, br#"{"dark": true,"#).unwrap();
        let mut store = dir.store();
        assert!(
            store
                .take_problem()
                .unwrap()
                .contains("settings.json.broken")
        );
        assert_eq!(store.take_problem(), None);
        store.saved.grid = true;
        store.save();
        assert_eq!(std::fs::read(&aside).unwrap(), br#"{"dark": true,"#);
        let mut store = dir.store();
        assert!(store.saved.grid && store.take_problem().is_none());

        // Something that can't be read stays where it is.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let mut store = dir.store();
        assert!(store.take_problem().unwrap().contains("can't be read"));
        store.save();
        assert!(file.is_dir() && store.take_problem().is_none());
    }

    #[test]
    fn failing_to_save_is_said_once() {
        let dir = TempDir::new("no-save");
        let mut store = dir.store();
        std::fs::write(dir.0.join("config"), b"in the way").unwrap();
        store.save();
        assert!(store.take_problem().unwrap().contains("could not be saved"));
        store.save();
        assert_eq!(store.take_problem(), None);
        std::fs::remove_file(dir.0.join("config")).unwrap();
        store.saved.grid = true;
        store.save();
        assert!(dir.store().saved.grid && store.take_problem().is_none());
    }

    #[test]
    fn recent_files_are_shared_between_windows() {
        let dir = TempDir::new("recent");
        let (mut a, mut b) = (dir.store(), dir.store());
        a.add_recent(Path::new("/x/1.png"));
        b.add_recent(Path::new("/x/2.png"));
        a.saved.grid = true;
        a.save(); // must not forget what b opened
        a.add_recent(Path::new("/x/1.png"));
        let list = dir.store().saved.recent;
        assert_eq!(list, [Path::new("/x/1.png"), Path::new("/x/2.png")]);
        for i in 0..20 {
            a.add_recent(Path::new(&format!("/y/{i}.png")));
        }
        assert_eq!(a.saved.recent.len(), MAX_RECENT);
        a.remove_recent(Path::new("/y/19.png"));
        assert_eq!(a.saved.recent[0], Path::new("/y/18.png"));
        a.clear_recent();
        assert!(dir.store().saved.recent.is_empty());
    }
}
