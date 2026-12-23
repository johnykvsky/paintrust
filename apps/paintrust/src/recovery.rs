//! Copies of unsaved pictures, for when Paintrust or the computer stops unexpectedly.
//!
//! Every running Paintrust has its own folder and holds a lock on a file in it. The
//! system drops that lock when the program ends, however it ends, so a copy without a
//! lock was left behind by a crash.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use paintrust_core::document::Document;
use paintrust_core::io::Stamp;
use paintrust_core::{Result, io};
use serde::{Deserialize, Serialize};

const PICTURE: &str = "picture.paintrust";
const INFO: &str = "info.json";
const LOCK: &str = "lock";

#[derive(Serialize, Deserialize)]
struct Info {
    /// The file the picture was opened from or last saved to.
    path: Option<PathBuf>,
    /// That file as Paintrust knew it.
    #[serde(default)]
    on_disk: Option<Stamp>,
}

struct Slot {
    folder: PathBuf,
    /// Locked for as long as it stays open.
    _lock: File,
}

#[derive(Default)]
struct Shared {
    /// Goes up when the current copy is no longer wanted; a writer that started
    /// earlier then throws its result away.
    generation: u64,
    error: Option<String>,
}

/// A copy found after a crash. Holds its lock, so no other window offers it too.
pub struct Leftover {
    slot: Slot,
    pub path: Option<PathBuf>,
    pub on_disk: Option<Stamp>,
    pub age: Duration,
}

impl Leftover {
    pub fn open(&self) -> Result<Document> {
        io::open(&self.slot.folder.join(PICTURE))
    }

    pub fn delete(self) {
        let _ = fs::remove_dir_all(&self.slot.folder);
    }
}

pub struct Recovery {
    root: Option<PathBuf>,
    slot: Option<Slot>,
    shared: Arc<Mutex<Shared>>,
    writer: Option<JoinHandle<()>>,
    /// A copy was written, or is being written, and is still wanted.
    has_copy: bool,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Recovery {
    pub fn new(root: Option<PathBuf>) -> Self {
        Self {
            root,
            slot: None,
            shared: Arc::default(),
            writer: None,
            has_copy: false,
        }
    }

    pub fn is_on(&self) -> bool {
        self.root.is_some()
    }

    pub fn is_busy(&self) -> bool {
        self.writer.as_ref().is_some_and(|w| !w.is_finished())
    }

    /// Why the last copy could not be written, once.
    pub fn take_error(&self) -> Option<String> {
        lock(&self.shared).error.take()
    }

    /// Writes a copy in the background, replacing the previous one when it's complete.
    pub fn keep(&mut self, doc: Document, path: Option<&Path>, on_disk: Option<Stamp>) {
        let folder = match self.folder() {
            Ok(Some(folder)) => folder,
            Ok(None) => return,
            Err(e) => {
                lock(&self.shared).error = Some(e.to_string());
                return;
            }
        };
        // Names the settings can't hold are rare; the picture itself still is.
        let path = path.filter(|p| p.to_str().is_some());
        let info = Info {
            path: path.map(Path::to_path_buf),
            on_disk,
        };
        self.has_copy = true;
        let shared = Arc::clone(&self.shared);
        let generation = lock(&shared).generation;
        self.writer = Some(std::thread::spawn(move || {
            let result = write(&doc, &info, &folder, &shared, generation);
            let mut shared = lock(&shared);
            if shared.generation == generation {
                shared.error = result.err().map(|e| e.to_string());
            }
        }));
    }

    fn folder(&mut self) -> Result<Option<PathBuf>> {
        let Some(root) = &self.root else {
            return Ok(None);
        };
        if let Some(slot) = &self.slot {
            return Ok(Some(slot.folder.clone()));
        }
        create_private(root)?;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let folder = root.join(format!("{}-{}", std::process::id(), now.as_nanos()));
        create_private(&folder)?;
        let file = File::create(folder.join(LOCK))?;
        // Without locks (some network drives) the copy is still better than nothing.
        let _ = file.try_lock();
        self.slot = Some(Slot {
            folder: folder.clone(),
            _lock: file,
        });
        Ok(Some(folder))
    }

    /// Like `forget`, but costs nothing when there is no copy.
    pub fn forget_copy(&mut self) {
        if self.has_copy {
            self.forget();
        }
    }

    /// The picture was saved or given up: its copy isn't needed any more.
    pub fn forget(&mut self) {
        self.has_copy = false;
        let mut shared = lock(&self.shared);
        shared.generation += 1;
        shared.error = None;
        if let Some(slot) = &self.slot {
            let _ = fs::remove_file(slot.folder.join(INFO));
            let _ = fs::remove_file(slot.folder.join(PICTURE));
        }
    }

    /// A normal end of the program leaves nothing behind.
    pub fn close(&mut self) {
        self.forget();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
        if let Some(slot) = self.slot.take() {
            let _ = fs::remove_dir_all(&slot.folder);
        }
    }

    /// Copies left behind by crashes, newest first.
    pub fn leftovers(&self) -> Vec<Leftover> {
        let entries = self.root.as_deref().and_then(|r| fs::read_dir(r).ok());
        let mut found: Vec<_> = entries
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| leftover(e.path()))
            .collect();
        found.sort_by_key(|l| l.age);
        found
    }

    /// Goes on with a recovered picture: its copy becomes the copy of this window.
    pub fn adopt(&mut self, leftover: Leftover) {
        self.close();
        self.slot = Some(leftover.slot);
        self.has_copy = true;
    }
}

fn create_private(folder: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700); // pictures are nobody else's business
    }
    builder.create(folder)
}

fn write(
    doc: &Document,
    info: &Info,
    folder: &Path,
    shared: &Mutex<Shared>,
    generation: u64,
) -> Result<()> {
    let part = folder.join("part.paintrust");
    let result = io::save_quickly(doc, &part);
    // Held while the files change places, so `forget` can't come in between.
    let shared = lock(shared);
    if result.is_err() || shared.generation != generation {
        let _ = fs::remove_file(&part);
        return result;
    }
    let json = serde_json::to_vec(info).unwrap_or_default();
    io::write_atomically(&folder.join(INFO), &json)?;
    fs::rename(&part, folder.join(PICTURE))?;
    Ok(())
}

fn leftover(folder: PathBuf) -> Option<Leftover> {
    let file = File::open(folder.join(LOCK)).ok()?;
    file.try_lock().ok()?; // still running
    let slot = Slot {
        folder,
        _lock: file,
    };
    let age = |name: &str| {
        let changed = fs::metadata(slot.folder.join(name)).ok()?.modified().ok()?;
        Some(changed.elapsed().unwrap_or_default())
    };
    let Some(age_of_picture) = age(PICTURE) else {
        // Ended before it had a copy. A brand-new folder may just be starting up.
        if age(LOCK).is_some_and(|a| a > Duration::from_secs(60)) {
            let _ = fs::remove_dir_all(&slot.folder);
        }
        return None;
    };
    let info: Option<Info> = fs::read(slot.folder.join(INFO))
        .ok()
        .and_then(|json| serde_json::from_slice(&json).ok());
    let (path, on_disk) = info.map_or((None, None), |i| (i.path, i.on_disk));
    Some(Leftover {
        slot,
        path,
        on_disk,
        age: age_of_picture,
    })
}

/// Decides when to write the next copy. All times are seconds of the window's clock.
pub struct Schedule {
    /// The change the last copy includes.
    kept: u64,
    kept_at: f64,
    seen: u64,
    seen_at: f64,
    /// When the oldest change without a copy was made.
    waiting_since: Option<f64>,
}

/// Wait until the user pauses this long, …
const PAUSE: f64 = 3.0;
/// … and don't write more often than this, …
const REST: f64 = 30.0;
/// … but never leave a change without a copy for longer than this.
const LIMIT: f64 = 60.0;

impl Default for Schedule {
    fn default() -> Self {
        Self {
            kept: 0,
            kept_at: f64::NEG_INFINITY,
            seen: 0,
            seen_at: 0.0,
            waiting_since: None,
        }
    }
}

impl Schedule {
    /// Seconds until change number `revision` should be copied; `None` if it already is.
    pub fn wait(&mut self, revision: u64, now: f64) -> Option<f64> {
        if revision == self.kept {
            self.waiting_since = None;
            return None;
        }
        if revision != self.seen {
            (self.seen, self.seen_at) = (revision, now);
        }
        let since = *self.waiting_since.get_or_insert(now);
        let calm = (self.seen_at + PAUSE).max(self.kept_at + REST);
        Some((calm.min(since + LIMIT) - now).max(0.0))
    }

    pub fn done(&mut self, revision: u64, now: f64) {
        (self.kept, self.kept_at) = (revision, now);
        self.waiting_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TempDir;
    use paintrust_core::color::Rgba;

    fn doc(size: u32) -> Document {
        Document::new(size, size, Rgba::WHITE).unwrap()
    }

    fn settle(r: &mut Recovery) {
        r.writer.take().unwrap().join().unwrap();
        assert_eq!(r.take_error(), None);
    }

    #[test]
    fn a_crash_leaves_a_copy_and_a_normal_end_does_not() {
        let dir = TempDir::new("crash");
        let new = || Recovery::new(Some(dir.0.clone()));
        let mut a = new();
        a.keep(doc(5), Some(Path::new("/pictures/cat.png")), None);
        settle(&mut a);
        a.keep(doc(6), Some(Path::new("/pictures/cat.png")), None);
        settle(&mut a);
        let mut b = new();
        assert!(b.leftovers().is_empty()); // `a` is still running

        drop(a); // like a crash: nothing is cleaned up, the lock goes away
        let mut found = b.leftovers();
        assert_eq!(found.len(), 1);
        assert!(new().leftovers().is_empty()); // `b` is dealing with it
        let one = found.remove(0);
        assert_eq!(one.path.as_deref(), Some(Path::new("/pictures/cat.png")));
        assert_eq!(one.open().unwrap().width(), 6);
        b.adopt(one);
        drop(b); // crashes again before anything new was drawn
        let mut c = new();
        let again = c.leftovers().remove(0);
        c.adopt(again);
        c.close();
        assert!(c.leftovers().is_empty());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[test]
    fn saving_while_a_copy_is_written_leaves_none() {
        let dir = TempDir::new("race");
        let mut a = Recovery::new(Some(dir.0.clone()));
        a.keep(doc(1500), None, None);
        a.forget();
        settle(&mut a);
        drop(a);
        let b = Recovery::new(Some(dir.0.clone()));
        assert!(b.leftovers().is_empty());
    }

    #[test]
    fn problems_are_reported_not_fatal() {
        let dir = TempDir::new("blocked");
        let file = dir.0.join("file");
        fs::write(&file, b"x").unwrap();
        let mut a = Recovery::new(Some(file.join("recovery")));
        a.keep(doc(2), None, None);
        assert!(a.take_error().is_some());
        a.close();
    }

    #[test]
    fn copies_wait_for_a_pause_but_not_forever() {
        let mut s = Schedule::default();
        assert_eq!(s.wait(0, 0.0), None);
        assert_eq!(s.wait(1, 10.0), Some(3.0));
        assert_eq!(s.wait(2, 12.0), Some(3.0));
        assert_eq!(s.wait(2, 15.0), Some(0.0));
        s.done(2, 15.0);
        assert_eq!(s.wait(2, 16.0), None);
        assert_eq!(s.wait(3, 20.0), Some(25.0)); // not again so soon
        // Changing something every second still gives a copy after a minute.
        let mut s = Schedule::default();
        let first = (1..200).find(|t| s.wait(*t, *t as f64) == Some(0.0));
        assert_eq!(first, Some(61));
    }
}
