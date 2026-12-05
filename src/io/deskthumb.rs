//! The desktop's thumbnail cache, so a file manager shows a saved project's picture beside its name.
//!
//! The freedesktop thumbnail standard keeps `~/.cache/thumbnails/<size>/<md5 of the file's address>.png`, a PNG with the address and
//! the file's modified time written into it as text; Nautilus, Dolphin, Thunar and the others look there before they try to make
//! a picture themselves. Barro already has the view's picture when it saves, so it files one (at the "large" size, up to 256
//! pixels a side) for the file it just wrote, and no file manager has to open the project to find out what it looks like. It is
//! only on Linux and the other freedesktop systems, and every failure is only logged: a missing picture is not a reason to
//! lose a save.

use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};

/// The MD5 of `data` (the standard names the thumbnail file by it; nothing here depends on it being hard to forge).
fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let mut state: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_le_bytes());
    for block in message.chunks_exact(64) {
        let m: Vec<u32> = block.chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())).collect();
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let rotated = a.wrapping_add(f).wrapping_add(k[i]).wrapping_add(m[g]).rotate_left(S[i]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(rotated);
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut out = [0u8; 16];
    for (o, s) in out.chunks_exact_mut(4).zip(state) {
        o.copy_from_slice(&s.to_le_bytes());
    }
    out
}

/// `file:///the/path` with everything but letters, digits and `-_.~/` escaped, as the standard writes it.
fn uri(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    ensure_absolute(text)?;
    let mut out = String::from("file://");
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Some(out)
}

fn ensure_absolute(text: &str) -> Option<()> {
    text.starts_with('/').then_some(())
}

/// Where the cache keeps the picture for `path`, if this system has such a cache.
fn cache_file(path: &Path) -> Option<PathBuf> {
    if !cfg!(all(unix, not(target_os = "macos"))) {
        return None;
    }
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    let name: String = md5(uri(path)?.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    Some(base.join("thumbnails/large").join(format!("{name}.png")))
}

/// Files the picture (RGBA, up to 256 pixels a side) for the project just written at `path`.
pub fn file(path: &Path, width: u32, height: u32, rgba: &[u8]) {
    let done = || -> Result<()> {
        let (Some(target), Some(address)) = (cache_file(path), uri(path)) else { return Ok(()) };
        ensure!(width <= 256 && height <= 256, "too big for the large thumbnails");
        let modified = std::fs::metadata(path)?.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_secs();
        let png = super::png::encode_with_text(width, height, rgba, &[("Thumb::URI", &address), ("Thumb::MTime", &modified.to_string()), ("Software", "Barro")])?;
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        super::atomic::write(&target, false, |w| {
            use std::io::Write;
            w.write_all(&png)?;
            Ok(())
        })
    };
    if let Err(e) = done() {
        log::info!("didn't file a desktop thumbnail for {}: {e:#}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: [u8; 16]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn md5_matches_the_published_answers() {
        assert_eq!(hex(md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex(md5(b"The quick brown fox jumps over the lazy dog")), "9e107d9d372bb6826bd81d3542a419d6");
        // Two blocks long.
        assert_eq!(hex(md5(&[b'a'; 100])), "36a92cc94a9e0fa21f625f8bfb007adf");
        // An address of the kind the standard names files by (the answer is Python's hashlib's).
        assert_eq!(hex(md5(b"file:///home/jens/photo%20collection/mydog.png")), "48d97861f1a2b26a9d1f8e8b89250148");
    }

    #[test]
    fn an_address_is_escaped_the_way_the_standard_writes_it() {
        assert_eq!(uri(Path::new("/home/jens/photo collection/mydog.png")).unwrap(), "file:///home/jens/photo%20collection/mydog.png");
        assert_eq!(uri(Path::new("/a/b&c/é.barro")).unwrap(), "file:///a/b%26c/%C3%A9.barro");
        assert!(uri(Path::new("relative/model.barro")).is_none());
    }
}
