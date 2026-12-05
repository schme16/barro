//! What lives between runs: where unsaved work is kept, which of it is left over from a crash,
//! and when to save it again. (The window side of this is `app/files.rs`.)
//!
//! While there are unsaved changes, a worker keeps a copy of the work in the recovery folder as
//! an ordinary `.barro`. A clean save or a close you chose removes it; a crash leaves it, and the
//! next start offers it back.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::barro;

/// How long after a change before the work is copied to the recovery folder (if the hand is
/// idle): 30 seconds, or `$BARRO_AUTOSAVE_SECS` for a scripted capture that can't wait.
pub fn autosave_after() -> Duration {
    static AFTER: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *AFTER.get_or_init(|| Duration::from_secs_f32(std::env::var("BARRO_AUTOSAVE_SECS").ok().and_then(|s| s.parse().ok()).filter(|s: &f32| *s > 0.0).unwrap_or(30.0)))
}

/// If you never stop long enough, it saves anyway after four times that.
pub fn autosave_no_later_than() -> Duration {
    autosave_after() * 4
}

/// Where unsaved work is kept: `$XDG_STATE_HOME/barro/recovery`, or `$BARRO_RECOVERY_DIR`.
pub fn recovery_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("BARRO_RECOVERY_DIR") {
        return Some(PathBuf::from(dir));
    }
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Barro/recovery"));
    }
    if cfg!(target_os = "macos") {
        return std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/Barro/recovery"));
    }
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(state.join("barro/recovery"))
}

/// A fresh recovery file name for a model called `name`: `name-<process>-<time>.barro`.
pub fn new_recovery_path(name: &str) -> Option<PathBuf> {
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(40).collect();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    Some(recovery_dir()?.join(format!("{safe}-{}-{stamp}.{}", std::process::id(), barro::EXTENSION)))
}

/// The process number a recovery file was written by, from its name.
fn writer_of(path: &Path) -> Option<u32> {
    let stem = path.file_stem()?.to_str()?;
    let mut parts = stem.rsplit('-');
    let _stamp = parts.next()?;
    parts.next()?.parse().ok()
}

/// Whether a process is still running. Only known on Linux; elsewhere nothing is assumed alive, so
/// a recovery file is always offered.
fn running(pid: u32) -> bool {
    cfg!(target_os = "linux") && Path::new(&format!("/proc/{pid}")).exists()
}

/// Unsaved work left behind by a Barro that crashed or was killed.
pub struct Recoverable {
    pub path: PathBuf,
    pub name: String,
    /// Seconds since 1970.
    pub saved: u64,
    pub tris: u64,
    /// The project it was work on, if that had been saved.
    pub origin: Option<String>,
}

/// Recovery files from Barros that are no longer running, newest first. Reads only each file's
/// description, and skips any that are damaged (a file cut short by the crash itself).
pub fn recoverable() -> Vec<Recoverable> {
    recovery_dir().map_or_else(Vec::new, |dir| recoverable_in(&dir))
}

/// [`recoverable`] in a given folder (the tests pass their own, so none of them sets a variable the whole process would see).
fn recoverable_in(dir: &Path) -> Vec<Recoverable> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<Recoverable> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == barro::EXTENSION))
        .filter(|p| writer_of(p).is_none_or(|pid| pid == std::process::id() || !running(pid)))
        .filter_map(|path| {
            let s = barro::summary(&path).ok()?;
            Some(Recoverable { path, name: s.name, saved: s.saved, tris: s.tris, origin: s.origin })
        })
        .collect();
    found.sort_by(|a, b| b.saved.cmp(&a.saved));
    found
}

/// Clears half-written files a Barro left when it was killed mid-save (an hour old, so one still
/// writing is left alone).
pub fn sweep() {
    let Some(dir) = recovery_dir() else { return };
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    for path in entries.filter_map(|e| e.ok()).map(|e| e.path()) {
        let stale = path.extension().is_some_and(|e| e == "tmp")
            && path.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() > 3600);
        if stale {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Counts changes and says when they next need copying to the recovery folder.
pub struct Edits {
    /// Bumped by every change to the work.
    edits: u64,
    /// The count when you last saved (or opened, or started): equal means nothing unsaved.
    saved: u64,
    /// The count the recovery copy holds.
    recovered: u64,
    /// When the oldest change the recovery copy lacks was made.
    since: Option<Instant>,
}

impl Edits {
    pub fn new() -> Edits {
        Edits { edits: 0, saved: 0, recovered: 0, since: None }
    }

    pub fn changed(&mut self, now: Instant) {
        self.edits += 1;
        self.since.get_or_insert(now);
    }

    pub fn count(&self) -> u64 {
        self.edits
    }

    pub fn unsaved(&self) -> bool {
        self.edits != self.saved
    }

    /// The work as of change `count` is in a saved file.
    pub fn mark_saved(&mut self, count: u64) {
        self.saved = count;
        self.recovered = count.max(self.recovered);
        if self.edits == self.saved {
            self.since = None;
        }
    }

    /// A fresh start (a new sphere, an opened file): nothing is unsaved.
    pub fn reset(&mut self) {
        self.saved = self.edits;
        self.recovered = self.edits;
        self.since = None;
    }

    /// The work as of change `count` is in the recovery folder.
    pub fn mark_recovered(&mut self, count: u64, now: Instant) {
        self.recovered = count;
        self.since = (self.edits != self.recovered).then_some(now);
    }

    /// A recovery copy failed to write: try again after the usual wait, not in a tight loop.
    pub fn postpone(&mut self, now: Instant) {
        self.since = Some(now);
    }

    /// How long until the recovery copy is due, if it needs one: zero or nothing to wait for when
    /// due now. `idle` is whether the pen is off the surface.
    pub fn next_autosave(&self, now: Instant, idle: bool) -> Option<Duration> {
        if self.edits == self.saved || self.edits == self.recovered {
            return None;
        }
        let since = self.since?;
        let age = now.saturating_duration_since(since);
        Some(if age >= autosave_no_later_than() || idle && age >= autosave_after() {
            Duration::ZERO
        } else if idle {
            autosave_after() - age
        } else {
            Duration::from_secs(2)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::tests::{sample, temp_dir};

    #[test]
    fn autosave_waits_for_a_quiet_moment_but_not_for_ever() {
        let t0 = Instant::now();
        let mut e = Edits::new();
        assert_eq!(e.next_autosave(t0, true), None, "nothing changed");
        e.changed(t0);
        assert!(e.unsaved());
        assert_eq!(e.next_autosave(t0, true), Some(autosave_after()));
        assert_eq!(e.next_autosave(t0 + autosave_after(), true), Some(Duration::ZERO));
        assert!(e.next_autosave(t0 + autosave_after(), false).unwrap() > Duration::ZERO, "mid-stroke it waits");
        assert_eq!(e.next_autosave(t0 + autosave_no_later_than(), false), Some(Duration::ZERO));
        // Saved: the recovery copy isn't needed any more.
        let n = e.count();
        e.mark_recovered(n, t0 + autosave_after());
        assert_eq!(e.next_autosave(t0 + autosave_after() * 5, true), None);
        assert!(e.unsaved(), "recovered is not saved");
        e.changed(t0 + autosave_after() * 6);
        assert!(e.next_autosave(t0 + autosave_after() * 6, true).is_some());
        let n = e.count();
        e.mark_saved(n);
        assert!(!e.unsaved());
        assert_eq!(e.next_autosave(t0 + autosave_after() * 9, true), None);
    }

    #[test]
    fn a_change_made_while_saving_stays_unsaved() {
        let t0 = Instant::now();
        let mut e = Edits::new();
        e.changed(t0);
        let snapshot = e.count();
        e.changed(t0);
        e.mark_saved(snapshot);
        assert!(e.unsaved());
        assert!(e.next_autosave(t0, true).is_some());
    }

    #[test]
    fn leftover_work_is_found_and_a_running_barros_is_not() {
        let dir = temp_dir("recovery");
        let mut scene = sample();
        scene.name = "dragon".into();
        scene.origin = Some("/home/x/dragon.barro".into());
        // A crashed Barro (a process number nothing is running as) and this one.
        let dead = dir.join(format!("dragon-{}-100.barro", u32::MAX - 1));
        let mine = dir.join(format!("dragon-{}-200.barro", std::process::id()));
        for p in [&dead, &mine] {
            crate::io::save(p, &scene, false, &Default::default()).unwrap();
        }
        // A damaged one is skipped, not listed.
        std::fs::write(dir.join(format!("bad-{}-300.barro", u32::MAX - 2)), b"junk").unwrap();
        let found = recoverable_in(&dir);
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|r| r.name == "dragon" && r.origin.as_deref() == Some("/home/x/dragon.barro")));
        assert_eq!(writer_of(&dead), Some(u32::MAX - 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
