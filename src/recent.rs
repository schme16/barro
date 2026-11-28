//! The recent-files list under **File > Open recent**: the last ten projects and models opened or saved, newest first.
//!
//! It is kept in `recent.json` in the config folder and written whenever it changes. A file that has gone is kept in the
//! list (so a drive that isn't plugged in yet isn't forgotten) and shown greyed, and you can take it off. What the menu shows
//! of each file (is it there, how many triangles, the picture saved with it) is read on a worker, never in a frame
//! ([`peek`]).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How many files the list keeps.
pub const MAX: usize = 10;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub path: PathBuf,
    /// Seconds since 1970 when it was last opened or saved.
    pub at: u64,
}

#[derive(Default)]
pub struct Recent {
    items: Vec<Item>,
    /// Where it is kept; none keeps it in memory only (the tests, and a machine with nowhere to write).
    file: Option<PathBuf>,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    files: Vec<Item>,
}

impl Recent {
    /// The list kept in the config folder.
    pub fn load() -> Recent {
        Recent::at(crate::update::config_dir().map(|d| d.join("recent.json")))
    }

    /// The list kept in `file`, as it was left (an unreadable or missing file is an empty list).
    pub fn at(file: Option<PathBuf>) -> Recent {
        let saved: Saved = file.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut items = saved.files;
        items.truncate(MAX);
        Recent { items, file }
    }

    /// Newest first.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// `path` was just opened or saved: it goes to the top, and the oldest fall off the end.
    pub fn add(&mut self, path: &Path, now: u64) {
        self.items.retain(|i| i.path != path);
        self.items.insert(0, Item { path: path.to_path_buf(), at: now });
        self.items.truncate(MAX);
        self.save();
    }

    pub fn remove(&mut self, path: &Path) {
        self.items.retain(|i| i.path != path);
        self.save();
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.save();
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        let write = || -> anyhow::Result<()> {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            crate::io::atomic::write(file, false, |w| {
                use std::io::Write;
                w.write_all(&serde_json::to_vec_pretty(&Saved { files: self.items.clone() })?)?;
                Ok(())
            })
        };
        if let Err(e) = write() {
            log::warn!("couldn't save the recent files: {e:#}");
        }
    }
}

/// What the menu shows of one file, read by [`peek`].
pub struct Peek {
    /// Whether the file is there.
    pub present: bool,
    pub tris: Option<u64>,
    /// When the project was saved, from its own description (seconds since 1970).
    pub saved: Option<u64>,
    /// Width, height and RGBA bytes of the picture saved in the project, if it has one.
    pub thumb: Option<(u32, u32, Vec<u8>)>,
}

/// Looks at a file for the list: is it there, and if it's a project, what it holds and what it looked like. Reads the start of
/// the file only, so it's quick; it still belongs on a worker, since a file on a drive that's gone to sleep can take a while.
pub fn peek(path: &Path) -> Peek {
    if !path.is_file() {
        return Peek { present: false, tris: None, saved: None, thumb: None };
    }
    let is_project = path.extension().is_some_and(|e| e.eq_ignore_ascii_case(crate::io::barro::EXTENSION));
    let glance = is_project.then(|| crate::io::barro::glance(path).ok()).flatten();
    let thumb = glance.as_ref().and_then(|g| g.thumb.as_deref()).and_then(|png| crate::io::png::decode(png, 1024).ok());
    Peek { present: true, tris: glance.as_ref().map(|g| g.summary.tris), saved: glance.as_ref().map(|g| g.summary.saved), thumb }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("barro-recent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_newest_is_first_a_repeat_moves_up_and_only_ten_are_kept() {
        let mut r = Recent::at(None);
        for i in 0..12 {
            r.add(Path::new(&format!("/models/{i}.barro")), i);
        }
        assert_eq!(r.items().len(), MAX);
        assert_eq!(r.items()[0].path, Path::new("/models/11.barro"));
        assert_eq!(r.items()[MAX - 1].path, Path::new("/models/2.barro"));
        r.add(Path::new("/models/5.barro"), 99);
        assert_eq!((r.items()[0].path.as_path(), r.items()[0].at, r.items().len()), (Path::new("/models/5.barro"), 99, MAX));
        assert_eq!(r.items().iter().filter(|i| i.path == Path::new("/models/5.barro")).count(), 1);
        r.remove(Path::new("/models/11.barro"));
        assert_eq!(r.items().len(), MAX - 1);
        r.clear();
        assert!(r.is_empty());
    }

    #[test]
    fn the_list_is_kept_between_runs_and_a_damaged_file_is_an_empty_list() {
        let d = dir("keep");
        let file = d.join("recent.json");
        let mut r = Recent::at(Some(file.clone()));
        r.add(Path::new("/a.barro"), 1);
        r.add(Path::new("/b.obj"), 2);
        let back = Recent::at(Some(file.clone()));
        assert_eq!(back.items(), r.items());
        assert_eq!(back.items()[0].path, Path::new("/b.obj"));
        std::fs::write(&file, b"{ not json").unwrap();
        assert!(Recent::at(Some(file.clone())).is_empty());
        // A list from a Barro that kept more is cut to ten, and fields it doesn't know are ignored.
        let many: Vec<String> = (0..15).map(|i| format!(r#"{{"path":"/{i}.barro","at":{i},"extra":1}}"#)).collect();
        std::fs::write(&file, format!(r#"{{"files":[{}],"other":true}}"#, many.join(","))).unwrap();
        assert_eq!(Recent::at(Some(file)).items().len(), MAX);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_file_that_has_gone_is_said_to_be_gone_and_a_project_shows_its_picture() {
        let d = dir("peek");
        assert!(!peek(&d.join("missing.barro")).present);
        let plain = d.join("plain.obj");
        std::fs::write(&plain, b"v 0 0 0\n").unwrap();
        let p = peek(&plain);
        assert!(p.present && p.thumb.is_none() && p.tris.is_none());
        let png = crate::io::png::encode(8, 6, &[200; 8 * 6 * 4]).unwrap();
        let scene = crate::io::Scene { thumb: Some(std::sync::Arc::new(png)), ..crate::io::tests::sample() };
        let project = d.join("ball.barro");
        crate::io::save(&project, &scene, false, &crate::io::Progress::default()).unwrap();
        let p = peek(&project);
        assert!(p.present && p.tris == Some(scene.tris.len() as u64) && p.saved.is_some());
        assert_eq!(p.thumb.map(|t| (t.0, t.1, t.2.len())), Some((8, 6, 8 * 6 * 4)));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
