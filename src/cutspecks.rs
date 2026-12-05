//! Tidying a cut of only what shows: where the surface turns edge on at the silhouette the camera's answer flips triangle by triangle, and
//! the cut would leave a ring round every little patch the answer picked out. Each patch smaller than a couple of points on the screen is
//! given back (a seen patch among the unseen is left out, an unseen patch among the seen is taken in), so the outline ends as one clean line.
//!
//! The patches are found by walking from triangles that share an edge and were given the same answer. Only triangles the camera decided
//! count (inside the outline, and not already taken by an earlier pass); a patch touching what an earlier pass took is never dropped, and
//! one touching what's outside the outline is never filled, so the outline itself and the earlier cuts stay as they were.

use rayon::prelude::*;

/// The most triangles a patch can have and still be looked at (a bigger one is far more than a couple of points across on any model this size).
const MOST: usize = 4000;
/// How big a patch (the longer side of its box, in points on the screen) can be and be given back.
pub const TINY: f32 = 2.0;

const BEFORE: u8 = 1;
const OUTSIDE: u8 = 2;
const SEEN: u8 = 4;
const UNSEEN: u8 = 8;

/// What was changed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tidied {
    pub dropped: usize,
    pub filled: usize,
}

/// `raw` is what the outline took, `taken` what the camera left of it, `before` what earlier passes took. `project` gives a point's place on the screen.
pub fn tidy(tris: &[[u32; 3]], raw: &[bool], before: &[bool], taken: &mut [bool], points: usize, project: &(dyn Fn(u32) -> [f32; 2] + Sync)) -> Tidied {
    let mut out = Tidied::default();
    for _ in 0..3 {
        let (d, f) = once(tris, raw, before, taken, points, project);
        out.dropped += d;
        out.filled += f;
        if d + f == 0 {
            break;
        }
    }
    out
}

fn once(tris: &[[u32; 3]], raw: &[bool], before: &[bool], taken: &mut [bool], points: usize, project: &(dyn Fn(u32) -> [f32; 2] + Sync)) -> (usize, usize) {
    let decided = |t: usize| raw[t] && !before[t];
    // What touches each point: an earlier pass's triangles, the outline's outside, and the camera's answers either way.
    let mut flags = vec![0u8; points];
    for (t, tri) in tris.iter().enumerate() {
        let f = if decided(t) {
            if taken[t] { SEEN } else { UNSEEN }
        } else if before[t] {
            BEFORE
        } else {
            OUTSIDE
        };
        for &v in tri {
            flags[v as usize] |= f;
        }
    }
    let mixed = |v: u32| flags[v as usize] & (SEEN | UNSEEN) == SEEN | UNSEEN;
    // The decided triangles round each point, as one list sorted by point.
    let mut keys: Vec<u64> = (0..tris.len()).into_par_iter().filter(|&t| decided(t)).flat_map_iter(|t| tris[t].into_iter().map(move |v| (v as u64) << 32 | t as u64)).collect();
    if !keys.iter().any(|k| mixed((k >> 32) as u32)) {
        return (0, 0);
    }
    keys.par_sort_unstable();
    let mut start = vec![0u32; points + 1];
    for k in &keys {
        start[(k >> 32) as usize + 1] += 1;
    }
    for i in 0..points {
        start[i + 1] += start[i];
    }
    let round = |v: u32| keys[start[v as usize] as usize..start[v as usize + 1] as usize].iter().map(|k| (k & 0xffff_ffff) as usize);
    let mut label = vec![0u32; tris.len()];
    let (mut next, mut dropped, mut filled) = (0u32, 0usize, 0usize);
    let mut stack: Vec<usize> = Vec::new();
    let mut patch: Vec<usize> = Vec::new();
    for seed in 0..tris.len() {
        if label[seed] != 0 || !decided(seed) || !tris[seed].iter().any(|&v| mixed(v)) {
            continue;
        }
        next += 1;
        let seen = taken[seed];
        let (mut big, mut touch) = (false, 0u8);
        stack.clear();
        patch.clear();
        stack.push(seed);
        label[seed] = next;
        while let Some(t) = stack.pop() {
            patch.push(t);
            if patch.len() > MOST {
                big = true;
                break;
            }
            let tri = tris[t];
            for &v in &tri {
                touch |= flags[v as usize];
            }
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                for u in round(a) {
                    if u == t || taken[u] != seen || !tris[u].contains(&b) {
                        continue;
                    }
                    if label[u] == 0 {
                        label[u] = next;
                        stack.push(u);
                    } else if label[u] != next {
                        // Joined to a patch already walked and left, which can only have been a big one.
                        big = true;
                    }
                }
            }
        }
        if big {
            continue;
        }
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for &t in &patch {
            for &v in &tris[t] {
                let p = project(v);
                for i in 0..2 {
                    lo[i] = lo[i].min(p[i]);
                    hi[i] = hi[i].max(p[i]);
                }
            }
        }
        if (hi[0] - lo[0]).max(hi[1] - lo[1]) > TINY {
            continue;
        }
        // A seen patch not touching what an earlier pass took is let go; an unseen one not touching the outside of the outline is taken in.
        if seen && touch & BEFORE == 0 {
            patch.iter().for_each(|&t| taken[t] = false);
            dropped += patch.len();
        } else if !seen && touch & OUTSIDE == 0 {
            patch.iter().for_each(|&t| taken[t] = true);
            filled += patch.len();
        }
    }
    (dropped, filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A strip of triangles in a row, each sharing an edge with the next: points 0..=n+1 along two rails.
    fn strip(n: usize) -> Vec<[u32; 3]> {
        (0..n).map(|i| if i % 2 == 0 { [(i / 2 * 2) as u32, (i / 2 * 2 + 1) as u32, (i / 2 * 2 + 2) as u32] } else { [(i / 2 * 2 + 1) as u32, (i / 2 * 2 + 3) as u32, (i / 2 * 2 + 2) as u32] }).collect()
    }

    /// Every point on the screen far from the others, except the ones named, which are close together.
    fn only(tight: &'static [u32]) -> impl Fn(u32) -> [f32; 2] + Sync {
        move |v| if tight.contains(&v) { [0.0, 0.0] } else { [v as f32 * 10.0, 0.0] }
    }

    #[test]
    fn a_seen_speck_among_the_unseen_is_left_out_and_an_unseen_one_among_the_seen_is_taken_in() {
        let tris = strip(8);
        let points = 10;
        let raw = vec![true; 8];
        let before = vec![false; 8];
        // One seen triangle in the middle of unseen ones.
        let mut taken = vec![false; 8];
        taken[4] = true;
        let t = tidy(&tris, &raw, &before, &mut taken, points, &only(&[4, 5, 6]));
        assert_eq!((t.dropped, t.filled), (1, 0));
        assert!(taken.iter().all(|&x| !x));
        // The other way round.
        let mut taken = vec![true; 8];
        taken[3] = false;
        let t = tidy(&tris, &raw, &before, &mut taken, points, &only(&[3, 4, 5]));
        assert_eq!((t.dropped, t.filled), (0, 1));
        assert!(taken.iter().all(|&x| x));
    }

    #[test]
    fn a_patch_that_touches_an_earlier_pass_or_is_big_on_the_screen_stays() {
        let tris = strip(8);
        let points = 10;
        let raw = vec![true; 8];
        let mut taken = vec![false; 8];
        taken[4] = true;
        // Triangle 5 was taken by an earlier pass, so the seen one beside it isn't a speck.
        let mut before = vec![false; 8];
        before[5] = true;
        taken[5] = true;
        let t = tidy(&tris, &raw, &before, &mut taken, points, &only(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]));
        assert_eq!(t.dropped, 0);
        assert!(taken[4]);
        // Spread over the screen it's more than a speck.
        let mut taken = vec![false; 8];
        taken[4] = true;
        let wide = |v: u32| [v as f32 * 5.0, 0.0];
        let t = tidy(&tris, &raw, &vec![false; 8], &mut taken, points, &wide);
        assert_eq!(t.dropped, 0);
        assert!(taken[4]);
    }
}
