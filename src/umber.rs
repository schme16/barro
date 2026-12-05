//! Umber is Barro's sister app: it paints. This is the window-free half of **Send to Umber** and **Bring back from Umber** (`app/umber.rs` is the other): where
//! the hand-off folder is, how Umber is found and started, and how Barro notices that Umber has written a painted model.
//!
//! A hand-off is a folder for one model, under Barro's own folder for settings:
//!
//! - `sent/<name>.glb` is what Barro sent: the model with its UVs, and the maps if it was already painted. Umber opens this one (`umber --send <file> --open`,
//!   which hands it to an Umber that's running and starts one that isn't).
//! - `painted/` is where Barro asks Umber to export (`UMBER_EXPORT_DIR` in the environment of an Umber it starts). **Export to Godot** in Umber writes
//!   `<name>.glb` with the painted maps into its export folder. Barro watches the hand-off folder (every folder inside it) for a glTF with maps in it that is newer
//!   than the send, and offers it when it has stopped changing. An Umber that was already running has its own export folder: choose the hand-off folder there
//!   (or use **Bring back from Umber** and pick the file).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};

/// How long a file must have been still before it counts as written: Umber writes the model and its maps in steps.
pub const SETTLE: Duration = Duration::from_millis(1500);

/// Where hand-offs live.
pub fn root() -> Option<PathBuf> {
    crate::update::config_dir().map(|d| d.join("umber"))
}

/// A name that is safe in a file name on every system.
pub fn slug(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let s = s.trim_matches('_').to_string();
    if s.is_empty() { "model".into() } else { s }
}

/// One hand-off's places.
#[derive(Clone, Debug, PartialEq)]
pub struct Handoff {
    pub folder: PathBuf,
    pub sent: PathBuf,
    pub painted: PathBuf,
}

impl Handoff {
    pub fn new(root: &Path, name: &str) -> Handoff {
        let slug = slug(name);
        let folder = root.join(&slug);
        Handoff { sent: folder.join("sent").join(format!("{slug}.glb")), painted: folder.join("painted"), folder }
    }
}

/// The command that opens `file` in Umber (asks a running Umber to open it, or starts one on it), with an Umber it starts told to export into `export_dir`.
pub fn command(exe: &Path, file: &Path, export_dir: &Path) -> std::process::Command {
    let mut c = std::process::Command::new(exe);
    c.arg("--send").arg(file).arg("--open").env("UMBER_EXPORT_DIR", export_dir).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    c
}

/// Starts Umber on the file without waiting for it (it stays up for as long as the painting goes on), and reaps it when it ends.
pub fn launch(exe: &Path, file: &Path, export_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(export_dir).with_context(|| format!("couldn't make {}", export_dir.display()))?;
    let mut child = command(exe, file, export_dir).spawn().with_context(|| format!("couldn't start {}", exe.display()))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// The program in a desktop entry's `Exec` line: the first word, in quotes or not, with the `%f`-style codes dropped.
pub fn exec_of(line: &str) -> Option<PathBuf> {
    let exec = line.trim().strip_prefix("Exec=")?.trim();
    let first = if let Some(rest) = exec.strip_prefix('"') { rest.split('"').next()? } else { exec.split_whitespace().next()? };
    (!first.is_empty() && !first.starts_with('%')).then(|| PathBuf::from(first))
}

fn executable(p: &Path) -> bool {
    p.is_file()
}

/// Where Umber's program is: the one named in the environment (`UMBER_EXECUTABLE`) or chosen in **Send to Umber** (kept in `umber.json`), a desktop entry for it,
/// or `umber` on the path. Nothing is installed or searched for beyond those.
pub fn find(chosen: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("UMBER_EXECUTABLE").map(PathBuf::from).filter(|p| executable(p)) {
        return Some(p);
    }
    if let Some(p) = chosen.filter(|p| executable(p)) {
        return Some(p.to_owned());
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| home.as_ref().map(|h| h.join(".local/share")));
    let mut entries: Vec<PathBuf> = data.into_iter().map(|d| d.join("applications/umber.desktop")).collect();
    entries.extend(["/usr/local/share/applications/umber.desktop", "/usr/share/applications/umber.desktop"].map(PathBuf::from));
    for entry in entries {
        if let Some(p) = std::fs::read_to_string(&entry).ok().and_then(|t| t.lines().find_map(exec_of)).filter(|p| executable(p)) {
            return Some(p);
        }
    }
    let names: &[&str] = if cfg!(windows) { &["umber.exe"] } else { &["umber"] };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| executable(p))
}

/// Where the chosen program is kept.
fn chosen_file() -> Option<PathBuf> {
    root().map(|r| r.join("umber.json"))
}

pub fn chosen() -> Option<PathBuf> {
    let text = std::fs::read(chosen_file()?).ok()?;
    serde_json::from_slice::<serde_json::Value>(&text).ok()?.get("exe")?.as_str().map(PathBuf::from)
}

pub fn choose(exe: &Path) {
    if let Some(f) = chosen_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap_or(Path::new(".")));
        let _ = std::fs::write(f, serde_json::json!({ "exe": exe }).to_string());
    }
}

/// Whether the glTF at `path` has maps in it: pictures, and materials to wear them. Reads only the file's JSON part, which comes first.
pub fn has_maps(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut head = [0u8; 20];
    if f.read_exact(&mut head).is_err() {
        return false;
    }
    let doc: Option<serde_json::Value> = if &head[0..4] == b"glTF" && &head[16..20] == b"JSON" {
        let len = u32::from_le_bytes([head[12], head[13], head[14], head[15]]) as usize;
        let mut json = vec![0u8; len.min(64 << 20)];
        f.read_exact(&mut json).ok().and_then(|_| serde_json::from_slice(&json).ok())
    } else {
        // A .gltf is JSON all through.
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok())
    };
    doc.is_some_and(|d| d["images"].as_array().is_some_and(|a| !a.is_empty()) && d["materials"].as_array().is_some_and(|a| !a.is_empty()))
}

/// What a file looked like when it was last looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub modified: SystemTime,
    pub len: u64,
}

pub fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some(Stamp { modified: m.modified().ok()?, len: m.len() })
}

/// The newest painted glTF in the hand-off folder (below it, to a few folders deep) that is not the one sent, was written after `since`, and has been still for
/// [`SETTLE`] as of `now`. `skip` is one already offered and not taken, which isn't offered again unless it has changed.
pub fn painted_since(handoff: &Handoff, since: SystemTime, now: SystemTime, skip: Option<(&Path, Stamp)>) -> Option<(PathBuf, Stamp)> {
    let mut best: Option<(PathBuf, Stamp)> = None;
    let mut stack = vec![(handoff.folder.clone(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < 3 {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let is_gltf = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("glb") || e.eq_ignore_ascii_case("gltf"));
            if !is_gltf || path == handoff.sent {
                continue;
            }
            let Some(s) = stamp(&path) else { continue };
            if s.modified <= since || now.duration_since(s.modified).unwrap_or_default() < SETTLE || skip.is_some_and(|(p, st)| p == path && st == s) {
                continue;
            }
            if best.as_ref().is_none_or(|b| s.modified > b.1.modified) && has_maps(&path) {
                best = Some((path, s));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("barro-umber-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_hand_off_keeps_what_is_sent_apart_from_what_comes_back() {
        let h = Handoff::new(Path::new("/cfg/umber"), "Hero: the knight/2");
        assert_eq!(h.folder, Path::new("/cfg/umber/Hero__the_knight_2"));
        assert_eq!(h.sent, Path::new("/cfg/umber/Hero__the_knight_2/sent/Hero__the_knight_2.glb"));
        assert_eq!(h.painted, Path::new("/cfg/umber/Hero__the_knight_2/painted"));
        assert_eq!(slug("///"), "model");
    }

    #[test]
    fn umber_is_asked_to_open_the_file_and_told_where_to_export() {
        let c = command(Path::new("/apps/umber/umber"), Path::new("/h/sent/a.glb"), Path::new("/h/painted"));
        assert_eq!(c.get_program(), "/apps/umber/umber");
        assert_eq!(c.get_args().collect::<Vec<_>>(), ["--send", "/h/sent/a.glb", "--open"]);
        assert!(c.get_envs().any(|(k, v)| k == "UMBER_EXPORT_DIR" && v == Some(std::ffi::OsStr::new("/h/painted"))));
    }

    #[test]
    fn a_desktop_entrys_program_is_found_with_or_without_quotes() {
        assert_eq!(exec_of("Exec=\"/mnt/a b/umber\" %f"), Some(PathBuf::from("/mnt/a b/umber")));
        assert_eq!(exec_of("Exec=/usr/bin/umber %U"), Some(PathBuf::from("/usr/bin/umber")));
        assert_eq!(exec_of("Name=Umber"), None);
        assert_eq!(exec_of("Exec=%f"), None);
    }

    /// A glTF with the given number of pictures and materials, and nothing else a reader would need to find them.
    fn gltf(images: usize, materials: usize) -> Vec<u8> {
        let doc = serde_json::json!({ "asset": { "version": "2.0" }, "images": vec![serde_json::json!({}); images], "materials": vec![serde_json::json!({}); materials] });
        let mut json = serde_json::to_vec(&doc).unwrap();
        while json.len() % 4 != 0 {
            json.push(b' ');
        }
        let mut out = b"glTF".to_vec();
        out.extend(2u32.to_le_bytes());
        out.extend((20 + json.len() as u32).to_le_bytes());
        out.extend((json.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(json);
        out
    }

    #[test]
    fn maps_are_told_from_a_plain_model() {
        let dir = temp("maps");
        std::fs::write(dir.join("plain.glb"), gltf(0, 0)).unwrap();
        std::fs::write(dir.join("painted.glb"), gltf(3, 1)).unwrap();
        std::fs::write(dir.join("junk.glb"), b"nonsense").unwrap();
        assert!(!has_maps(&dir.join("plain.glb")) && has_maps(&dir.join("painted.glb")) && !has_maps(&dir.join("junk.glb")) && !has_maps(&dir.join("none.glb")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_painted_file_written_after_the_send_is_found_once_it_has_settled() {
        let root = temp("watch");
        let h = Handoff::new(&root, "Hero");
        std::fs::create_dir_all(h.sent.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&h.painted).unwrap();
        // What was sent has maps too (the model came painted): it is never the answer, whatever its time.
        std::fs::write(&h.sent, gltf(3, 1)).unwrap();
        let sent_at = stamp(&h.sent).unwrap().modified;
        let soon = sent_at + Duration::from_secs(60);
        assert!(painted_since(&h, sent_at, soon, None).is_none());
        // A plain model written there later isn't painted; one with maps is, but not before it has been still for a moment.
        std::fs::write(h.painted.join("plain.glb"), gltf(0, 0)).unwrap();
        let out = h.painted.join("Hero.glb");
        std::fs::write(&out, gltf(3, 1)).unwrap();
        let wrote = stamp(&out).unwrap();
        assert!(painted_since(&h, sent_at - Duration::from_secs(5), wrote.modified, None).is_none(), "still being written");
        let found = painted_since(&h, sent_at - Duration::from_secs(5), wrote.modified + SETTLE * 2, None).unwrap();
        assert_eq!(found, (out.clone(), wrote));
        // Offered and put off: not again until it changes. And a file older than the send is somebody else's.
        assert!(painted_since(&h, sent_at - Duration::from_secs(5), wrote.modified + SETTLE * 2, Some((&out, wrote))).is_none());
        assert!(painted_since(&h, wrote.modified + Duration::from_secs(1), wrote.modified + SETTLE * 2, None).is_none());
        let _ = std::fs::remove_dir_all(root);
    }
}
