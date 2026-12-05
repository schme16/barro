//! STL, binary and ASCII. A triangle soup: every triangle carries its own three points, so the
//! tidy-up on the way in ([`super::weld`]) joins the points that sit in the same place.

use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail};
use glam::Vec3;

use super::{Progress, Scene};

pub fn read(path: &Path, progress: &Progress) -> Result<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let bytes = std::fs::read(path).with_context(|| format!("couldn't read {}", path.display()))?;
    progress.set(0.1);
    parse(&bytes)
}

pub fn parse(bytes: &[u8]) -> Result<(Vec<Vec3>, Vec<[u32; 3]>)> {
    // A binary file is an 80-byte header, a count and 50 bytes a triangle. Some binary files
    // start their header with "solid" too, so the length decides, not the word.
    if bytes.len() >= 84 {
        let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
        if bytes.len() == 84 + count * 50 {
            return binary(bytes, count);
        }
    }
    let text = String::from_utf8_lossy(bytes);
    if text.trim_start().starts_with("solid") && text.contains("vertex") {
        return ascii(&text);
    }
    bail!("this doesn't look like an STL file (binary files have a size that fits their triangle count, and text ones start with 'solid')")
}

fn binary(bytes: &[u8], count: usize) -> Result<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let mut pos = Vec::with_capacity(count * 3);
    for t in 0..count {
        let base = 84 + t * 50 + 12;
        for c in 0..3 {
            let at = base + c * 12;
            pos.push(Vec3::new(f(at), f(at + 4), f(at + 8)));
        }
    }
    let tris = (0..count as u32).map(|t| [t * 3, t * 3 + 1, t * 3 + 2]).collect();
    Ok((pos, tris))
}

fn ascii(text: &str) -> Result<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let mut pos = Vec::new();
    let mut words = text.split_ascii_whitespace();
    while let Some(w) = words.next() {
        if w == "vertex" {
            let mut c = [0f32; 3];
            for slot in &mut c {
                *slot = words.next().and_then(|w| w.parse().ok()).context("a vertex in this STL doesn't have three numbers")?;
            }
            pos.push(Vec3::from_array(c));
        }
    }
    if pos.len() % 3 != 0 {
        bail!("this STL ends in the middle of a triangle");
    }
    let tris = (0..(pos.len() / 3) as u32).map(|t| [t * 3, t * 3 + 1, t * 3 + 2]).collect();
    Ok((pos, tris))
}

pub fn write(w: &mut impl Write, scene: &Scene, progress: &Progress) -> Result<()> {
    // The header must not start with "solid", or other programs take the file for text.
    let mut header = [0u8; 80];
    header[..12].copy_from_slice(b"Barro binary");
    w.write_all(&header)?;
    w.write_all(&(scene.tris.len() as u32).to_le_bytes())?;
    let mut buf = Vec::with_capacity(50 * 4096);
    for (i, t) in scene.tris.iter().enumerate() {
        let [a, b, c] = t.map(|v| scene.pos[v as usize]);
        let n = (b - a).cross(c - a).try_normalize().unwrap_or(Vec3::Z);
        for v in [n, a, b, c] {
            for x in v.to_array() {
                buf.extend_from_slice(&x.to_le_bytes());
            }
        }
        buf.extend_from_slice(&[0, 0]);
        if buf.len() >= 50 * 4096 {
            w.write_all(&buf)?;
            buf.clear();
            progress.set(i as f32 / scene.tris.len() as f32);
        }
    }
    w.write_all(&buf)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::{tests::sample, weld};

    #[test]
    fn binary_round_trips_and_welds_back_to_the_same_shape() {
        let scene = sample();
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        assert_eq!(bytes.len(), 84 + 50 * scene.tris.len());
        let (pos, tris) = parse(&bytes).unwrap();
        assert_eq!(tris.len(), scene.tris.len());
        let (pos, tris, report) = weld::clean(pos, tris).unwrap();
        assert_eq!(pos.len(), scene.pos.len());
        assert_eq!(tris.len(), scene.tris.len());
        assert_eq!(report.dropped, 0);
    }

    #[test]
    fn ascii_is_read() {
        let stl = "solid t\n facet normal 0 0 1\n  outer loop\n   vertex 0 0 0\n   vertex 1 0 0\n   vertex 0 1 0\n  endloop\n endfacet\nendsolid t\n";
        let (pos, tris) = parse(stl.as_bytes()).unwrap();
        assert_eq!((pos.len(), tris), (3, vec![[0, 1, 2]]));
        assert!(parse(b"hello").is_err());
    }
}
