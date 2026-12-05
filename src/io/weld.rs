//! Tidying a mesh that came from a file, so it sculpts.
//!
//! STL and glTF repeat a vertex for every triangle or every seam, and the brushes need to know
//! which triangles share a corner. So vertices at exactly the same place are joined, triangles
//! that collapse (two corners the same) are dropped, and vertices nothing uses are removed.

use anyhow::{Result, bail};
use glam::Vec3;
use rayon::prelude::*;

#[derive(Default, Debug, PartialEq)]
pub struct Report {
    /// Vertices that were joined to another at the same place.
    pub welded: usize,
    /// Triangles with a repeated corner or a position that wasn't a number.
    pub dropped: usize,
    /// Vertices no triangle used.
    pub unused: usize,
}

impl Report {
    /// Plain lines for what changed, empty when nothing did.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.welded > 0 {
            notes.push(format!("{} duplicate points joined", super::group_digits(self.welded)));
        }
        if self.dropped > 0 {
            notes.push(format!("{} broken triangles dropped", super::group_digits(self.dropped)));
        }
        if self.unused > 0 {
            notes.push(format!("{} unused points removed", super::group_digits(self.unused)));
        }
        notes
    }
}

fn key(p: Vec3) -> [u32; 3] {
    // Adding zero turns -0.0 into 0.0, so the two count as the same place.
    [(p.x + 0.0).to_bits(), (p.y + 0.0).to_bits(), (p.z + 0.0).to_bits()]
}

/// Joins vertices at identical positions, drops degenerate triangles and unused vertices.
pub fn clean(pos: Vec<Vec3>, tris: Vec<[u32; 3]>) -> Result<(Vec<Vec3>, Vec<[u32; 3]>, Report)> {
    clean_tracked(pos, tris).map(|(pos, tris, report, _)| (pos, tris, report))
}

/// The same, and which triangle of the old list each triangle of the new one is (the ones that survive keep their order), for a painting's UVs to follow.
pub fn clean_tracked(pos: Vec<Vec3>, tris: Vec<[u32; 3]>) -> Result<(Vec<Vec3>, Vec<[u32; 3]>, Report, Vec<u32>)> {
    let n = pos.len();
    check_range(&tris, n)?;
    // The first vertex at each place stands for the rest. Sorting by place then number makes it the lowest number.
    let mut order: Vec<u32> = (0..n as u32).collect();
    order.par_sort_unstable_by_key(|&i| (key(pos[i as usize]), i));
    let mut rep = vec![0u32; n];
    let mut start = 0;
    while start < n {
        let k = key(pos[order[start] as usize]);
        let mut end = start + 1;
        while end < n && key(pos[order[end] as usize]) == k {
            end += 1;
        }
        let first = order[start];
        for &i in &order[start..end] {
            rep[i as usize] = first;
        }
        start = end;
    }
    let (pos, tris, report, from, _) = tidy(pos, tris, &rep)?;
    Ok((pos, tris, report, from))
}

/// For a file whose points already carry a number each that says which point they are (a model from Blender's add-on, which numbers its own points): nothing is
/// joined by place, so two points that sit together stay two, and the only tidying is dropping collapsed triangles and the points nothing uses. The last list
/// is the old number of each point that is left, in order, so a reply can say which of Blender's points each one is.
pub fn clean_numbered(pos: Vec<Vec3>, tris: Vec<[u32; 3]>) -> Result<(Vec<Vec3>, Vec<[u32; 3]>, Report, Vec<u32>, Vec<u32>)> {
    check_range(&tris, pos.len())?;
    let rep: Vec<u32> = (0..pos.len() as u32).collect();
    tidy(pos, tris, &rep)
}

fn check_range(tris: &[[u32; 3]], n: usize) -> Result<()> {
    if let Some(t) = tris.iter().find(|t| t.iter().any(|&i| i as usize >= n)) {
        bail!("a triangle points at point {} but the file only has {n}", t.iter().max().unwrap());
    }
    Ok(())
}

/// Joins each point to its stand-in in `rep`, drops what collapses and what nothing uses. Returns the points, triangles, what was done, which old triangle each
/// new one is, and which old point each new one is.
fn tidy(pos: Vec<Vec3>, tris: Vec<[u32; 3]>, rep: &[u32]) -> Result<(Vec<Vec3>, Vec<[u32; 3]>, Report, Vec<u32>, Vec<u32>)> {
    let n = pos.len();
    let finite: Vec<bool> = pos.par_iter().map(|p| p.is_finite()).collect();
    let welded = rep.iter().enumerate().filter(|(i, r)| *i as u32 != **r).count();

    let mut report = Report { welded, ..Report::default() };
    let mut kept = Vec::with_capacity(tris.len());
    let mut from = Vec::with_capacity(tris.len());
    for (k, t) in tris.iter().enumerate() {
        let t = t.map(|i| rep[i as usize]);
        if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] || t.iter().any(|&i| !finite[i as usize]) {
            report.dropped += 1;
        } else {
            kept.push(t);
            from.push(k as u32);
        }
    }
    if kept.is_empty() {
        bail!("there are no triangles in this file to sculpt");
    }
    // Renumber the vertices that are still used, in their old order.
    let mut new_index = vec![u32::MAX; n];
    let mut out = Vec::new();
    let mut was = Vec::new();
    for t in &mut kept {
        for i in t.iter_mut() {
            if new_index[*i as usize] == u32::MAX {
                new_index[*i as usize] = 0;
            }
        }
    }
    for i in 0..n {
        if new_index[i] != u32::MAX {
            new_index[i] = out.len() as u32;
            out.push(pos[i]);
            was.push(i as u32);
        }
    }
    for t in &mut kept {
        *t = t.map(|i| new_index[i as usize]);
    }
    report.unused = n - welded - out.len();
    Ok((out, kept, report, from, was))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_repeated_corners_and_drops_the_broken() {
        // Two triangles sharing an edge, each with its own copy of the shared corners (STL style),
        // one collapsed triangle, and a point nothing uses.
        let p = |x: f32, y: f32| Vec3::new(x, y, 0.0);
        let pos = vec![p(0.0, 0.0), p(1.0, 0.0), p(0.0, 1.0), p(1.0, 0.0), p(1.0, 1.0), p(0.0, 1.0), p(5.0, 5.0), p(5.0, 5.0), p(6.0, 6.0), p(9.0, 9.0)];
        let tris = vec![[0, 1, 2], [3, 4, 5], [6, 7, 8]];
        let (pos, tris, report) = clean(pos, tris).unwrap();
        assert_eq!(pos.len(), 4);
        assert_eq!(tris.len(), 2);
        assert_eq!(report, Report { welded: 3, dropped: 1, unused: 3 });
        // Both triangles use the same two points on their shared edge.
        let shared = tris[0].iter().filter(|i| tris[1].contains(i)).count();
        assert_eq!(shared, 2);
    }

    #[test]
    fn negative_zero_is_the_same_place() {
        let pos = vec![Vec3::new(-0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 0.0), Vec3::X, Vec3::Y];
        let (pos, _, _) = clean(pos, vec![[0, 2, 3], [1, 2, 3]]).unwrap();
        assert_eq!(pos.len(), 3);
    }

    #[test]
    fn a_file_with_nothing_to_sculpt_says_so() {
        assert!(clean(vec![Vec3::ZERO], vec![]).is_err());
        assert!(clean(vec![Vec3::ZERO], vec![[0, 1, 2]]).is_err());
    }
}
