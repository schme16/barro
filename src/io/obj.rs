//! Wavefront OBJ: points (`v`) and faces (`f`). Faces with more than three corners are fanned
//! into triangles (and a model that came from a quad retopology is written as quads, see [`write`]). Normals, texture coordinates, materials and groups are left out: sculpting
//! works the shape, and normals are worked out again from it.

use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail};
use glam::Vec3;

use super::{Progress, Scene};

pub fn read(path: &Path, progress: &Progress) -> Result<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let bytes = std::fs::read(path).with_context(|| format!("couldn't read {}", path.display()))?;
    progress.set(0.1);
    parse(&bytes, progress)
}

pub fn parse(bytes: &[u8], progress: &Progress) -> Result<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let text = String::from_utf8_lossy(bytes);
    let mut pos: Vec<Vec3> = Vec::new();
    let mut tris: Vec<[u32; 3]> = Vec::new();
    let mut corners: Vec<u32> = Vec::new();
    let total = text.len().max(1) as f32;
    let mut seen = 0usize;
    // A line ending in a backslash goes on to the next one.
    let mut joined = String::new();
    for (number, line) in text.lines().enumerate() {
        seen += line.len() + 1;
        if number % 65536 == 0 {
            progress.set(0.1 + seen as f32 / total * 0.55);
        }
        let line = if joined.is_empty() && !line.ends_with('\\') {
            line
        } else {
            joined.push_str(line.trim_end_matches('\\'));
            joined.push(' ');
            if line.ends_with('\\') {
                continue;
            }
            joined.as_str()
        };
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("v") => {
                let mut c = [0f32; 3];
                for slot in &mut c {
                    *slot = words.next().and_then(|w| w.parse().ok()).with_context(|| format!("line {}: a point needs three numbers", number + 1))?;
                }
                pos.push(Vec3::from_array(c));
            }
            Some("f") => {
                corners.clear();
                for w in words {
                    let first = w.split('/').next().unwrap_or("");
                    let i: i64 = first.parse().with_context(|| format!("line {}: '{w}' isn't a point number", number + 1))?;
                    // Negative numbers count back from the latest point.
                    let index = if i < 0 { pos.len() as i64 + i } else { i - 1 };
                    if index < 0 || index as usize >= pos.len() {
                        bail!("line {}: a face uses point {i} but only {} have come so far", number + 1, pos.len());
                    }
                    corners.push(index as u32);
                }
                if corners.len() < 3 {
                    bail!("line {}: a face needs at least three points", number + 1);
                }
                for k in 1..corners.len() - 1 {
                    tris.push([corners[0], corners[k], corners[k + 1]]);
                }
            }
            _ => {}
        }
        joined.clear();
    }
    if tris.is_empty() {
        bail!("there are no faces in this OBJ to sculpt");
    }
    Ok((pos, tris))
}

/// Writes the scene's objects, each under its own `o` line, their points and triangles numbered on from the one before.
pub fn write(w: &mut impl Write, scene: &Scene, progress: &Progress) -> Result<()> {
    writeln!(w, "# Barro")?;
    let all: Vec<&Scene> = std::iter::once(scene).chain(scene.more.iter()).collect();
    let total = all.iter().map(|s| s.pos.len() * 2 + s.tris.len()).sum::<usize>().max(1) as f32;
    let (mut done, mut offset) = (0usize, 0u32);
    for s in all {
        let nrm = super::vertex_normals(&s.pos, &s.tris);
        writeln!(w, "o {}", s.name.replace(char::is_whitespace, "_"))?;
        for (i, p) in s.pos.iter().enumerate() {
            writeln!(w, "v {} {} {}", p.x, p.y, p.z)?;
            if i % 65536 == 0 {
                progress.set((done + i) as f32 / total);
            }
        }
        done += s.pos.len();
        for (i, n) in nrm.iter().enumerate() {
            writeln!(w, "vn {} {} {}", n.x, n.y, n.z)?;
            if i % 65536 == 0 {
                progress.set((done + i) as f32 / total);
            }
        }
        done += s.pos.len();
        // A model that came from a quad retopology goes out as the quads it is: a pair's two triangles are one four-point face, where the lower numbered
        // triangle was, and a triangle with no partner stays a triangle. A reader that fans a quad (as Barro's does) gets the same two triangles back.
        let quads = if s.pairs.len() == s.tris.len() && crate::retopo::is_pairing(&s.tris, &s.pairs) { crate::retopo::fan_quads(&s.tris, &s.pairs) } else { Vec::new() };
        let mut next_quad = quads.iter();
        for (i, t) in s.tris.iter().enumerate() {
            match s.pairs.get(i).copied().filter(|_| !quads.is_empty()) {
                Some(u) if u != crate::retopo::UNPAIRED && (u as usize) < i => {}
                Some(u) if u != crate::retopo::UNPAIRED => {
                    let [a, b, c, d] = next_quad.next().expect("a quad for each pair").map(|v| v + 1 + offset);
                    writeln!(w, "f {a}//{a} {b}//{b} {c}//{c} {d}//{d}")?;
                }
                _ => {
                    let [a, b, c] = t.map(|v| v + 1 + offset);
                    writeln!(w, "f {a}//{a} {b}//{b} {c}//{c}")?;
                }
            }
            if i % 65536 == 0 {
                progress.set((done + i) as f32 / total);
            }
        }
        done += s.tris.len();
        offset += s.pos.len() as u32;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::tests::sample;

    /// Two objects: a ball, and a copy of it with another name.
    fn two() -> Scene {
        let mut a = sample();
        a.name = "body".into();
        let mut b = sample();
        b.name = "head".into();
        a.more = vec![b];
        a
    }

    #[test]
    fn several_objects_are_written_under_their_own_names_with_numbering_carried_on() {
        let scene = two();
        let n = scene.pos.len() as u32;
        let mut out = Vec::new();
        write(&mut out, &scene, &Progress::default()).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().filter(|l| l.starts_with("o ")).collect::<Vec<_>>(), ["o body", "o head"]);
        let faces: Vec<u32> = text.lines().filter(|l| l.starts_with("f ")).flat_map(|l| l[2..].split(' ').map(|w| w.split('/').next().unwrap().parse().unwrap()).collect::<Vec<u32>>()).collect();
        assert_eq!(*faces.iter().max().unwrap(), 2 * n, "the second object's faces count on from the first's points");
        assert!(faces.iter().filter(|&&f| f > n).count() == faces.len() / 2);
        // And it reads back as one mesh of both.
        let (pos, tris) = parse(text.as_bytes(), &Progress::default()).unwrap();
        assert_eq!((pos.len(), tris.len()), (2 * scene.pos.len(), 2 * scene.tris.len()));
    }

    #[test]
    fn the_other_formats_join_the_objects_into_one_mesh() {
        let scene = two();
        let one = scene.joined();
        assert_eq!(one.pos.len(), 2 * scene.pos.len());
        assert_eq!(one.tris.len(), 2 * scene.tris.len());
        assert!(one.tris.iter().flatten().all(|&v| (v as usize) < one.pos.len()));
        assert!(one.tris[scene.tris.len()..].iter().flatten().all(|&v| v as usize >= scene.pos.len()));
        assert!(matches!(sample().joined(), std::borrow::Cow::Borrowed(_)), "one object is used as it is");
    }

    #[test]
    fn quads_are_fanned_and_negative_indices_count_back() {
        let obj = b"# a square\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1/1/1 2/2/1 3/3/1 4/4/1\nf -4 -3 -2\n";
        let (pos, tris) = parse(obj, &Progress::default()).unwrap();
        assert_eq!(pos.len(), 4);
        assert_eq!(tris, vec![[0, 1, 2], [0, 2, 3], [0, 1, 2]]);
    }

    #[test]
    fn a_bad_face_names_its_line() {
        let e = parse(b"v 0 0 0\nv 1 0 0\nf 1 2 9\n", &Progress::default()).err().unwrap().to_string();
        assert!(e.contains("line 3"), "{e}");
        assert!(parse(b"v 0 0 0\n", &Progress::default()).is_err());
    }

    /// A triangle as a number to compare by: its corners from the lowest, in the order it winds.
    fn canon(t: [u32; 3]) -> [u32; 3] {
        let k = (0..3).min_by_key(|&k| t[k]).unwrap();
        [t[k], t[(k + 1) % 3], t[(k + 2) % 3]]
    }

    #[test]
    fn a_model_with_quads_is_written_as_quads_and_reads_back_as_the_same_triangles() {
        let (pos, tris, pair) = crate::retopo::sample_quads();
        let quads = crate::retopo::quads_of(&tris, &pair).len();
        let loose = pair.iter().filter(|&&p| p == crate::retopo::UNPAIRED).count();
        let scene = Scene { name: "ball".into(), pos, tris: std::sync::Arc::new(tris.clone()), pairs: std::sync::Arc::new(pair), ..Scene::default() };
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        let corners = |l: &str| l[2..].split(' ').count();
        let faces: Vec<usize> = text.lines().filter(|l| l.starts_with("f ")).map(corners).collect();
        assert_eq!(faces.iter().filter(|&&c| c == 4).count(), quads, "a face of four points for each quad");
        assert_eq!(faces.iter().filter(|&&c| c == 3).count(), loose, "a triangle for each one that stands alone");
        assert!(faces.len() == quads + loose && quads > 50);
        // Read back, the same triangles (the halves of a quad side by side, which is where the pair stood).
        let (back_pos, back) = parse(text.as_bytes(), &Progress::default()).unwrap();
        assert_eq!(back_pos, scene.pos);
        assert_eq!(back.len(), tris.len());
        let mut want: Vec<[u32; 3]> = tris.iter().map(|&t| canon(t)).collect();
        let mut got: Vec<[u32; 3]> = back.iter().map(|&t| canon(t)).collect();
        want.sort();
        got.sort();
        assert_eq!(got, want);
        // And a model with no pairing, or one that isn't of its triangles, is all triangles as it was.
        for pairs in [Vec::new(), vec![crate::retopo::UNPAIRED; 3]] {
            let plain = Scene { pairs: std::sync::Arc::new(pairs), ..scene.clone() };
            let mut bytes = Vec::new();
            write(&mut bytes, &plain, &Progress::default()).unwrap();
            assert!(String::from_utf8(bytes).unwrap().lines().filter(|l| l.starts_with("f ")).all(|l| corners(l) == 3));
        }
    }

    #[test]
    fn written_and_read_back_it_is_the_same_mesh() {
        let scene = sample();
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        let (pos, tris) = parse(&bytes, &Progress::default()).unwrap();
        assert_eq!(pos, scene.pos);
        assert_eq!(tris, *scene.tris);
    }
}
