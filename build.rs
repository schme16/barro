//! Puts the icon into the Windows .exe, so Explorer and the taskbar show it before the window opens.
//!
//! Only when `BARRO_ICO` names a .ico file (the release workflow renders one with `scripts/render-icons.sh`
//! and sets it), so an ordinary `cargo build` needs no icon and no resource compiler.

fn main() {
    println!("cargo:rerun-if-env-changed=BARRO_ICO");
    println!("cargo:rerun-if-changed=build.rs");
    if let Some(ico) = std::env::var_os("BARRO_ICO") {
        println!("cargo:rerun-if-changed={}", std::path::Path::new(&ico).display());
        embed(&ico);
    }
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
