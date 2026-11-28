//! Writes the release icons from the SVG: `barro.ico` (Windows), `barro.icns` (macOS) and `barro-<n>.png`
//! for a few sizes. Run it with `scripts/render-icons.sh <out dir>`.

#[path = "../src/icon.rs"]
mod icon;

use std::path::PathBuf;

/// Sizes in a Windows .ico: the taskbar, title bar, Explorer views and the 256 px large icon.
const ICO_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
/// macOS .icns entries: type code and pixel size (PNG data inside, as macOS 10.7 and later read).
const ICNS_ENTRIES: [(&[u8; 4], u32); 9] = [(b"icp4", 16), (b"icp5", 32), (b"icp6", 64), (b"ic07", 128), (b"ic08", 256), (b"ic09", 512), (b"ic11", 32), (b"ic12", 64), (b"ic13", 256)];

fn ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| icon::render_png(s)).collect();
    let mut out = vec![0, 0, 1, 0];
    out.extend((sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&size, png) in sizes.iter().zip(&images) {
        // A width or height of 0 means 256.
        let dim = if size >= 256 { 0 } else { size as u8 };
        out.extend([dim, dim, 0, 0]);
        out.extend(1u16.to_le_bytes()); // colour planes
        out.extend(32u16.to_le_bytes()); // bits per pixel
        out.extend((png.len() as u32).to_le_bytes());
        out.extend(offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in images {
        out.extend(png);
    }
    out
}

fn icns() -> Vec<u8> {
    let mut body = Vec::new();
    for (code, size) in ICNS_ENTRIES {
        let png = icon::render_png(size);
        body.extend(code);
        body.extend((png.len() as u32 + 8).to_be_bytes());
        body.extend(png);
    }
    let mut out = b"icns".to_vec();
    out.extend((body.len() as u32 + 8).to_be_bytes());
    out.extend(body);
    out
}

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "target/icons".into()));
    std::fs::create_dir_all(&dir).expect("make the output folder");
    let write = |name: String, bytes: Vec<u8>| {
        println!("{} ({} bytes)", dir.join(&name).display(), bytes.len());
        std::fs::write(dir.join(name), bytes).expect("write an icon file");
    };
    write("barro.ico".into(), ico(&ICO_SIZES));
    write("barro.icns".into(), icns());
    for size in [16, 32, 48, 256, 512] {
        write(format!("barro-{size}.png"), icon::render_png(size));
    }
}
