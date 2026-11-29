//! Talking to Blender. Blender's "Send to Barro" add-on (`tools/blender/barro_bridge`) hands a model over in one of two ways:
//!
//! - Barro isn't running, so the add-on starts it with `barro --from-blender model.glb --reply back.glb`: it opens the model, and **File > Send back to Blender** writes
//!   the sculpt to `back.glb` for the add-on's **Bring back from Barro**.
//! - Barro is running, so the add-on leaves a small JSON note in `<config folder>/bridge/inbox`: `{"file": "/path/model.glb", "reply": "/path/back.glb"}`. A running
//!   Barro watches that folder, opens the model (asking first if you have unsaved work), and remembers where its reply goes. While Barro runs,
//!   `<config folder>/bridge/barro.pid` holds its process number, which is how a sender knows there's one to hear it.
//!
//! The same command line works while Barro is already running: it leaves the note and quits, so there is only ever the one window.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::SystemTime;

use anyhow::{Context as _, Result};
use notify::{RecursiveMode, Watcher};

/// A send from Blender: the model to open and where to write the reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub file: PathBuf,
    pub reply: Option<PathBuf>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Wire {
    file: String,
    #[serde(default)]
    reply: Option<String>,
}

/// What was said on the command line about Blender.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    /// `--from-blender <file>`: the model to open.
    pub from: Option<PathBuf>,
    /// `--reply <path>`: where **Send back to Blender** writes.
    pub reply: Option<PathBuf>,
}

impl Args {
    pub fn from_env() -> Args {
        Args::parse(std::env::args_os().skip(1))
    }

    pub fn parse(args: impl IntoIterator<Item = std::ffi::OsString>) -> Args {
        let mut out = Args::default();
        let mut it = args.into_iter();
        while let Some(a) = it.next() {
            match a.to_str() {
                Some("--from-blender") => out.from = it.next().map(PathBuf::from),
                Some("--reply") => out.reply = it.next().map(PathBuf::from),
                Some(s) if s.starts_with("--from-blender=") => out.from = Some(PathBuf::from(&s["--from-blender=".len()..])),
                Some(s) if s.starts_with("--reply=") => out.reply = Some(PathBuf::from(&s["--reply=".len()..])),
                _ => {}
            }
        }
        out
    }
}

/// Where sends are left for a running Barro.
pub fn folder() -> Option<PathBuf> {
    crate::update::config_dir().map(|d| d.join("bridge"))
}

fn alive(pid: u32) -> bool {
    if cfg!(target_os = "linux") {
        Path::new("/proc").join(pid.to_string()).exists()
    } else if cfg!(unix) {
        std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
    } else {
        // Nothing cheap to ask on Windows; a Barro that crashed leaves a send unanswered.
        true
    }
}

/// Whether a Barro is running that would hear a send in `folder`.
fn listening(folder: &Path) -> bool {
    std::fs::read_to_string(folder.join("barro.pid")).ok().and_then(|t| t.trim().parse::<u32>().ok()).is_some_and(alive)
}

/// Hands the command line's model to a Barro that is already running. `Ok(false)` when none is (nothing is left behind, and this one should open it).
pub fn forward(args: &Args) -> Result<bool> {
    let Some(file) = &args.from else { return Ok(false) };
    send_in(&folder().context("Barro has no folder for settings here")?, file, args.reply.as_deref())
}

fn send_in(folder: &Path, file: &Path, reply: Option<&Path>) -> Result<bool> {
    if !listening(folder) {
        return Ok(false);
    }
    let file = std::fs::canonicalize(file).with_context(|| format!("{} isn't there", file.display()))?;
    let inbox = folder.join("inbox");
    std::fs::create_dir_all(&inbox)?;
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    // The counter keeps two sends in the same millisecond apart.
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let name = format!("{stamp:013}-{}-{:04}", std::process::id(), COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 10000);
    let wire = Wire { file: file.to_string_lossy().into_owned(), reply: reply.map(|r| absolute(r).to_string_lossy().into_owned()) };
    // Written under another name and renamed, so Barro never reads half of it.
    let tmp = inbox.join(format!("{name}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(&wire)?)?;
    std::fs::rename(&tmp, inbox.join(format!("{name}.json")))?;
    Ok(true)
}

/// A path as an absolute one, without needing the file to be there yet.
pub fn absolute(p: &Path) -> PathBuf {
    if p.is_absolute() { p.to_owned() } else { std::env::current_dir().map_or_else(|_| p.to_owned(), |d| d.join(p)) }
}

/// A running Barro's end: the inbox, watched, and the pid file that says it's listening.
pub struct Bridge {
    folder: PathBuf,
    inbox: PathBuf,
    _watcher: Option<notify::RecommendedWatcher>,
    events: mpsc::Receiver<()>,
    /// Look in the inbox once at the start, for what was left while Barro wasn't running.
    first: bool,
}

impl Bridge {
    pub fn start(ctx: &egui::Context) -> Option<Self> {
        Self::start_in(ctx, folder()?)
    }

    fn start_in(ctx: &egui::Context, folder: PathBuf) -> Option<Self> {
        let inbox = folder.join("inbox");
        std::fs::create_dir_all(&inbox).ok()?;
        std::fs::write(folder.join("barro.pid"), std::process::id().to_string()).ok()?;
        let (tx, events) = mpsc::channel();
        let ctx = ctx.clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if event.is_ok_and(|e| !e.kind.is_access()) {
                let _ = tx.send(());
                ctx.request_repaint();
            }
        })
        .ok()
        .and_then(|mut w| w.watch(&inbox, RecursiveMode::NonRecursive).ok().map(|()| w));
        Some(Self { folder, inbox, _watcher: watcher, events, first: true })
    }

    /// What's been sent since last asked, oldest first. Each note is taken out of the inbox.
    pub fn poll(&mut self) -> Vec<Request> {
        let mut heard = std::mem::take(&mut self.first);
        while self.events.try_recv().is_ok() {
            heard = true;
        }
        if !heard {
            return Vec::new();
        }
        let mut notes: Vec<PathBuf> = std::fs::read_dir(&self.inbox).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
        notes.sort();
        notes
            .into_iter()
            .filter_map(|p| {
                let text = std::fs::read_to_string(&p).ok();
                let _ = std::fs::remove_file(&p);
                let wire: Wire = serde_json::from_str(&text?).ok()?;
                Some(Request { file: PathBuf::from(wire.file), reply: wire.reply.map(PathBuf::from) })
            })
            .collect()
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let pid = self.folder.join("barro.pid");
        // Another Barro may have started since and taken the file over.
        if std::fs::read_to_string(&pid).is_ok_and(|t| t.trim() == std::process::id().to_string()) {
            let _ = std::fs::remove_file(pid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("barro-bridge-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Poll until `done` or half a minute passes (a loaded machine is slow, a hang is not).
    fn wait(mut done: impl FnMut() -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn the_command_line_names_a_model_and_a_reply() {
        let args = |v: &[&str]| Args::parse(v.iter().map(std::ffi::OsString::from));
        assert_eq!(args(&[]), Args::default());
        assert_eq!(args(&["model.barro"]), Args::default(), "a plain file is opened the usual way, not as a send");
        let a = args(&["--from-blender", "/tmp/in.glb", "--reply", "/tmp/out.glb"]);
        assert_eq!((a.from.as_deref(), a.reply.as_deref()), (Some(Path::new("/tmp/in.glb")), Some(Path::new("/tmp/out.glb"))));
        let b = args(&["--reply=/tmp/out.glb", "--from-blender=/tmp/in.glb"]);
        assert_eq!(a, b);
        assert_eq!(args(&["--from-blender"]).from, None, "a flag with nothing after it is ignored");
    }

    #[test]
    fn a_send_reaches_a_listening_barro_and_only_then() {
        let folder = temp("send");
        let model = folder.join("hero.glb");
        std::fs::write(&model, b"glb").unwrap();
        assert!(!send_in(&folder, &model, None).unwrap(), "nobody is listening, and nothing is left behind");
        assert!(!folder.join("inbox").exists());

        let ctx = egui::Context::default();
        let mut bridge = Bridge::start_in(&ctx, folder.clone()).expect("starts");
        assert!(bridge.poll().is_empty());
        let reply = folder.join("back.glb");
        assert!(send_in(&folder, &model, Some(&reply)).unwrap());
        assert!(send_in(&folder, &model, None).unwrap());
        let mut got = Vec::new();
        assert!(wait(|| {
            got.extend(bridge.poll());
            got.len() >= 2
        }));
        assert_eq!(got[0].file, std::fs::canonicalize(&model).unwrap());
        assert_eq!(got[0].reply.as_deref(), Some(reply.as_path()));
        assert_eq!(got[1].reply, None);
        assert!(bridge.poll().is_empty(), "each send is heard once");
        drop(bridge);
        assert!(!folder.join("barro.pid").exists(), "and it stops listening when it closes");
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn sends_left_while_barro_was_closed_are_heard_when_it_opens() {
        let folder = temp("late");
        std::fs::create_dir_all(folder.join("inbox")).unwrap();
        std::fs::write(folder.join("inbox/1-1.json"), br#"{"file": "/models/a.glb", "reply": "/models/a-back.glb"}"#).unwrap();
        std::fs::write(folder.join("inbox/2-1.json"), b"not json").unwrap();
        let ctx = egui::Context::default();
        let mut bridge = Bridge::start_in(&ctx, folder.clone()).unwrap();
        let got = bridge.poll();
        assert_eq!(got, vec![Request { file: PathBuf::from("/models/a.glb"), reply: Some(PathBuf::from("/models/a-back.glb")) }]);
        let _ = std::fs::remove_dir_all(folder);
    }
}
