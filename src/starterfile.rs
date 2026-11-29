//! The starter figures that ship as files (`assets/starters/*.bstr`): clay cleaned from Blender's CC0 Human Base Meshes, packed small.
//!
//! ```text
//! file   = "BSTR", version u8 (2), mirror u8, 2 zero bytes, points u32, triangles u32, step f32, then a zlib stream
//! stream = the points as 24-bit whole numbers on a grid `step` apart (2^-19 m, about two micrometres, so two eyelids a hair apart stay two
//!          eyelids), one byte plane at a time (x's lowest bytes, x's middle bytes, x's top bytes, then y's, then z's),
//!          the triangles' corners as zigzag differences from the corner before, one byte plane at a time (lowest byte of every number first),
//!          then one set number (u8) a triangle
//! ```
//!
//! With `mirror` set only the half on the right of the middle plane (x >= 0) is stored, points on the plane included: the other half is made
//! here by reflecting it, so a figure is the same on both sides to the last digit and the file is half the size. GPU-free.

use std::io::Read;

use glam::Vec3;

pub struct Packed {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    /// The face set of each triangle (1 and up).
    pub sets: Vec<u16>,
}

const HEAD: usize = 20;

pub fn decode(bytes: &[u8]) -> Result<Packed, String> {
    if bytes.len() < HEAD || &bytes[..4] != b"BSTR" || bytes[4] != 2 {
        return Err("not a starter file".into());
    }
    let mirror = bytes[5] != 0;
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
    let (n, nt) = (word(8) as usize, word(12) as usize);
    let step = f32::from_bits(word(16));
    let mut body = Vec::with_capacity(n * 9 + nt * 13);
    flate2::read::ZlibDecoder::new(&bytes[HEAD..]).read_to_end(&mut body).map_err(|e| format!("starter file: {e}"))?;
    if body.len() != n * 9 + nt * 12 + nt {
        return Err("starter file: the wrong length".into());
    }
    let (pts, rest) = body.split_at(n * 9);
    let (tri_bytes, set_bytes) = rest.split_at(nt * 12);
    let mut pos = Vec::with_capacity(n * 2);
    for i in 0..n {
        let at = |axis: usize| {
            let b = |k: usize| pts[(axis * 3 + k) * n + i] as i32;
            (((b(0) | b(1) << 8 | b(2) << 16) << 8) >> 8) as f32 * step
        };
        pos.push(Vec3::new(at(0), at(1), at(2)));
    }
    let count = nt * 3;
    let mut tris = Vec::with_capacity(nt * 2);
    let mut flat = Vec::with_capacity(count);
    let mut last = 0i64;
    for i in 0..count {
        let z = u32::from_le_bytes([tri_bytes[i], tri_bytes[count + i], tri_bytes[2 * count + i], tri_bytes[3 * count + i]]);
        let d = ((z >> 1) as i64) ^ -((z & 1) as i64);
        last += d;
        if last < 0 || last as usize >= n {
            return Err("starter file: a corner out of range".into());
        }
        flat.push(last as u32);
    }
    tris.extend(flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]));
    let mut sets: Vec<u16> = set_bytes.iter().map(|&s| s as u16).collect();
    if mirror {
        // Points on the plane are shared; the rest are copied with x turned over.
        let mut twin = vec![0u32; n];
        for (i, p) in pos[..n].to_vec().iter().enumerate() {
            if p.x == 0.0 {
                twin[i] = i as u32;
            } else {
                twin[i] = pos.len() as u32;
                pos.push(Vec3::new(-p.x, p.y, p.z));
            }
        }
        let mirrored: Vec<[u32; 3]> = tris.iter().map(|t| [twin[t[0] as usize], twin[t[2] as usize], twin[t[1] as usize]]).collect();
        tris.extend(mirrored);
        let again = sets.clone();
        sets.extend(again);
    }
    Ok(Packed { pos, tris, sets })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn bad_files_are_refused_not_trusted() {
        assert!(decode(b"").is_err());
        assert!(decode(b"BSTR\x01\x00\x00\x00").is_err());
        let mut f = vec![0u8; 40];
        f[..4].copy_from_slice(b"BSTR");
        f[4] = 2;
        assert!(decode(&f).is_err(), "a stream that isn't zlib");
    }

    /// Every shipped file: one closed skin facing out (each edge in two triangles going opposite ways), and the same on both sides where it says so.
    #[test]
    fn the_shipped_files_are_closed_and_face_out() {
        for (name, bytes) in crate::starters::ASSETS {
            let p = decode(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            let mut e: HashMap<(u32, u32), i32> = HashMap::new();
            for t in &p.tris {
                for k in 0..3 {
                    *e.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
                }
            }
            assert!(e.iter().all(|(&(a, b), &n)| n == 1 && e.get(&(b, a)) == Some(&1)), "{name} is not one closed skin");
            let volume: f64 = p.tris.iter().map(|t| p.pos[t[0] as usize].as_dvec3().dot(p.pos[t[1] as usize].as_dvec3().cross(p.pos[t[2] as usize].as_dvec3())) / 6.0).sum();
            assert!(volume > 0.0, "{name} faces in");
            assert_eq!(p.sets.len(), p.tris.len());
            assert!(p.sets.iter().all(|&s| s != 0), "{name} has plain clay");
        }
    }
}
