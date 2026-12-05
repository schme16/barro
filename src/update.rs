//! Finding, fetching and putting in place a newer Barro. No window code here: `app/updater.rs`
//! asks the questions and shows the progress, this file does the work, all of it on worker threads.
//!
//! The release workflow (`.github/workflows/release.yml`, names in `docs/RELEASING.md`) publishes
//! `barro-<version>-<platform>` files and a `barro-<version>-SHA256SUMS.txt`. Only published releases
//! count: GitHub's `releases/latest` never shows a draft, so a build someone is still trying out
//! can't be offered to everyone.
//!
//! Nothing is installed unless the download's size matches what GitHub lists and its sha256 matches
//! the checksums file in the same release. That catches a cut-short or damaged download; it can't
//! catch a release someone with write access to the repository has tampered with.

use std::cmp::Ordering as Cmp;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Where the newest published release is listed. `BARRO_UPDATE_URL` points it somewhere else, for tests and captures.
const LATEST_URL: &str = "https://api.github.com/repos/schme16/barro/releases/latest";
/// Where people go to download by hand.
pub const RELEASES_PAGE: &str = "https://github.com/schme16/barro/releases";
/// At most one automatic check in this long.
pub const CHECK_EVERY_SECS: u64 = 24 * 60 * 60;

// ---------------------------------------------------------------------------------------------
// Versions

/// A version as `Cargo.toml` and the release tags write it: `0.2.0`, `v0.2.0`, `1.0.0-beta.1`.
#[derive(Clone, Debug)]
pub struct Version {
    /// As it appears in the file names (no leading `v`).
    raw: String,
    core: [u64; 3],
    pre: Vec<String>,
}

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        let raw = text.trim().trim_start_matches('v');
        // Build metadata (`+abc`) never changes which version is newer.
        let (main, _) = raw.split_once('+').unwrap_or((raw, ""));
        let (core, pre) = main.split_once('-').map_or((main, None), |(c, p)| (c, Some(p)));
        let mut nums = core.split('.');
        let mut core = [0u64; 3];
        for n in &mut core {
            let part = nums.next()?;
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *n = part.parse().ok()?;
        }
        if nums.next().is_some() {
            return None;
        }
        let pre: Vec<String> = match pre {
            Some(p) => p.split('.').map(str::to_string).collect(),
            None => Vec::new(),
        };
        // The text goes into file names and paths, so nothing odd gets through.
        if pre.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
            return None;
        }
        if !raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+')) {
            return None;
        }
        Some(Version { raw: raw.to_string(), core, pre })
    }

    pub fn current() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo.toml's version is a version")
    }

    pub fn text(&self) -> &str {
        &self.raw
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Version) -> bool {
        self.cmp(other) == Cmp::Equal
    }
}
impl Eq for Version {}
impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Version) -> Option<Cmp> {
        Some(self.cmp(other))
    }
}
impl Ord for Version {
    /// Semver's order: the numbers first, then a release beats its own pre-releases, and pre-release
    /// parts compare as numbers when both are numbers, otherwise as text, with a shorter list first.
    fn cmp(&self, other: &Version) -> Cmp {
        self.core.cmp(&other.core).then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Cmp::Equal,
            (true, false) => Cmp::Greater,
            (false, true) => Cmp::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(&other.pre) {
                    let o = match (a.parse::<u64>(), b.parse::<u64>()) {
                        (Ok(x), Ok(y)) => x.cmp(&y),
                        (Ok(_), Err(_)) => Cmp::Less,
                        (Err(_), Ok(_)) => Cmp::Greater,
                        (Err(_), Err(_)) => a.cmp(b),
                    };
                    if o != Cmp::Equal {
                        return o;
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Which build is this

/// The four builds the release workflow makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    WindowsZip,
    MacZip,
    AppImage,
    Tarball,
}

impl Kind {
    /// Which file suits this machine, from its system, its processor and whether it's running from an AppImage.
    pub fn detect(os: &str, arch: &str, appimage: bool) -> Option<Kind> {
        match (os, arch) {
            ("windows", "x86_64") => Some(Kind::WindowsZip),
            ("macos", _) => Some(Kind::MacZip),
            ("linux", "x86_64") => Some(if appimage { Kind::AppImage } else { Kind::Tarball }),
            _ => None,
        }
    }

    /// `barro-<version>-<platform>.<ext>`, exactly as `docs/RELEASING.md` lists them.
    pub fn file_name(self, version: &str) -> String {
        match self {
            Kind::WindowsZip => format!("barro-{version}-windows-x86_64.zip"),
            Kind::MacZip => format!("barro-{version}-macos-universal.zip"),
            Kind::AppImage => format!("barro-{version}-linux-x86_64.AppImage"),
            Kind::Tarball => format!("barro-{version}-linux-x86_64.tar.gz"),
        }
    }

    /// Where the program sits inside the archive (the AppImage is the program itself).
    fn inner_path(self, version: &str) -> Option<String> {
        match self {
            Kind::WindowsZip => Some(format!("barro-{version}-windows-x86_64/barro.exe")),
            Kind::Tarball => Some(format!("barro-{version}-linux-x86_64/barro")),
            Kind::MacZip | Kind::AppImage => None,
        }
    }
}

pub fn sums_name(version: &str) -> String {
    format!("barro-{version}-SHA256SUMS.txt")
}

/// What gets replaced, and what's started again afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub kind: Kind,
    /// The file, or on a Mac the `.app` folder, that the new build takes the place of.
    pub path: PathBuf,
    /// What to start for the restart.
    pub restart: PathBuf,
}

impl Target {
    /// The running copy of Barro. `BARRO_UPDATE_TARGET` names a file to replace instead, so a test or a capture never touches the real one.
    pub fn detect(kind: Kind) -> Option<Target> {
        if let Some(p) = std::env::var_os("BARRO_UPDATE_TARGET") {
            let path = PathBuf::from(p);
            return Some(Target { kind, restart: path.clone(), path });
        }
        match kind {
            Kind::AppImage => {
                let path = PathBuf::from(std::env::var_os("APPIMAGE")?);
                Some(Target { kind, restart: path.clone(), path })
            }
            Kind::Tarball | Kind::WindowsZip => {
                let path = std::env::current_exe().ok()?.canonicalize().ok()?;
                Some(Target { kind, restart: path.clone(), path })
            }
            Kind::MacZip => {
                let bundle = mac_bundle(&std::env::current_exe().ok()?.canonicalize().ok()?)?;
                Some(Target { kind, restart: bundle.clone(), path: bundle })
            }
        }
    }

    /// Whether Barro can put files beside what it replaces (a copy in `/usr/bin` or `/Applications` owned by someone else can't).
    pub fn writable(&self) -> bool {
        let Some(dir) = self.path.parent() else { return false };
        let probe = dir.join(format!(".barro-probe-{}", std::process::id()));
        let ok = File::create(&probe).is_ok();
        let _ = fs::remove_file(&probe);
        ok
    }

    fn work_dir(&self) -> PathBuf {
        self.path.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    }
}

/// `/Applications/Barro.app` from `/Applications/Barro.app/Contents/MacOS/barro`.
pub fn mac_bundle(exe: &Path) -> Option<PathBuf> {
    let bundle = exe.parent()?.parent()?.parent()?;
    (bundle.extension()? == "app" && exe.parent()?.file_name()? == "MacOS").then(|| bundle.to_path_buf())
}

// ---------------------------------------------------------------------------------------------
// The release

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ApiAsset {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    pub browser_download_url: String,
}

/// Everything needed to install: the build for this machine and the checksums to hold it to.
#[derive(Clone, Debug)]
pub struct Plan {
    pub asset: ApiAsset,
    pub sums: ApiAsset,
    pub target: Target,
}

/// A published release newer than this one.
#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    /// The release's page, for reading the notes and for downloading by hand.
    pub page: String,
    pub notes: String,
    /// None when there's no build for this machine, no checksums, or Barro isn't somewhere it can replace itself: then it only points at the page.
    pub plan: Option<Plan>,
}

/// The build and the checksums for `kind` in a release, if both are there.
fn pick_assets(assets: &[ApiAsset], version: &str, kind: Kind) -> Option<(ApiAsset, ApiAsset)> {
    let want = kind.file_name(version);
    let sums = sums_name(version);
    let find = |name: &str| assets.iter().find(|a| a.name == name).cloned();
    let asset = find(&want).filter(|a| a.size > 0)?;
    Some((asset, find(&sums)?))
}

/// The start of the release notes, for the question: a dozen lines at most.
pub fn notes_summary(body: &str) -> String {
    let text: Vec<&str> = body.lines().map(str::trim_end).skip_while(|l| l.trim().is_empty()).take(12).collect();
    let mut text = text.join("\n").trim().to_string();
    if text.chars().count() > 700 {
        text = text.chars().take(700).collect::<String>().trim_end().to_string() + "...";
    }
    text
}

// ---------------------------------------------------------------------------------------------
// What Barro knows between runs

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Dismissed {
    pub version: String,
    /// "Skip this version" (the menu stops offering it too) as against "Not now".
    pub skipped: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Prefs {
    /// The setting: whether Barro looks for updates by itself.
    #[serde(default = "yes")]
    pub check: bool,
    /// When the last check ran, in seconds since 1970.
    #[serde(default)]
    pub last_check: u64,
    /// The version you last answered the question for.
    #[serde(default)]
    pub dismissed: Option<Dismissed>,
}

fn yes() -> bool {
    true
}

impl Default for Prefs {
    fn default() -> Prefs {
        Prefs { check: true, last_check: 0, dismissed: None }
    }
}

impl Prefs {
    /// Time for the automatic check: it's on, and the last one was over a day ago (or the clock went backwards).
    pub fn due(&self, now: u64) -> bool {
        self.check && (self.last_check > now || now - self.last_check >= CHECK_EVERY_SECS)
    }

    /// Whether to put the question for this version: not if you've already answered it.
    pub fn should_ask(&self, version: &Version) -> bool {
        !self.dismissed.as_ref().is_some_and(|d| Version::parse(&d.version).is_some_and(|v| v == *version))
    }

    pub fn skipped(&self, version: &Version) -> bool {
        self.dismissed.as_ref().is_some_and(|d| d.skipped && Version::parse(&d.version).is_some_and(|v| v == *version))
    }

    fn file() -> Option<PathBuf> {
        Some(config_dir()?.join("update.json"))
    }

    pub fn load() -> Prefs {
        Prefs::file().and_then(|p| fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Saved at once whenever it changes. A failure is only logged: it must never get in the way of sculpting.
    pub fn save(&self) {
        let Some(path) = Prefs::file() else { return };
        let result = crate::io::atomic::write(&path, false, |w| serde_json::to_writer_pretty(w, self).map_err(Into::into));
        if let Err(e) = result {
            log::warn!("couldn't save the update settings: {e:#}");
        }
    }
}

/// The folder for Barro's own preferences.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("BARRO_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    if cfg!(windows) {
        return std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Barro"));
    }
    if cfg!(target_os = "macos") {
        return std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/Barro"));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("barro"))
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// ---------------------------------------------------------------------------------------------
// Asking GitHub

/// Where the check goes, and for what.
#[derive(Clone, Debug)]
pub struct Env {
    pub url: String,
    pub current: Version,
    /// What this machine would replace, if there's a build for it and Barro is somewhere it can be replaced.
    pub target: Option<Target>,
    /// Plain `http://` is only allowed when `BARRO_UPDATE_URL` was set by hand (a test server).
    pub allow_http: bool,
}

impl Env {
    pub fn from_process() -> Env {
        let over = std::env::var("BARRO_UPDATE_URL").ok().filter(|u| !u.is_empty());
        let appimage = std::env::var_os("APPIMAGE").is_some_and(|p| Path::new(&p).is_file());
        let kind = Kind::detect(std::env::consts::OS, std::env::consts::ARCH, appimage);
        Env { allow_http: over.is_some(), url: over.unwrap_or_else(|| LATEST_URL.into()), current: Version::current(), target: kind.and_then(Target::detect) }
    }
}

/// Why a check found nothing, so the caller knows whether to try again tomorrow or next start.
#[derive(Debug)]
pub enum CheckError {
    /// No answer at all: offline, or GitHub unreachable. Quiet, and tried again at the next start.
    Offline(String),
    /// GitHub answered with something other than a release (rate limited, no releases yet). Quiet, and counts as today's check.
    Status(u16),
    /// An answer that isn't a release we understand.
    Odd(String),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CheckError::Offline(e) => write!(f, "couldn't reach GitHub ({e})"),
            CheckError::Status(403 | 429) => write!(f, "GitHub is limiting requests for now"),
            CheckError::Status(404) => write!(f, "no releases published yet"),
            CheckError::Status(s) => write!(f, "GitHub answered {s}"),
            CheckError::Odd(e) => write!(f, "{e}"),
        }
    }
}

fn agent(env: &Env, whole: Duration) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .timeout_recv_body(Some(whole))
        .https_only(!env.allow_http)
        .http_status_as_error(false)
        .user_agent(format!("barro/{}", env!("CARGO_PKG_VERSION")))
        .build();
    ureq::Agent::new_with_config(config)
}

/// Asks for the newest published release. `Ok(None)` is "you're up to date".
pub fn check(env: &Env) -> Result<Option<Release>, CheckError> {
    let mut resp = agent(env, Duration::from_secs(30)).get(&env.url).header("Accept", "application/vnd.github+json").call().map_err(|e| CheckError::Offline(e.to_string()))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(CheckError::Status(status));
    }
    let api: ApiRelease = resp.body_mut().read_json().map_err(|e| CheckError::Odd(format!("GitHub's answer wasn't a release ({e})")))?;
    release_from(env, api)
}

fn release_from(env: &Env, api: ApiRelease) -> Result<Option<Release>, CheckError> {
    if api.draft || api.prerelease {
        return Ok(None);
    }
    let version = Version::parse(&api.tag_name).ok_or_else(|| CheckError::Odd(format!("the newest release's tag {:?} isn't a version", api.tag_name)))?;
    if version <= env.current {
        return Ok(None);
    }
    let plan = env.target.as_ref().and_then(|target| {
        let (asset, sums) = pick_assets(&api.assets, version.text(), target.kind)?;
        // Downloads only come from https (or the test server), whatever the release's JSON says.
        let ok = |u: &str| u.starts_with("https://") || (env.allow_http && u.starts_with("http://"));
        (ok(&asset.browser_download_url) && ok(&sums.browser_download_url) && target.writable()).then(|| Plan { asset, sums, target: target.clone() })
    });
    let page = if api.html_url.starts_with("https://") { api.html_url } else { RELEASES_PAGE.into() };
    Ok(Some(Release { version, page, notes: notes_summary(api.body.as_deref().unwrap_or("")), plan }))
}

// ---------------------------------------------------------------------------------------------
// Getting it and putting it in

/// How far along the worker is, read by the window each frame.
#[derive(Default)]
pub struct Shared {
    pub done: AtomicU64,
    pub total: AtomicU64,
    stage: AtomicU8,
    pub cancel: AtomicBool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Downloading,
    Checking,
    Installing,
}

impl Shared {
    pub fn stage(&self) -> Stage {
        match self.stage.load(Ordering::Relaxed) {
            0 => Stage::Downloading,
            1 => Stage::Checking,
            _ => Stage::Installing,
        }
    }
    fn set(&self, s: Stage) {
        self.stage.store(s as u8, Ordering::Relaxed);
    }
    /// Past this the swap has begun, so it can't be stopped halfway.
    pub fn cancellable(&self) -> bool {
        self.stage() != Stage::Installing
    }
}

/// The reader gave up because you pressed Cancel.
#[derive(Debug)]
pub struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cancelled")
    }
}
impl std::error::Error for Cancelled {}

/// Streams `url` into `dest`, counting and hashing as it goes. Gives back the sha256 in hex.
fn download(env: &Env, url: &str, dest: &Path, expect: u64, shared: &Shared) -> Result<String> {
    let mut resp = agent(env, Duration::from_secs(30 * 60)).get(url).call().context("couldn't reach the download")?;
    if resp.status().as_u16() != 200 {
        bail!("the download answered {}", resp.status().as_u16());
    }
    let mut reader = resp.body_mut().as_reader();
    let mut file = File::create(dest).with_context(|| format!("couldn't create {}", dest.display()))?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 64 << 10];
    let mut got = 0u64;
    loop {
        if shared.cancel.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        let n = reader.read(&mut buf).context("the download stopped part way")?;
        if n == 0 {
            break;
        }
        got += n as u64;
        if got > expect {
            bail!("the download is bigger than the {expect} bytes GitHub lists");
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n]).context("couldn't write the download (is the disk full?)")?;
        shared.done.store(got, Ordering::Relaxed);
    }
    if got != expect {
        bail!("the download was cut short ({got} of {expect} bytes)");
    }
    file.sync_all().ok();
    Ok(hex(&hash.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The checksum for `name` in a file written by `sha256sum` (`<hash>  <name>`, or `<hash> *<name>`).
pub fn parse_sums(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (hash, rest) = l.trim().split_once(char::is_whitespace)?;
        let file = rest.trim_start().trim_start_matches('*');
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hash.to_ascii_lowercase())
    })
}

fn sums_for(env: &Env, plan: &Plan) -> Result<String> {
    let mut resp = agent(env, Duration::from_secs(30)).get(&plan.sums.browser_download_url).call().context("couldn't reach the checksums")?;
    if resp.status().as_u16() != 200 {
        bail!("the checksums answered {}", resp.status().as_u16());
    }
    let text = resp.body_mut().with_config().limit(1 << 20).read_to_string().context("couldn't read the checksums")?;
    parse_sums(&text, &plan.asset.name).ok_or_else(|| anyhow!("the release's checksums don't list {}", plan.asset.name))
}

/// Downloads, checks and swaps in the new build. Progress goes to `shared`; every temporary file is gone afterwards, success or not.
pub fn install(env: &Env, release: &Release, shared: &Shared) -> Result<()> {
    let plan = release.plan.as_ref().ok_or_else(|| anyhow!("there's no build here to install"))?;
    let version = release.version.text();
    let dir = plan.target.work_dir();
    let part = dir.join(format!(".barro-update-{version}.part"));
    let staged = dir.join(format!(".barro-update-{version}.new"));
    shared.total.store(plan.asset.size, Ordering::Relaxed);
    shared.done.store(0, Ordering::Relaxed);
    shared.set(Stage::Downloading);
    let result = (|| -> Result<()> {
        let want = sums_for(env, plan)?;
        let got = download(env, &plan.asset.browser_download_url, &part, plan.asset.size, shared)?;
        shared.set(Stage::Checking);
        if got != want {
            bail!("the download doesn't match its checksum, so it wasn't installed");
        }
        if shared.cancel.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        shared.set(Stage::Installing);
        install_archive(&plan.target, version, &part, &staged)
    })();
    let _ = fs::remove_file(&part);
    let _ = fs::remove_file(&staged);
    let _ = fs::remove_dir_all(&staged);
    result
}

/// Puts what was downloaded (already checked) in place of `target`. `staged` is where it's unpacked first, on the same disk so the final step is a rename.
pub fn install_archive(target: &Target, version: &str, archive: &Path, staged: &Path) -> Result<()> {
    match target.kind {
        Kind::AppImage => {
            let mut magic = [0u8; 4];
            File::open(archive)?.read_exact(&mut magic).ok();
            if &magic != b"\x7fELF" {
                bail!("the download isn't a program");
            }
            copy_mode(&target.path, archive);
            swap_file(archive, &target.path, cfg!(windows))
        }
        Kind::Tarball => {
            extract_tar_entry(archive, &target.kind.inner_path(version).unwrap_or_default(), staged)?;
            copy_mode(&target.path, staged);
            swap_file(staged, &target.path, cfg!(windows))
        }
        Kind::WindowsZip => {
            extract_zip_entry(archive, &target.kind.inner_path(version).unwrap_or_default(), staged)?;
            swap_file(staged, &target.path, cfg!(windows))
        }
        Kind::MacZip => {
            let _ = fs::remove_dir_all(staged);
            extract_zip_folder(archive, "Barro.app", staged)?;
            swap_folder(staged, &target.path)
        }
    }
}

/// Gives `new` the permissions of the file it replaces (or plain executable), so a moved-aside copy doesn't lose its run bit.
fn copy_mode(like: &Path, new: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(like).map_or(0o755, |m| m.permissions().mode() & 0o777) | 0o111;
        let _ = fs::set_permissions(new, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (like, new);
}

/// `new` takes the place of `target`. Linux and macOS rename straight over a running program (the old copy lives on for the
/// process that has it open). Windows won't allow that but will rename a running .exe, so the old one is moved aside first
/// (`barro.exe.old`, deleted at the next start) and moved back if the second step fails.
pub fn swap_file(new: &Path, target: &Path, move_aside: bool) -> Result<()> {
    if !move_aside {
        return fs::rename(new, target).with_context(|| format!("couldn't put the new build at {}", target.display()));
    }
    let aside = old_name(target);
    let _ = fs::remove_file(&aside);
    fs::rename(target, &aside).with_context(|| format!("couldn't move {} aside", target.display()))?;
    if let Err(e) = fs::rename(new, target) {
        let _ = fs::rename(&aside, target);
        return Err(e).with_context(|| format!("couldn't put the new build at {}", target.display()));
    }
    Ok(())
}

fn old_name(target: &Path) -> PathBuf {
    let mut name = target.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".old");
    target.with_file_name(name)
}

/// The same for a folder (the Mac app): the old one is renamed out of the way, the new one renamed in, then the old one deleted.
pub fn swap_folder(new: &Path, target: &Path) -> Result<()> {
    let mut name = target.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".old-{}", std::process::id()));
    let aside = target.with_file_name(name);
    let _ = fs::remove_dir_all(&aside);
    fs::rename(target, &aside).with_context(|| format!("couldn't move {} aside", target.display()))?;
    if let Err(e) = fs::rename(new, target) {
        let _ = fs::rename(&aside, target);
        return Err(e).with_context(|| format!("couldn't put the new app at {}", target.display()));
    }
    let _ = fs::remove_dir_all(&aside);
    Ok(())
}

/// Deletes the `.old` copy a Windows update left behind, once the process that was using it is gone.
pub fn tidy_after_update() {
    if cfg!(windows) {
        if let Some(exe) = std::env::current_exe().ok() {
            let _ = fs::remove_file(old_name(&exe));
        }
    }
}

fn extract_tar_entry(archive: &Path, inner: &str, dest: &Path) -> Result<()> {
    let gz = flate2::read::GzDecoder::new(File::open(archive)?);
    let mut tar = tar::Archive::new(gz);
    for entry in tar.entries().context("the download isn't a tarball")? {
        let mut entry = entry?;
        if entry.path()?.to_str() == Some(inner) {
            let mut out = File::create(dest)?;
            std::io::copy(&mut entry, &mut out)?;
            out.sync_all().ok();
            return Ok(());
        }
    }
    bail!("{inner} isn't in the download")
}

fn extract_zip_entry(archive: &Path, inner: &str, dest: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(archive)?).context("the download isn't a zip")?;
    let mut entry = zip.by_name(inner).map_err(|_| anyhow!("{inner} isn't in the download"))?;
    let mut out = File::create(dest)?;
    std::io::copy(&mut entry, &mut out)?;
    out.sync_all().ok();
    Ok(())
}

/// Unpacks the folder `top` of a zip into `dest`, keeping run bits and symbolic links, and refusing any name that climbs out.
fn extract_zip_folder(archive: &Path, top: &str, dest: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(archive)?).context("the download isn't a zip")?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name = entry.enclosed_name().ok_or_else(|| anyhow!("the download has a file name that points outside its folder"))?;
        let Ok(rel) = name.strip_prefix(top) else { continue };
        let out = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(dir) = out.parent() {
            fs::create_dir_all(dir)?;
        }
        let mode = entry.unix_mode();
        if mode.is_some_and(|m| m & 0o170000 == 0o120000) {
            let mut link = String::new();
            entry.read_to_string(&mut link)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(link, &out)?;
            #[cfg(not(unix))]
            let _ = link;
            continue;
        }
        let mut file = File::create(&out)?;
        std::io::copy(&mut entry, &mut file)?;
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&out, fs::Permissions::from_mode(m & 0o777))?;
        }
    }
    if !dest.is_dir() {
        bail!("{top} isn't in the download");
    }
    Ok(())
}

/// Starts the new Barro. The caller closes this one straight after, once nothing unsaved is left.
pub fn restart(target: &Target) -> Result<()> {
    let mut cmd = if target.kind == Kind::MacZip {
        let mut c = std::process::Command::new("open");
        c.arg("-n").arg(&target.restart);
        c
    } else {
        let mut c = std::process::Command::new(&target.restart);
        // An AppImage sets these for its own run, and the next one sets them again.
        c.env_remove("APPDIR").env_remove("ARGV0").env_remove("OWD");
        c
    };
    cmd.spawn().with_context(|| format!("couldn't start {}", target.restart.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::tests::temp_dir;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::Arc;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn versions_parse_and_compare() {
        assert!(v("0.2.0") > v("0.1.9"));
        assert!(v("v0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert_eq!(v("v1.2.3"), v("1.2.3"));
        assert_eq!(v("1.2.3+build5"), v("1.2.3"));
        assert_eq!(v("v0.2.0").text(), "0.2.0");
        // A release beats its own pre-releases; pre-releases order as semver says.
        assert!(v("1.0.0") > v("1.0.0-rc.1"));
        assert!(v("1.0.0-rc.2") > v("1.0.0-rc.1"));
        assert!(v("1.0.0-rc.10") > v("1.0.0-rc.9"));
        assert!(v("1.0.0-beta") > v("1.0.0-alpha.7"));
        assert!(v("1.0.0-alpha.1") > v("1.0.0-alpha"));
        assert!(v("1.0.0-alpha.beta") > v("1.0.0-alpha.1"));
        assert!(v("1.0.1-rc.1") > v("1.0.0"));
    }

    #[test]
    fn rubbish_isnt_a_version() {
        for bad in ["", "v", "1", "1.2", "1.2.3.4", "1.2.x", "latest", "1.2.3-", "1.2.3-a..b", "../1.2.3", "1.2.3/../../x", "1.2.3 4"] {
            assert!(Version::parse(bad).is_none(), "{bad:?}");
        }
        assert!(Version::current() >= v("0.1.0"));
    }

    #[test]
    fn the_right_file_for_each_machine() {
        assert_eq!(Kind::detect("windows", "x86_64", false), Some(Kind::WindowsZip));
        assert_eq!(Kind::detect("macos", "aarch64", false), Some(Kind::MacZip));
        assert_eq!(Kind::detect("macos", "x86_64", false), Some(Kind::MacZip));
        assert_eq!(Kind::detect("linux", "x86_64", true), Some(Kind::AppImage));
        assert_eq!(Kind::detect("linux", "x86_64", false), Some(Kind::Tarball));
        assert_eq!(Kind::detect("linux", "aarch64", false), None);
        assert_eq!(Kind::detect("windows", "aarch64", false), None);
        // The names are the ones docs/RELEASING.md and the workflow use.
        assert_eq!(Kind::WindowsZip.file_name("0.2.0"), "barro-0.2.0-windows-x86_64.zip");
        assert_eq!(Kind::MacZip.file_name("0.2.0"), "barro-0.2.0-macos-universal.zip");
        assert_eq!(Kind::AppImage.file_name("0.2.0"), "barro-0.2.0-linux-x86_64.AppImage");
        assert_eq!(Kind::Tarball.file_name("0.2.0"), "barro-0.2.0-linux-x86_64.tar.gz");
        assert_eq!(sums_name("0.2.0"), "barro-0.2.0-SHA256SUMS.txt");
        assert_eq!(Kind::Tarball.inner_path("0.2.0").unwrap(), "barro-0.2.0-linux-x86_64/barro");
        assert_eq!(Kind::WindowsZip.inner_path("0.2.0").unwrap(), "barro-0.2.0-windows-x86_64/barro.exe");
    }

    fn asset(name: &str, size: u64) -> ApiAsset {
        ApiAsset { name: name.into(), size, browser_download_url: format!("https://example.invalid/{name}") }
    }

    fn all_assets(version: &str) -> Vec<ApiAsset> {
        let mut a: Vec<ApiAsset> = [Kind::WindowsZip, Kind::MacZip, Kind::AppImage, Kind::Tarball].iter().map(|k| asset(&k.file_name(version), 1000)).collect();
        a.push(asset(&sums_name(version), 300));
        a
    }

    #[test]
    fn picks_this_platforms_build_and_the_checksums() {
        let assets = all_assets("0.2.0");
        for kind in [Kind::WindowsZip, Kind::MacZip, Kind::AppImage, Kind::Tarball] {
            let (a, s) = pick_assets(&assets, "0.2.0", kind).unwrap();
            assert_eq!(a.name, kind.file_name("0.2.0"));
            assert_eq!(s.name, "barro-0.2.0-SHA256SUMS.txt");
        }
        // Another version's files don't count.
        assert!(pick_assets(&assets, "0.3.0", Kind::Tarball).is_none());
        // No checksums, no update: the build isn't offered without a way to check it.
        let no_sums: Vec<ApiAsset> = assets.iter().filter(|a| !a.name.contains("SHA256")).cloned().collect();
        assert!(pick_assets(&no_sums, "0.2.0", Kind::Tarball).is_none());
        // A build with nothing in it isn't one.
        let empty = vec![asset(&Kind::Tarball.file_name("0.2.0"), 0), asset(&sums_name("0.2.0"), 10)];
        assert!(pick_assets(&empty, "0.2.0", Kind::Tarball).is_none());
    }

    #[test]
    fn reads_github_json() {
        let json = r#"{"tag_name":"v0.2.0","html_url":"https://github.com/schme16/barro/releases/tag/v0.2.0","draft":false,"prerelease":false,
            "body":"Barro 0.2.0\n\n- Masking\n- Updates","unrelated":[1,2],
            "assets":[{"name":"barro-0.2.0-linux-x86_64.tar.gz","size":12,"browser_download_url":"https://github.com/x/y","id":5},
                      {"name":"barro-0.2.0-SHA256SUMS.txt","size":3,"browser_download_url":"https://github.com/x/z"}]}"#;
        let api: ApiRelease = serde_json::from_str(json).unwrap();
        assert_eq!(api.tag_name, "v0.2.0");
        assert_eq!(api.assets.len(), 2);
        let (a, s) = pick_assets(&api.assets, "0.2.0", Kind::Tarball).unwrap();
        assert_eq!((a.size, s.size), (12, 3));
    }

    #[test]
    fn drafts_prereleases_and_old_versions_are_nothing() {
        let env = Env { url: String::new(), current: v("0.2.0"), target: None, allow_http: false };
        let make = |tag: &str, draft: bool, pre: bool| ApiRelease { tag_name: tag.into(), html_url: "https://github.com/x".into(), body: None, draft, prerelease: pre, assets: vec![] };
        assert!(release_from(&env, make("v0.3.0", true, false)).unwrap().is_none());
        assert!(release_from(&env, make("v0.3.0", false, true)).unwrap().is_none());
        assert!(release_from(&env, make("v0.2.0", false, false)).unwrap().is_none());
        assert!(release_from(&env, make("v0.1.0", false, false)).unwrap().is_none());
        let r = release_from(&env, make("v0.3.0", false, false)).unwrap().unwrap();
        assert_eq!(r.version.text(), "0.3.0");
        assert!(r.plan.is_none());
        assert!(matches!(release_from(&env, make("nightly", false, false)), Err(CheckError::Odd(_))));
    }

    #[test]
    fn checksum_lines_are_found_by_name() {
        let h1 = "a".repeat(64);
        let h2 = "B".repeat(64);
        let text = format!("{h1}  barro-0.2.0-linux-x86_64.AppImage\n{h2} *barro-0.2.0-linux-x86_64.tar.gz\nnot a line\n{}  short\n", "c".repeat(10));
        assert_eq!(parse_sums(&text, "barro-0.2.0-linux-x86_64.AppImage").unwrap(), h1);
        assert_eq!(parse_sums(&text, "barro-0.2.0-linux-x86_64.tar.gz").unwrap(), "b".repeat(64));
        assert!(parse_sums(&text, "barro-0.2.0-macos-universal.zip").is_none());
        assert!(parse_sums(&text, "short").is_none());
        // A name that only ends the same way doesn't match.
        assert!(parse_sums(&text, "x86_64.tar.gz").is_none());
    }

    #[test]
    fn the_daily_check_and_asking_once() {
        let mut p = Prefs::default();
        assert!(p.due(1_000_000));
        p.last_check = 1_000_000;
        assert!(!p.due(1_000_000 + CHECK_EVERY_SECS - 1));
        assert!(p.due(1_000_000 + CHECK_EVERY_SECS));
        assert!(p.due(500), "a clock set back doesn't stop the check for good");
        p.check = false;
        assert!(!p.due(u64::MAX / 2), "the setting wins");
        // Asked once per version; the next version is asked again.
        assert!(p.should_ask(&v("0.2.0")));
        p.dismissed = Some(Dismissed { version: "0.2.0".into(), skipped: false });
        assert!(!p.should_ask(&v("v0.2.0")));
        assert!(!p.skipped(&v("0.2.0")));
        assert!(p.should_ask(&v("0.2.1")));
        p.dismissed = Some(Dismissed { version: "0.2.0".into(), skipped: true });
        assert!(p.skipped(&v("0.2.0")));
        assert!(!p.skipped(&v("0.3.0")));
    }

    #[test]
    fn prefs_survive_a_round_trip_and_odd_files() {
        let p = Prefs { check: false, last_check: 42, dismissed: Some(Dismissed { version: "1.0.0".into(), skipped: true }) };
        let back: Prefs = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert_eq!(back, p);
        // A file from before a field existed, or with a stranger's field in it, still reads.
        assert_eq!(serde_json::from_str::<Prefs>("{}").unwrap(), Prefs::default());
        assert!(serde_json::from_str::<Prefs>(r#"{"check":false,"future":1}"#).is_ok_and(|p| !p.check));
    }

    #[test]
    fn release_notes_are_trimmed() {
        assert_eq!(notes_summary("\n\nBarro 0.2.0\n- one\n"), "Barro 0.2.0\n- one");
        let long = "word ".repeat(400);
        let s = notes_summary(&long);
        assert!(s.chars().count() <= 703 && s.ends_with("..."));
        let many = (0..40).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        assert_eq!(notes_summary(&many).lines().count(), 12);
    }

    #[test]
    fn finds_the_mac_bundle() {
        assert_eq!(mac_bundle(Path::new("/Applications/Barro.app/Contents/MacOS/barro")), Some(PathBuf::from("/Applications/Barro.app")));
        assert_eq!(mac_bundle(Path::new("/usr/local/bin/barro")), None);
        assert_eq!(mac_bundle(Path::new("/Users/x/Barro.app/barro")), None);
    }

    // ---- files on disk

    fn tarball(version: &str, program: &[u8]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        for (name, data, mode) in [("LICENSE", &b"MIT"[..], 0o644), ("barro", program, 0o755), ("barro.desktop", &b"[Desktop Entry]"[..], 0o644)] {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(mode);
            h.set_cksum();
            tar.append_data(&mut h, format!("barro-{version}-linux-x86_64/{name}"), data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn zipped(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data, mode) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default().unix_permissions(*mode)).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    #[test]
    fn unpacks_the_program_from_a_tarball_and_swaps_it_in() {
        let dir = temp_dir("upd-tar");
        let archive = dir.join("a.tar.gz");
        fs::write(&archive, tarball("0.2.0", b"NEW PROGRAM")).unwrap();
        let target_path = dir.join("barro");
        fs::write(&target_path, b"OLD").unwrap();
        let target = Target { kind: Kind::Tarball, path: target_path.clone(), restart: target_path.clone() };
        install_archive(&target, "0.2.0", &archive, &dir.join("new")).unwrap();
        assert_eq!(fs::read(&target_path).unwrap(), b"NEW PROGRAM");
        assert!(!dir.join("new").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(fs::metadata(&target_path).unwrap().permissions().mode() & 0o100 != 0, "still runs");
        }
        // The wrong version's folder isn't in it, and nothing is touched.
        let err = install_archive(&target, "0.9.0", &archive, &dir.join("new")).unwrap_err();
        assert!(err.to_string().contains("isn't in the download"));
        assert_eq!(fs::read(&target_path).unwrap(), b"NEW PROGRAM");
    }

    #[test]
    fn unpacks_the_exe_from_a_zip_and_keeps_the_old_one_aside() {
        let dir = temp_dir("upd-win");
        let archive = dir.join("a.zip");
        fs::write(&archive, zipped(&[("barro-0.2.0-windows-x86_64/LICENSE", b"MIT", 0o644), ("barro-0.2.0-windows-x86_64/barro.exe", b"NEW EXE", 0o755)])).unwrap();
        let exe = dir.join("barro.exe");
        fs::write(&exe, b"OLD EXE").unwrap();
        extract_zip_entry(&archive, "barro-0.2.0-windows-x86_64/barro.exe", &dir.join("new")).unwrap();
        // Windows' way: the running file is renamed aside, the new one takes its name.
        swap_file(&dir.join("new"), &exe, true).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"NEW EXE");
        assert_eq!(fs::read(dir.join("barro.exe.old")).unwrap(), b"OLD EXE");
        // A second update replaces the leftover.
        fs::write(dir.join("new"), b"NEWER").unwrap();
        swap_file(&dir.join("new"), &exe, true).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"NEWER");
        assert_eq!(fs::read(dir.join("barro.exe.old")).unwrap(), b"NEW EXE");
        // If the new file isn't there, the old one goes back.
        assert!(swap_file(&dir.join("nothing"), &exe, true).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"NEWER");
    }

    #[test]
    fn replaces_a_mac_app_folder_and_refuses_names_that_climb_out() {
        let dir = temp_dir("upd-mac");
        let archive = dir.join("a.zip");
        fs::write(&archive, zipped(&[("Barro.app/Contents/MacOS/barro", b"NEW", 0o755), ("Barro.app/Contents/Info.plist", b"<plist/>", 0o644), ("__MACOSX/junk", b"x", 0o644)])).unwrap();
        let app = dir.join("Barro.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::write(app.join("Contents/MacOS/barro"), b"OLD").unwrap();
        fs::write(app.join("Contents/stale"), b"gone").unwrap();
        let target = Target { kind: Kind::MacZip, path: app.clone(), restart: app.clone() };
        install_archive(&target, "0.2.0", &archive, &dir.join(".staged")).unwrap();
        assert_eq!(fs::read(app.join("Contents/MacOS/barro")).unwrap(), b"NEW");
        assert!(app.join("Contents/Info.plist").is_file());
        assert!(!app.join("Contents/stale").exists(), "the old bundle is replaced whole");
        assert!(!dir.join("__MACOSX").exists() && !dir.join(".staged").exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2, "only the zip and the app are left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(fs::metadata(app.join("Contents/MacOS/barro")).unwrap().permissions().mode() & 0o100 != 0);
        }
        // A name with ../ in it stops the whole install before anything moves.
        let bad = dir.join("bad.zip");
        fs::write(&bad, zipped(&[("Barro.app/../../evil", b"x", 0o644)])).unwrap();
        assert!(install_archive(&target, "0.2.0", &bad, &dir.join(".staged2")).is_err());
        assert_eq!(fs::read(app.join("Contents/MacOS/barro")).unwrap(), b"NEW");
        assert!(!dir.parent().unwrap().join("evil").exists());
    }

    #[test]
    fn an_appimage_must_be_a_program() {
        let dir = temp_dir("upd-appimage");
        let target_path = dir.join("Barro.AppImage");
        fs::write(&target_path, b"\x7fELF old").unwrap();
        let target = Target { kind: Kind::AppImage, path: target_path.clone(), restart: target_path.clone() };
        let part = dir.join("part");
        fs::write(&part, b"<html>an error page").unwrap();
        assert!(install_archive(&target, "0.2.0", &part, &dir.join("unused")).is_err());
        assert_eq!(fs::read(&target_path).unwrap(), b"\x7fELF old");
        fs::write(&part, b"\x7fELF new").unwrap();
        install_archive(&target, "0.2.0", &part, &dir.join("unused")).unwrap();
        assert_eq!(fs::read(&target_path).unwrap(), b"\x7fELF new");
    }

    // ---- over the wire, against a server on this machine

    /// Serves `files` (path -> body) on 127.0.0.1 until the test ends. Returns the base URL.
    fn serve(files: HashMap<String, Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let files = Arc::new(files);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let files = files.clone();
                std::thread::spawn(move || {
                    let mut line = String::new();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    if reader.read_line(&mut line).is_err() {
                        return;
                    }
                    loop {
                        let mut h = String::new();
                        if reader.read_line(&mut h).unwrap_or(0) <= 2 {
                            break;
                        }
                    }
                    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let mut out = stream;
                    match files.get(&path) {
                        Some(body) => {
                            let _ = write!(out, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                            let _ = out.write_all(body);
                        }
                        None => {
                            let _ = write!(out, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                    }
                });
            }
        });
        base
    }

    fn sha(bytes: &[u8]) -> String {
        hex(&Sha256::digest(bytes))
    }

    /// A release on a local server for `target`, with the asset listed at `size` and its checksum as `sum` (to make bad ones).
    fn fixture(body: Vec<u8>, size: Option<u64>, sum: Option<String>, target: &Target) -> (Env, Release) {
        let name = target.kind.file_name("0.2.0");
        let sums = format!("{}  {name}\n", sum.unwrap_or_else(|| sha(&body)));
        let listed = size.unwrap_or(body.len() as u64);
        let mut files = HashMap::new();
        files.insert(format!("/{name}"), body);
        files.insert("/sums".to_string(), sums.into_bytes());
        let base = serve(files);
        let api = format!(
            r#"{{"tag_name":"v0.2.0","html_url":"https://github.com/schme16/barro/releases/tag/v0.2.0","body":"Barro 0.2.0","assets":[
            {{"name":"{name}","size":{listed},"browser_download_url":"{base}/{name}"}},
            {{"name":"{}","size":10,"browser_download_url":"{base}/sums"}}]}}"#,
            sums_name("0.2.0")
        );
        let mut files = HashMap::new();
        files.insert("/latest".to_string(), api.into_bytes());
        let url = format!("{}/latest", serve(files));
        let env = Env { url, current: v("0.1.0"), target: Some(target.clone()), allow_http: true };
        let release = check(&env).unwrap().unwrap();
        (env, release)
    }

    #[test]
    fn the_whole_trip_checks_downloads_verifies_and_swaps() {
        let dir = temp_dir("upd-trip");
        let path = dir.join("barro");
        fs::write(&path, b"OLD").unwrap();
        let target = Target { kind: Kind::Tarball, path: path.clone(), restart: path.clone() };
        let body = tarball("0.2.0", b"NEW PROGRAM");
        let (env, release) = fixture(body.clone(), None, None, &target);
        assert_eq!(release.version.text(), "0.2.0");
        assert_eq!(release.notes, "Barro 0.2.0");
        assert_eq!(release.plan.as_ref().unwrap().asset.size, body.len() as u64);
        let shared = Shared::default();
        install(&env, &release, &shared).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"NEW PROGRAM");
        assert_eq!(shared.done.load(Ordering::Relaxed), body.len() as u64);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no download or staging file is left");
    }

    #[test]
    fn a_wrong_checksum_a_wrong_size_and_a_cancel_all_leave_the_program_alone() {
        let dir = temp_dir("upd-bad");
        let path = dir.join("barro");
        fs::write(&path, b"OLD").unwrap();
        let target = Target { kind: Kind::Tarball, path: path.clone(), restart: path.clone() };
        let body = tarball("0.2.0", b"NEW PROGRAM");

        let (env, release) = fixture(body.clone(), None, Some("0".repeat(64)), &target);
        let err = install(&env, &release, &Shared::default()).unwrap_err();
        assert!(err.to_string().contains("checksum"), "{err:#}");

        let (env, release) = fixture(body.clone(), Some(body.len() as u64 + 50), None, &target);
        let err = install(&env, &release, &Shared::default()).unwrap_err();
        assert!(err.to_string().contains("cut short"), "{err:#}");

        let (env, release) = fixture(body.clone(), Some(body.len() as u64 - 5), None, &target);
        let err = install(&env, &release, &Shared::default()).unwrap_err();
        assert!(err.to_string().contains("bigger"), "{err:#}");

        let (env, release) = fixture(body.clone(), None, None, &target);
        let shared = Shared::default();
        shared.cancel.store(true, Ordering::Relaxed);
        let err = install(&env, &release, &shared).unwrap_err();
        assert!(err.downcast_ref::<Cancelled>().is_some());

        assert_eq!(fs::read(&path).unwrap(), b"OLD");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "nothing left over");
    }

    #[test]
    fn offline_and_not_found_are_quiet_errors() {
        let dead = Env { url: "http://127.0.0.1:1/latest".into(), current: v("0.1.0"), target: None, allow_http: true };
        assert!(matches!(check(&dead), Err(CheckError::Offline(_))));
        let base = serve(HashMap::new());
        let none = Env { url: format!("{base}/latest"), current: v("0.1.0"), target: None, allow_http: true };
        assert!(matches!(check(&none), Err(CheckError::Status(404))));
        // Plain http is refused for the real address.
        let strict = Env { allow_http: false, ..none };
        assert!(matches!(check(&strict), Err(CheckError::Offline(_))));
    }

    #[test]
    fn the_program_isnt_replaced_where_it_cant_be_written() {
        let t = Target { kind: Kind::Tarball, path: PathBuf::from("/nonexistent-folder-for-barro/barro"), restart: PathBuf::new() };
        assert!(!t.writable());
        let dir = temp_dir("upd-writable");
        assert!(Target { kind: Kind::Tarball, path: dir.join("barro"), restart: PathBuf::new() }.writable());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "the probe cleans up");
    }
}
