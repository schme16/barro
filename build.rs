//! Puts the icon into the Windows .exe, so Explorer and the taskbar show it before the window opens.
//!
//! Only when `BARRO_ICO` names a .ico file (the release workflow renders one with `scripts/render-icons.sh`
//! and sets it), so an ordinary `cargo build` needs no icon and no resource compiler.
//!
//! Also notes the commit the build is from as `BARRO_COMMIT` (the short hash, with `-dirty` if there were changes not yet committed, or `unknown` with no
//! git), for `barro --version`.

fn main() {
    println!("cargo:rerun-if-env-changed=BARRO_ICO");
    println!("cargo:rerun-if-changed=build.rs");
    commit();
    if let Some(ico) = std::env::var_os("BARRO_ICO") {
        println!("cargo:rerun-if-changed={}", std::path::Path::new(&ico).display());
        embed(&ico);
    }
}

/// Notes the commit for `--version`, and asks to be run again when the commit or the files it tracks change.
fn commit() {
    let git = |args: &[&str]| std::process::Command::new("git").args(args).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    // The folder git keeps its state in (a worktree's is not `.git` beside the code), for the files that change with a commit.
    if let Some(dir) = git(&["rev-parse", "--git-dir"]) {
        println!("cargo:rerun-if-changed={dir}/HEAD");
        println!("cargo:rerun-if-changed={dir}/index");
        if let Some(head) = git(&["symbolic-ref", "-q", "HEAD"]) {
            println!("cargo:rerun-if-changed={dir}/{head}");
        }
    }
    let hash = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".to_string());
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
    println!("cargo:rustc-env=BARRO_COMMIT={hash}{}", if dirty { "-dirty" } else { "" });
}

#[cfg(windows)]
fn embed(ico: &std::ffi::OsStr) {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon(&ico.to_string_lossy());
    res.set("ProductName", "Barro");
    res.set("FileDescription", "Barro, digital sculpting");
    res.compile().expect("compile the Windows resources (the icon)");
}

// Built on Linux or macOS there's no resource compiler to ask, so the icon waits for a Windows build.
#[cfg(not(windows))]
fn embed(_ico: &std::ffi::OsStr) {}
