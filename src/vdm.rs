//! Vector displacement stamps: a square of 3D offsets, one for each texel, in the tip's own frame (along the
//! stroke, across it, out of the surface), in units of half the stamp's side, so the stamp scales with the
//! brush. Laid on the clay a vertex moves by the offset where it falls, sideways as well as up, so a horn can
//! lean over and an ear can fold back, which a height picture can't do. The brush that lays one is in
//! `brush.rs` (`Tool::Stamp`); the library that keeps them is `tips.rs`.
//!
//! Made three ways: in code (a few, so there is something to stamp the first time), read from an EXR (red along,
//! green towards the picture's top, blue out of the surface, as ZBrush and Blender bake them), or cut from the
//! model (`from_surface`: a square of the surface, and what it stands proud of a smoothed copy of itself).

use std::collections::HashMap;
use std::path::Path;

use glam::Vec3;

use crate::mesh::SculptMesh;
use crate::shape::PREVIEW;

/// The biggest side a stamp is kept at: 256 points each way is 768 KB, and the dab reads it a few times a vertex.
pub const MAX_SIDE: usize = 256;
/// How many points across a stamp cut from the model is.
pub const MODEL_SIDE: usize = 128;
/// The most an offset may be, in half sides: a bad file can't throw the clay across the room.
const LIMIT: f32 = 4.0;

/// A stamp: `side` by `side` offsets, the first row the picture's top.
#[derive(Clone, Debug, PartialEq)]
pub struct Vdm {
    pub side: usize,
    data: Vec<[f32; 3]>,
}

impl Vdm {
    pub fn new(side: usize, data: Vec<[f32; 3]>) -> Vdm {
        debug_assert_eq!(data.len(), side * side);
        let data = data.into_iter().map(|o| o.map(|c| if c.is_finite() { c.clamp(-LIMIT, LIMIT) } else { 0.0 })).collect();
        Vdm { side, data }
    }

    fn at(&self, i: i32, j: i32) -> Vec3 {
        if i < 0 || j < 0 || i >= self.side as i32 || j >= self.side as i32 {
            return Vec3::ZERO;
        }
        Vec3::from_array(self.data[j as usize * self.side + i as usize])
    }

    /// The offset at `(u, v)`, each -1 to 1 across the stamp (none outside it): the same mapping as a tip's picture, so the
    /// picture's top is the stroke's left. Bilinear, so a small stamp doesn't show its texels.
    #[inline]
    pub fn sample(&self, u: f32, v: f32) -> Vec3 {
        if u.abs() >= 1.0 || v.abs() >= 1.0 {
            return Vec3::ZERO;
        }
        let n = self.side as f32;
        let (x, y) = ((u + 1.0) * 0.5 * n - 0.5, (v + 1.0) * 0.5 * n - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (i, j) = (x0 as i32, y0 as i32);
        let top = self.at(i, j).lerp(self.at(i + 1, j), fx);
        let bottom = self.at(i, j + 1).lerp(self.at(i + 1, j + 1), fx);
        top.lerp(bottom, fy)
    }

    /// The biggest offset of any texel, in half sides.
    pub fn reach(&self) -> f32 {
        self.data.iter().map(|o| Vec3::from_array(*o).length()).fold(0.0, f32::max)
    }

    /// Where the stamp's height is gathered, as `(u, v)` in the same half sides `sample` takes (0, 0 is the middle): a horn cut with the ring off to one side has it here.
    pub fn heart(&self) -> (f32, f32) {
        let n = self.side as f32;
        let (mut sum, mut su, mut sv) = (0.0f32, 0.0f32, 0.0f32);
        for (k, o) in self.data.iter().enumerate() {
            let w = o[2].abs();
            let (x, y) = ((k % self.side) as f32, (k / self.side) as f32);
            sum += w;
            su += w * ((x + 0.5) / n * 2.0 - 1.0);
            sv += w * ((y + 0.5) / n * 2.0 - 1.0);
        }
        if sum > 1e-9 { (su / sum, sv / sum) } else { (0.0, 0.0) }
    }

    /// The footprint for the ring to show: 40 points each way, 255 where the stamp moves the clay and fading to 0 where it doesn't.
    pub fn preview(&self) -> [u8; PREVIEW * PREVIEW] {
        let mut out = [0u8; PREVIEW * PREVIEW];
        let full = (self.reach() * 0.08).max(1e-4);
        for j in 0..PREVIEW {
            for i in 0..PREVIEW {
                let (u, v) = ((i as f32 + 0.5) / PREVIEW as f32 * 2.0 - 1.0, (j as f32 + 0.5) / PREVIEW as f32 * 2.0 - 1.0);
                out[j * PREVIEW + i] = ((self.sample(u, v).length() / full).min(1.0) * 255.0).round() as u8;
            }
        }
        out
    }

    /// A lit picture of the relief for a thumbnail, `n` by `n` grey values: the height lit from the top left, so a horn reads as a horn.
    pub fn thumb(&self, n: usize) -> Vec<u8> {
        let reach = self.reach().max(1e-3);
        let height = |u: f32, v: f32| self.sample(u, v).z / reach;
        let mut out = Vec::with_capacity(n * n);
        let e = 2.0 / n as f32;
        for j in 0..n {
            for i in 0..n {
                let (u, v) = ((i as f32 + 0.5) / n as f32 * 2.0 - 1.0, (j as f32 + 0.5) / n as f32 * 2.0 - 1.0);
                let (dx, dy) = ((height(u + e, v) - height(u - e, v)) / (2.0 * e), (height(u, v + e) - height(u, v - e)) / (2.0 * e));
                // Light from the top left: a slope facing it is bright, one facing away dark; a little height itself so flat tops stand out.
                let lit = 0.5 - (dx + dy) * 0.55 * reach.min(1.5) + height(u, v) * 0.25;
                out.push((lit.clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        out
    }

    // ---- Files ----

    /// Barro's own format: `BVDM`, a version, the side, then the offsets (three f32 each) packed with lz4.
    pub fn to_bytes(&self) -> Vec<u8> {
        let flat: Vec<f32> = self.data.iter().flatten().copied().collect();
        let packed = lz4_flex::block::compress_prepend_size(bytemuck::cast_slice(&flat));
        let mut out = Vec::with_capacity(12 + packed.len());
        out.extend_from_slice(b"BVDM");
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(self.side as u32).to_le_bytes());
        out.extend_from_slice(&packed);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Vdm> {
        anyhow::ensure!(bytes.len() > 12 && &bytes[..4] == b"BVDM", "that isn't a Barro stamp");
        let version = u32::from_le_bytes(bytes[4..8].try_into()?);
        anyhow::ensure!(version == 1, "that stamp was saved by a newer Barro (version {version})");
        let side = u32::from_le_bytes(bytes[8..12].try_into()?) as usize;
        anyhow::ensure!((2..=MAX_SIDE).contains(&side), "that stamp is {side} across; Barro keeps them between 2 and {MAX_SIDE}");
        let raw = lz4_flex::block::decompress_size_prepended(&bytes[12..]).map_err(|_| anyhow::anyhow!("that stamp is cut short"))?;
        anyhow::ensure!(raw.len() == side * side * 12, "that stamp's size doesn't add up");
        let flat: Vec<f32> = raw.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        Ok(Vdm::new(side, flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()))
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let bytes = self.to_bytes();
        crate::io::atomic::write(path, false, |w| std::io::Write::write_all(w, &bytes).map_err(Into::into))
    }

    /// A stamp from a file: Barro's own (`.bvdm`) or an EXR (red along the stroke, green towards the picture's top, blue out of the surface).
    pub fn load(path: &Path) -> anyhow::Result<Vdm> {
        use anyhow::Context;
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ext == "exr" {
            let (w, h, rgb) = read_exr_rgb(path)?;
            return Ok(Vdm::from_rgb(w, h, &rgb));
        }
        let bytes = std::fs::read(path).with_context(|| format!("couldn't open {}", path.display()))?;
        Vdm::from_bytes(&bytes)
    }

    /// An EXR for other programs to read: the same three channels the reader takes.
    pub fn save_exr(&self, path: &Path) -> anyhow::Result<()> {
        let side = self.side;
        exr::prelude::write_rgb_file(path, side, side, |x, y| {
            let o = self.data[y * side + x];
            (o[0], o[1], o[2])
        })
        .map_err(|e| anyhow::anyhow!("couldn't write the EXR: {e}"))
    }

    /// A picture of three channels, any shape (centred in a square) and any size (boxes of texels averaged down to `MAX_SIDE`).
    pub fn from_rgb(w: usize, h: usize, rgb: &[[f32; 3]]) -> Vdm {
        let side = w.max(h);
        let (ox, oy) = ((side - w) / 2, (side - h) / 2);
        let mut square = vec![[0.0f32; 3]; side * side];
        for y in 0..h {
            for x in 0..w {
                square[(y + oy) * side + x + ox] = rgb[y * w + x];
            }
        }
        if side <= MAX_SIDE {
            return Vdm::new(side, square);
        }
        let to = MAX_SIDE;
        let mut data = vec![[0.0f32; 3]; to * to];
        for j in 0..to {
            let (y0, y1) = (j * side / to, ((j + 1) * side / to).max(j * side / to + 1));
            for i in 0..to {
                let (x0, x1) = (i * side / to, ((i + 1) * side / to).max(i * side / to + 1));
                let mut sum = [0.0f32; 3];
                for y in y0..y1 {
                    for x in x0..x1 {
                        for (s, c) in sum.iter_mut().zip(square[y * side + x]) {
                            *s += c;
                        }
                    }
                }
                let n = ((y1 - y0) * (x1 - x0)) as f32;
                data[j * to + i] = sum.map(|s| s / n);
            }
        }
        Vdm::new(to, data)
    }

    // ---- Made in code ----

    /// The stamps made in code: a dome, a spike, a horn that curls over, a fin and a tuft of fur. Each is nothing at its edge.
    pub fn made(kind: MadeStamp) -> Vdm {
        let side = 96;
        let mut data = Vec::with_capacity(side * side);
        for j in 0..side {
            for i in 0..side {
                // x along the stroke, y towards the picture's top, as the offsets are stored.
                let (x, y) = ((i as f32 + 0.5) / side as f32 * 2.0 - 1.0, 1.0 - (j as f32 + 0.5) / side as f32 * 2.0);
                data.push(kind.offset(x, y));
            }
        }
        Vdm::new(side, data)
    }

    // ---- Cut from the model ----

    /// Cuts a stamp from the surface in one go (the app gathers on its own thread and cuts on a worker: see `Gathered`; the tests use this).
    #[cfg(test)]
    pub fn from_surface(mesh: &SculptMesh, patch: &Patch, side: usize) -> Option<Vdm> {
        Gathered::of(mesh, patch)?.cut(side)
    }
}

/// What a cut needs of the model, copied out of it (the points in the square and a fifth round it, who touches whom, the triangles), so the
/// smoothing can go on a worker while the model carries on being sculpted.
pub struct Gathered {
    patch: Patch,
    ids: Vec<u32>,
    actual: Vec<Vec3>,
    /// Each point's neighbours, as ids.
    nbrs: Vec<Vec<u32>>,
    /// The graph Laplacian of each point as the clay is (what the surface's own smoothness there asks of the plate).
    lap: Vec<Vec3>,
    /// Points beside the square's but not in it: where they are, and their Laplacian.
    outside: HashMap<u32, (Vec3, Vec3)>,
    tris: Vec<[u32; 3]>,
}

impl Gathered {
    /// Takes what a cut at `patch` needs. `None` when there's too little clay in the square.
    pub fn of(mesh: &SculptMesh, patch: &Patch) -> Option<Gathered> {
        let (n, along, h) = (patch.normal, patch.along, patch.half);
        let across = n.cross(along);
        let local = |p: Vec3| {
            let o = p - patch.centre;
            (o.dot(along) / h, o.dot(across) / h)
        };
        let mut ids: Vec<u32> = Vec::new();
        for page in mesh.pages_near(patch.centre, h * 1.9) {
            for v in mesh.page_range(page) {
                if !mesh.alive(v) {
                    continue;
                }
                let (u, w) = local(mesh.pos[v]);
                let height = (mesh.pos[v] - patch.centre).dot(n) / h;
                if u.abs() <= 1.2 && w.abs() <= 1.2 && height.abs() < 2.5 && mesh.nrm[v].dot(n) > -0.6 {
                    ids.push(v as u32);
                }
            }
        }
        if ids.len() < 8 {
            return None;
        }
        let lap_of = |v: u32| {
            let nbs = mesh.neighbours(v);
            let mut sum = Vec3::ZERO;
            for &nb in nbs {
                sum += mesh.pos[nb as usize];
            }
            mesh.pos[v as usize] * nbs.len() as f32 - sum
        };
        let slot: HashMap<u32, usize> = ids.iter().enumerate().map(|(k, &v)| (v, k)).collect();
        let actual: Vec<Vec3> = ids.iter().map(|&v| mesh.pos[v as usize]).collect();
        let nbrs: Vec<Vec<u32>> = ids.iter().map(|&v| mesh.neighbours(v).to_vec()).collect();
        let lap: Vec<Vec3> = ids.iter().map(|&v| lap_of(v)).collect();
        let mut outside: HashMap<u32, (Vec3, Vec3)> = HashMap::new();
        let mut tris: Vec<u32> = Vec::new();
        for (k, &v) in ids.iter().enumerate() {
            for &nb in &nbrs[k] {
                if !slot.contains_key(&nb) {
                    outside.entry(nb).or_insert_with(|| (mesh.pos[nb as usize], lap_of(nb)));
                }
            }
            tris.extend_from_slice(mesh.tris_of(v));
        }
        tris.sort_unstable();
        tris.dedup();
        let tris: Vec<[u32; 3]> = tris.into_iter().map(|t| mesh.tris[t as usize]).collect();
        for t in &tris {
            for &v in t {
                if !slot.contains_key(&v) {
                    outside.entry(v).or_insert_with(|| (mesh.pos[v as usize], Vec3::ZERO));
                }
            }
        }
        Some(Gathered { patch: *patch, ids, actual, nbrs, lap, outside, tris })
    }

    /// Cuts the stamp: for every texel what the clay there stands proud of a smoothed copy of itself (the same clay relaxed to a thin plate with its rim held, so
    /// a bump goes and the ground it stood on, curve and all, stays). Sideways counts as well as up, because the smoothing draws the points back to where they would lie
    /// on the ground. `None` when it is flat. The smoothing stops when it has settled or after a fixed amount of work (a very dense patch is smoothed less), never on a clock,
    /// so a busy machine cuts the same stamp as a quiet one.
    pub fn cut(&self, side: usize) -> Option<Vdm> {
        let patch = &self.patch;
        let (n, along, h) = (patch.normal, patch.along, patch.half);
        let across = n.cross(along);
        let local = |p: Vec3| {
            let o = p - patch.centre;
            (o.dot(along) / h, o.dot(across) / h)
        };
        let ids = &self.ids;
        let slot: HashMap<u32, usize> = ids.iter().enumerate().map(|(k, &v)| (v, k)).collect();
        let actual = &self.actual;
        // The rim is held where it is; everything inside it relaxes.
        let free: Vec<bool> = actual.iter().map(|&p| {
            let (u, w) = local(p);
            u.abs().max(w.abs()) < RIM
        }).collect();
        let smooth = relax(self, &slot, &free, h);
        // Each triangle that touches the square, laid flat on the stamp's grid by where its smoothed points stand, with what each point
        // stands proud of its smoothed self (in the frame, in half sides) carried across it.
        let offset = |k: usize| {
            let o = actual[k] - smooth[k];
            Vec3::new(o.dot(along), o.dot(across), o.dot(n)) / h
        };
        let grid = side as f32;
        let mut cell: Vec<Option<(f32, Vec3)>> = vec![None; side * side];
        for &[a, b, c] in &self.tris {
            let stand = |v: u32| match slot.get(&v) {
                Some(&k) => (smooth[k], offset(k)),
                None => (self.outside.get(&v).map_or(Vec3::ZERO, |o| o.0), Vec3::ZERO),
            };
            let ((pa, oa), (pb, ob), (pc, oc)) = (stand(a), stand(b), stand(c));
            let facing = (pb - pa).cross(pc - pa).normalize_or_zero().dot(n);
            if facing < 0.1 {
                continue;
            }
            // Grid coordinates: columns run along, rows run towards the picture's bottom (across, negated).
            let to_grid = |p: Vec3| {
                let (u, w) = local(p);
                ((u + 1.0) * 0.5 * grid - 0.5, (-w + 1.0) * 0.5 * grid - 0.5)
            };
            let ((xa, ya), (xb, yb), (xc, yc)) = (to_grid(pa), to_grid(pb), to_grid(pc));
            let (x0, x1) = (xa.min(xb).min(xc).floor().max(0.0) as usize, xa.max(xb).max(xc).ceil().min(grid - 1.0).max(0.0) as usize);
            let (y0, y1) = (ya.min(yb).min(yc).floor().max(0.0) as usize, ya.max(yb).max(yc).ceil().min(grid - 1.0).max(0.0) as usize);
            let det = (yb - yc) * (xa - xc) + (xc - xb) * (ya - yc);
            if det.abs() < 1e-9 {
                continue;
            }
            let ground = (pa + pb + pc) / 3.0;
            let height = (ground - patch.centre).dot(n);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let (px, py) = (x as f32, y as f32);
                    let l0 = ((yb - yc) * (px - xc) + (xc - xb) * (py - yc)) / det;
                    let l1 = ((yc - ya) * (px - xc) + (xa - xc) * (py - yc)) / det;
                    let l2 = 1.0 - l0 - l1;
                    if l0 < -0.02 || l1 < -0.02 || l2 < -0.02 {
                        continue;
                    }
                    let spot = &mut cell[y * side + x];
                    // Where triangles overlap, the upper one is the surface.
                    if spot.is_none_or(|(h0, _)| height > h0) {
                        *spot = Some((height, oa * l0 + ob * l1 + oc * l2));
                    }
                }
            }
        }
        // Small gaps between triangles (and where the surface leans away) take what is round them.
        let mut grid_offsets: Vec<Option<Vec3>> = cell.iter().map(|c| c.map(|(_, o)| o)).collect();
        for _ in 0..3 {
            let before = grid_offsets.clone();
            for y in 0..side {
                for x in 0..side {
                    if before[y * side + x].is_some() {
                        continue;
                    }
                    let (mut sum, mut count) = (Vec3::ZERO, 0);
                    for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        if nx >= 0 && ny >= 0 && nx < side as i32 && ny < side as i32 && let Some(o) = before[ny as usize * side + nx as usize] {
                            sum += o;
                            count += 1;
                        }
                    }
                    if count >= 3 {
                        grid_offsets[y * side + x] = Some(sum / count as f32);
                    }
                }
            }
        }
        // Rubbed over a little (a three point blur, twice), so no step of the offsets from one texel to the next is more than the grid can carry: a tall, thin horn's tip
        // is a few texels, and a stamp laid from the bare values folds over there.
        let mut field: Vec<Vec3> = grid_offsets.iter().map(|o| o.unwrap_or(Vec3::ZERO)).collect();
        for _ in 0..BLUR_PASSES {
            let mut across_pass = field.clone();
            for y in 0..side {
                for x in 1..side - 1 {
                    across_pass[y * side + x] = (field[y * side + x - 1] + field[y * side + x] * 2.0 + field[y * side + x + 1]) * 0.25;
                }
            }
            for y in 1..side - 1 {
                for x in 0..side {
                    field[y * side + x] = (across_pass[(y - 1) * side + x] + across_pass[y * side + x] * 2.0 + across_pass[(y + 1) * side + x]) * 0.25;
                }
            }
        }
        // Eased to nothing towards the rim, so the stamp lays down with no step at its edge.
        let mut out = Vec::with_capacity(side * side);
        for y in 0..side {
            for x in 0..side {
                let (u, v) = ((x as f32 + 0.5) / grid * 2.0 - 1.0, (y as f32 + 0.5) / grid * 2.0 - 1.0);
                let edge = u.abs().max(v.abs());
                let t = ((edge - FADE_FROM) / (FADE_TO - FADE_FROM)).clamp(0.0, 1.0);
                let window = 1.0 - t * t * (3.0 - 2.0 * t);
                out.push(field[y * side + x].to_array().map(|c| c * window));
            }
        }
        let stamp = Vdm::new(side, out);
        (stamp.reach() > 0.02).then_some(stamp)
    }
}

/// The points of the square as they would lie with nothing standing out of them: the free ones solved for (the rest are held where they are). Along the ground each
/// point goes to the average of its neighbours (a harmonic solve, which spreads the points evenly and never folds them over), and its height above the ground is that of
/// a thin plate (the plate equation, `L h = y` with `L y = 0`, with the held points' own `L h` as `y`'s edge), which keeps the ground's own curve (a ball's face is not
/// flattened to a sheet) and takes out a bump. Each is a sparse system solved by conjugate gradients on all cores, in about as many rounds as the square is edges
/// across; it stops early, partly done, only after `WORK` point-rounds (so a very dense square gets fewer rounds), however long that takes on the machine.
fn relax(g: &Gathered, slot: &HashMap<u32, usize>, free: &[bool], half: f32) -> Vec<Vec3> {
    use rayon::prelude::*;
    let (ids, actual) = (&g.ids, &g.actual);
    let unknown: Vec<usize> = (0..ids.len()).filter(|&k| free[k]).collect();
    let mut out = actual.to_vec();
    if unknown.is_empty() {
        return out;
    }
    let mut at = vec![usize::MAX; ids.len()];
    for (u, &k) in unknown.iter().enumerate() {
        at[k] = u;
    }
    // One row for each unknown: its degree, the unknowns it touches, and the held points beside it (for the right sides).
    let mut start: Vec<u32> = Vec::with_capacity(unknown.len() + 1);
    let mut cols: Vec<u32> = Vec::with_capacity(unknown.len() * 6);
    let mut deg: Vec<f32> = Vec::with_capacity(unknown.len());
    let mut held_pos: Vec<Vec3> = Vec::with_capacity(unknown.len());
    // The same for the heights above the ground (in the x of a vector, so one solver does both): the held points' heights and their Laplacians' heights.
    let mut held_h: Vec<Vec3> = Vec::with_capacity(unknown.len());
    let mut held_lap_h: Vec<Vec3> = Vec::with_capacity(unknown.len());
    let (up, centre) = (g.patch.normal, g.patch.centre);
    start.push(0);
    for &k in &unknown {
        let (mut hp, mut hl) = (Vec3::ZERO, Vec3::ZERO);
        let nbs = &g.nbrs[k];
        for nb in nbs {
            match slot.get(nb) {
                Some(&s) if free[s] => cols.push(at[s] as u32),
                Some(&s) => {
                    hp += actual[s];
                    hl += g.lap[s];
                }
                None => {
                    let (p, l) = g.outside.get(nb).copied().unwrap_or_default();
                    hp += p;
                    hl += l;
                }
            }
        }
        deg.push(nbs.len() as f32);
        // `hp` is a sum of positions: the heights' sum is the sum of the offsets from the centre along the normal.
        held_h.push(Vec3::new((hp - centre * held_count(nbs, slot, free) as f32).dot(up), 0.0, 0.0));
        held_lap_h.push(Vec3::new(hl.dot(up), 0.0, 0.0));
        held_pos.push(hp);
        start.push(cols.len() as u32);
    }
    let n = unknown.len();
    let apply = |x: &[Vec3], y: &mut [Vec3]| {
        y.par_iter_mut().enumerate().for_each(|(i, yi)| {
            let mut sum = Vec3::ZERO;
            for &c in &cols[start[i] as usize..start[i + 1] as usize] {
                sum += x[c as usize];
            }
            *yi = x[i] * deg[i] - sum;
        });
    };
    // The three coordinates are three systems with the same matrix, so each has its own step lengths.
    let dot = |a: &[Vec3], b: &[Vec3]| -> [f64; 3] {
        // Each chunk's sum is found on the pool, and the chunks' are added in order, so the answer is the same on any number of cores and under any load
        // (a reduce adds them in whatever order the pool splits them, and float sums change with the order).
        let parts: Vec<[f64; 3]> = a.par_chunks(4096).zip(b.par_chunks(4096)).map(|(a, b)| {
            let mut s = [0.0f64; 3];
            for (a, b) in a.iter().zip(b) {
                s[0] += (a.x * b.x) as f64;
                s[1] += (a.y * b.y) as f64;
                s[2] += (a.z * b.z) as f64;
            }
            s
        }).collect();
        parts.iter().fold([0.0; 3], |a, b| [a[0] + b[0], a[1] + b[1], a[2] + b[2]])
    };
    // The most rounds a solve gets: 2500, fewer as the square has more points, a fixed count and not a clock.
    let rounds = (WORK / n.max(1)).clamp(100, 2500);
    // Done when what is left over at a point, on average, is a ten thousandth of the half side (of the plate's own `y` scale for the first solve).
    let solve = |rhs: &[Vec3], from: Vec<Vec3>, enough: f64| -> Vec<Vec3> {
        let mut x = from;
        let mut ax = vec![Vec3::ZERO; n];
        apply(&x, &mut ax);
        let mut r: Vec<Vec3> = rhs.iter().zip(&ax).map(|(b, a)| *b - *a).collect();
        let mut p = r.clone();
        let mut rr = dot(&r, &r);
        let mut ap = vec![Vec3::ZERO; n];
        for _ in 0..rounds {
            if rr.iter().all(|&v| v <= enough) {
                break;
            }
            apply(&p, &mut ap);
            let pap = dot(&p, &ap);
            let alpha = Vec3::new(step(rr[0], pap[0]), step(rr[1], pap[1]), step(rr[2], pap[2]));
            x.par_iter_mut().zip(p.par_iter()).for_each(|(x, p)| *x += *p * alpha);
            r.par_iter_mut().zip(ap.par_iter()).for_each(|(r, a)| *r -= *a * alpha);
            let next = dot(&r, &r);
            let beta = Vec3::new(step(next[0], rr[0]), step(next[1], rr[1]), step(next[2], rr[2]));
            p.par_iter_mut().zip(r.par_iter()).for_each(|(p, r)| *p = *r + *p * beta);
            rr = next;
        }
        x
    };
    let enough = ((TOLERANCE * half) as f64).powi(2) * n as f64;
    // Along the ground: each point at the average of its neighbours, starting from where it is.
    let flat = solve(&held_pos, unknown.iter().map(|&k| actual[k]).collect(), enough);
    // Its height: the plate's second field first (harmonic, with the held points' own Laplacian at its edge), then the plate, `L h = y`, with the held heights where they are.
    let y = solve(&held_lap_h, vec![Vec3::ZERO; n], enough * 0.01);
    let rhs: Vec<Vec3> = y.iter().zip(&held_h).map(|(y, h)| *y + *h).collect();
    let height = solve(&rhs, unknown.iter().map(|&k| Vec3::new((actual[k] - centre).dot(up), 0.0, 0.0)).collect(), enough);
    for (u, &k) in unknown.iter().enumerate() {
        // Where it went along the ground, at the plate's height instead of the film's.
        let at = flat[u];
        out[k] = at + up * (height[u].x - (at - centre).dot(up));
    }
    out
}

/// How many of a point's neighbours are held (the ones that add to its right side).
fn held_count(nbs: &[u32], slot: &HashMap<u32, usize>, free: &[bool]) -> usize {
    nbs.iter().filter(|nb| !slot.get(nb).is_some_and(|&s| free[s])).count()
}

/// `a / b`, or nothing if `b` is no use as a divisor (a system that is already done).
fn step(a: f64, b: f64) -> f32 {
    if b.abs() < 1e-30 { 0.0 } else { (a / b) as f32 }
}

/// How many point-rounds the smoothing of a square may spend (a round is one pass of the conjugate gradients over every free point): a fixed amount of work, so a cut comes out the same on a busy machine as on a quiet one.
const WORK: usize = 300_000_000;
/// How near the smoothed copy is solved to, as a share of the half side (what is left over at a point, on average): a tight answer flattens a tall horn's tube so far that the stamp
/// it makes is all stretch and folds when laid, and a loose one leaves the horn the little of its own shape that lets it come back.
const TOLERANCE: f32 = 1.0e-4;
/// How many times the cut offsets are blurred before they are kept.
const BLUR_PASSES: usize = 2;
/// Where the smoothing holds the surface still, as a share of the half side.
const RIM: f32 = 0.92;
/// Where the stamp's edge fade begins and ends.
const FADE_FROM: f32 = 0.6;
const FADE_TO: f32 = 0.97;

/// A square of the surface to cut a stamp from: where it is, which way the surface faces, which way is right on the stamp, and half its side.
#[derive(Clone, Copy, Debug)]
pub struct Patch {
    pub centre: Vec3,
    pub normal: Vec3,
    pub along: Vec3,
    pub half: f32,
}

impl Patch {
    /// The patch for the next, larger try at a feature that stood past this one's edge: `scale` times as big, its middle moved to where the stamp cut from this one
    /// had its height (`heart`, in this patch's half sides).
    pub fn grown(&self, scale: f32, heart: (f32, f32)) -> Patch {
        let across = self.normal.cross(self.along);
        // The stamp's v runs against the surface's across (see the Stamp brush's lay).
        let centre = self.centre + self.along * (heart.0 * self.half) - across * (heart.1 * self.half);
        Patch { centre, half: self.half * scale, ..*self }
    }

    /// The patch under the surface point `centre` with `half` its half side: `normal` is how the clay there faces, `right` the way the view's right goes (it is flattened onto the surface).
    pub fn new(centre: Vec3, normal: Vec3, right: Vec3, half: f32) -> Patch {
        let normal = normal.normalize_or(Vec3::Y);
        let flat = right - normal * right.dot(normal);
        Patch { centre, normal, along: flat.try_normalize().unwrap_or_else(|| normal.any_orthonormal_vector()), half }
    }
}

/// The stamps made in code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MadeStamp {
    Dome,
    Spike,
    Horn,
    Fin,
    Tuft,
}

impl MadeStamp {
    pub const ALL: [MadeStamp; 5] = [MadeStamp::Dome, MadeStamp::Spike, MadeStamp::Horn, MadeStamp::Fin, MadeStamp::Tuft];

    pub fn name(self) -> &'static str {
        match self {
            MadeStamp::Dome => "Dome",
            MadeStamp::Spike => "Spike",
            MadeStamp::Horn => "Curled horn",
            MadeStamp::Fin => "Fin",
            MadeStamp::Tuft => "Fur tuft",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            MadeStamp::Dome => "A round swelling that draws the clay in as it rises: a knuckle, a boss, a bud",
            MadeStamp::Spike => "A narrow cone, for thorns, horns and teeth",
            MadeStamp::Horn => "A cone that leans over along the stroke as it rises, with its tip past its foot",
            MadeStamp::Fin => "A thin wall across the stamp, for fins, crests and ridges",
            MadeStamp::Tuft => "Three pointed lobes of fur that lean over along the stroke, the middle the tallest, with a crease between them",
        }
    }

    /// The group it sorts into in the library.
    pub fn category(self) -> crate::tips::Category {
        match self {
            MadeStamp::Tuft => crate::tips::Category::Fur,
            _ => crate::tips::Category::Shapes,
        }
    }

    /// The offset at `(x, y)`, each -1 to 1 (x along the stroke, y towards the picture's top), in half sides.
    fn offset(self, x: f32, y: f32) -> [f32; 3] {
        let d = (x * x + y * y).sqrt();
        let ease = |t: f32| {
            let t = t.clamp(0.0, 1.0);
            1.0 - t * t * (3.0 - 2.0 * t)
        };
        match self {
            MadeStamp::Dome => {
                let z = 0.7 * ease(d / 0.85).powf(1.2);
                // Rising pulls the clay in towards the middle.
                let pull = -0.25 * z;
                [x * pull, y * pull, z]
            }
            MadeStamp::Spike => {
                let t = (1.0 - d / 0.8).clamp(0.0, 1.0);
                let z = 1.5 * t.powf(1.35);
                [-x * 0.45 * z, -y * 0.45 * z, z]
            }
            MadeStamp::Horn => {
                let t = (1.0 - d / 0.8).clamp(0.0, 1.0);
                let z = 1.15 * t.powf(1.2);
                // The higher the clay, the further along it is carried, so the tip comes to hang over beyond the foot (and stays inside the square).
                [-x * 0.35 * z + 0.5 * z * z, -y * 0.35 * z, z]
            }
            MadeStamp::Fin => {
                let across = ease(y.abs() / 0.22);
                let lengthwise = ease((x.abs() - 0.3) / 0.55);
                let z = 1.0 * across * lengthwise;
                [0.0, -y.signum() * 0.1 * z, z]
            }
            MadeStamp::Tuft => {
                // Three cones side by side across the stroke, each narrowing to a point and leaning along it, the middle the tallest. They add, so there is a crease where they meet.
                let mut o = [0.0f32; 3];
                for (cy, h) in [(-0.42f32, 0.85f32), (0.0, 1.1), (0.42, 0.8)] {
                    let (dx, dy) = (x, y - cy);
                    let t = (1.0 - (dx * dx + dy * dy).sqrt() / 0.34).clamp(0.0, 1.0);
                    let z = h * t.powf(1.3);
                    o[0] += -dx * 0.3 * z + 0.5 * z * z;
                    o[1] += -dy * 0.35 * z;
                    o[2] += z;
                }
                o
            }
        }
    }
}

/// An EXR's first three channels, as `(width, height, rgb)` (the first layer; a missing blue or green reads as nothing).
fn read_exr_rgb(path: &Path) -> anyhow::Result<(usize, usize, Vec<[f32; 3]>)> {
    use anyhow::Context;
    let image = exr::prelude::read_first_rgba_layer_from_file(
        path,
        |res, _| (res.width(), res.height(), vec![[0.0f32; 3]; res.width() * res.height()]),
        |(w, _, px): &mut (usize, usize, Vec<[f32; 3]>), pos, (r, g, b, _a): (f32, f32, f32, f32)| px[pos.y() * *w + pos.x()] = [r, g, b],
    )
    .with_context(|| format!("couldn't read {} as an EXR", path.display()))?;
    let (w, h, px) = image.layer_data.channel_data.pixels;
    anyhow::ensure!(w > 0 && h > 0 && w <= 8192 && h <= 8192, "the picture is {w} by {h}; a stamp can be at most 8192 across");
    Ok((w, h, px))
}

/// An EXR's first channel as grey values 0 to 1, for a tip (a picture of one channel, or its brightness if it has colour).
pub fn read_exr_grey(path: &Path) -> anyhow::Result<(usize, usize, Vec<f32>)> {
    let (w, h, px) = read_exr_rgb(path)?;
    Ok((w, h, px.into_iter().map(|[r, g, b]| (r * 0.2126 + g * 0.7152 + b * 0.0722).clamp(0.0, 1.0)).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn knob() -> (SculptMesh, Patch) {
        // A flat sheet, 2 across, with a bump 0.25 high in the middle.
        let n = 64;
        let mut pos = Vec::new();
        for j in 0..=n {
            for i in 0..=n {
                let (x, y) = (i as f32 / n as f32 * 2.0 - 1.0, j as f32 / n as f32 * 2.0 - 1.0);
                let d = (x * x + y * y).sqrt();
                let z = 0.25 * (1.0 - (d / 0.4).min(1.0).powi(2)).powi(2);
                pos.push(Vec3::new(x, y, z));
            }
        }
        let mut tris = Vec::new();
        for j in 0..n {
            for i in 0..n {
                let a = (j * (n + 1) + i) as u32;
                let (b, c, d) = (a + 1, a + n as u32 + 1, a + n as u32 + 2);
                tris.push([a, b, d]);
                tris.push([a, d, c]);
            }
        }
        (SculptMesh::new(pos, tris), Patch::new(Vec3::ZERO, Vec3::Z, Vec3::X, 0.8))
    }

    #[test]
    fn a_stamp_comes_back_from_its_bytes_and_a_bad_one_is_refused() {
        let v = Vdm::made(MadeStamp::Horn);
        let back = Vdm::from_bytes(&v.to_bytes()).unwrap();
        assert_eq!(back, v);
        assert!(Vdm::from_bytes(b"nope").is_err());
        let mut cut = v.to_bytes();
        cut.truncate(40);
        assert!(Vdm::from_bytes(&cut).is_err());
        let mut newer = v.to_bytes();
        newer[4] = 9;
        assert!(Vdm::from_bytes(&newer).unwrap_err().to_string().contains("newer"));
    }

    #[test]
    fn every_stamp_made_in_code_is_nothing_at_its_edge_and_something_in_the_middle() {
        for kind in MadeStamp::ALL {
            let v = Vdm::made(kind);
            assert!(v.sample(0.0, 0.0).z > 0.1 || kind == MadeStamp::Fin, "{} has nothing in the middle", kind.name());
            assert!(v.reach() > 0.3, "{}", kind.name());
            for k in 0..=20 {
                let t = k as f32 / 10.0 - 1.0;
                for (u, w) in [(t, -0.99), (t, 0.99), (-0.99, t), (0.99, t)] {
                    assert!(v.sample(u, w).length() < 0.02, "{} is {} at its edge ({u}, {w})", kind.name(), v.sample(u, w).length());
                }
            }
        }
    }

    #[test]
    fn the_fur_tuft_has_three_lobes_with_creases_the_middle_tallest_and_its_points_lean_along_the_stroke() {
        let v = Vdm::made(MadeStamp::Tuft);
        // Across the stroke at its middle: three tops with a dip between each pair.
        let row: Vec<f32> = (0..200).map(|i| v.sample(0.0, 1.0 - i as f32 / 199.0 * 2.0).z).collect();
        let tops = (1..199).filter(|&i| row[i] > row[i - 1] && row[i] >= row[i + 1] && row[i] > 0.2).count();
        assert_eq!(tops, 3, "{tops} lobes");
        let (mid, side) = (v.sample(0.0, 0.0).z, v.sample(0.0, 0.42).z.max(v.sample(0.0, -0.42).z));
        assert!(mid > side * 1.15, "middle {mid}, sides {side}");
        let between = v.sample(0.0, 0.21).z;
        assert!(between < mid * 0.6 && between < side * 0.9, "crease {between}");
        // Higher clay is carried further along the stroke, so the points hang over their feet.
        assert!(v.sample(0.0, 0.0).x > 0.3, "the middle point leans {}", v.sample(0.0, 0.0).x);
        assert!(v.sample(0.0, 0.0).x > v.sample(0.0, 0.33).x, "a low lobe leans less than the tall one");
        assert_eq!(MadeStamp::Tuft.category(), crate::tips::Category::Fur);
    }

    #[test]
    fn a_stamp_samples_nothing_outside_and_is_smooth_between_texels() {
        let v = Vdm::made(MadeStamp::Dome);
        assert_eq!(v.sample(1.0, 0.0), Vec3::ZERO);
        assert_eq!(v.sample(0.0, -1.5), Vec3::ZERO);
        let (a, b) = (v.sample(0.100, 0.0), v.sample(0.101, 0.0));
        assert!((a - b).length() < 0.01);
    }

    #[test]
    fn a_bad_number_in_a_file_cant_throw_the_clay_away() {
        let v = Vdm::new(2, vec![[f32::NAN, 1.0e9, -1.0e9], [0.0; 3], [0.0; 3], [0.0; 3]]);
        assert!(v.reach() <= LIMIT * 1.8);
        assert!(v.at(0, 0).is_finite());
    }

    #[test]
    fn a_stamp_cut_from_a_bump_keeps_the_bump_and_not_the_ground() {
        let (mesh, patch) = knob();
        let v = Vdm::from_surface(&mesh, &patch, 64).expect("a bump is something");
        // The bump is 0.25 high and the square 0.8 half side: about 0.3 half sides at the middle, and the ground round it flat.
        let top = v.sample(0.0, 0.0).z;
        assert!(top > 0.15 && top < 0.45, "the middle stands {top} proud");
        assert!(v.sample(0.7, 0.7).length() < 0.05, "the ground is {} proud", v.sample(0.7, 0.7).length());
        assert!(v.sample(0.95, 0.0).length() < 0.02);
    }

    #[test]
    fn a_bump_on_a_ball_is_cut_without_the_balls_own_curve() {
        // A ball's face is not flat, and a stamp cut from it mustn't lay a cap of that curve down wherever it goes.
        let mut ball = SculptMesh::icosphere(6, 1.0);
        for p in ball.pos.iter_mut() {
            let d = (p.truncate().length()).min(0.3) / 0.3;
            if p.z > 0.0 {
                *p *= 1.0 + 0.12 * (1.0 - d * d).powi(2);
            }
        }
        let patch = Patch::new(Vec3::new(0.0, 0.0, 1.0), Vec3::Z, Vec3::X, 0.45);
        let v = Vdm::from_surface(&ball, &patch, 64).expect("a bump on a ball is something");
        assert!(v.sample(0.0, 0.0).z > 0.15, "the bump stands {} proud", v.sample(0.0, 0.0).z);
        let mut ground = 0.0f32;
        for k in 0..40 {
            let t = k as f32 / 40.0 * std::f32::consts::TAU;
            // A ring well outside the bump (it is 0.3 across, a third of the way to the edge) and inside the fade.
            ground = ground.max(v.sample(0.62 * t.cos(), 0.62 * t.sin()).length());
        }
        assert!(ground < 0.05, "the ball's own curve is {ground} of a half side in the stamp");
    }

    #[test]
    fn a_square_that_took_in_part_of_a_bump_grows_until_the_height_stops_changing() {
        // The bump is 0.25 high and 0.8 across; the first square is 0.4 across with its middle off to one side of the bump.
        let (mesh, _) = knob();
        let mut patch = Patch::new(Vec3::new(0.12, -0.08, 0.0), Vec3::Z, Vec3::X, 0.2);
        let mut heights = Vec::new();
        for _ in 0..4 {
            let v = Gathered::of(&mesh, &patch).and_then(|g| g.cut(64)).expect("there is a bump in it");
            heights.push(v.reach() * patch.half);
            // Where its height is gathered is towards the bump's middle, which is where the next square goes.
            let (u, w) = v.heart();
            let next = patch.grown(1.6, (u, w));
            assert!(next.centre.truncate().length() <= patch.centre.truncate().length() + 0.02, "{} then {}", patch.centre, next.centre);
            patch = next;
        }
        assert!(heights[1] > heights[0] * 1.15, "the bigger square sees {} against {}", heights[1], heights[0]);
        assert!(heights[3] < heights[2] * 1.1 + 0.01, "it is still growing: {heights:?}");
        assert!((heights[3] - 0.25).abs() < 0.08, "the whole bump is {} high: {heights:?}", heights[3]);
    }

    #[test]
    fn the_heart_of_a_stamp_is_where_its_height_is() {
        let middle = Vdm::made(MadeStamp::Dome).heart();
        assert!(middle.0.abs() < 0.02 && middle.1.abs() < 0.02, "{middle:?}");
        let mut data = vec![[0.0f32; 3]; 16];
        // One texel standing up, in the right-hand column of the second row: to the right (u up) and above the middle (v down is the picture's down).
        data[1 * 4 + 3] = [0.0, 0.0, 1.0];
        let (u, v) = Vdm::new(4, data).heart();
        assert!(u > 0.7 && v < -0.2 && v > -0.3, "{u} {v}");
    }

    #[test]
    fn a_flat_patch_is_nothing_to_keep() {
        let (mut mesh, patch) = knob();
        for p in mesh.pos.iter_mut() {
            p.z = 0.0;
        }
        assert!(Vdm::from_surface(&mesh, &patch, 32).is_none());
    }

    #[test]
    fn a_patch_over_no_clay_is_none() {
        let (mesh, patch) = knob();
        let far = Patch { centre: Vec3::new(40.0, 0.0, 0.0), ..patch };
        assert!(Vdm::from_surface(&mesh, &far, 32).is_none());
    }

    #[test]
    fn a_picture_of_three_channels_is_centred_in_a_square_and_big_ones_are_averaged_down() {
        let v = Vdm::from_rgb(4, 2, &[[1.0, 0.0, 0.0]; 8]);
        assert_eq!(v.side, 4);
        assert_eq!(v.at(0, 0), Vec3::ZERO);
        assert_eq!(v.at(0, 1), Vec3::X);
        let big = Vdm::from_rgb(512, 512, &vec![[0.0, 0.0, 0.5]; 512 * 512]);
        assert_eq!(big.side, MAX_SIDE);
        assert!((big.at(100, 100).z - 0.5).abs() < 1e-5);
    }

    #[test]
    fn an_exr_written_is_the_stamp_read_back() {
        let dir = std::env::temp_dir().join(format!("barro-vdm-exr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("horn.exr");
        let v = Vdm::made(MadeStamp::Horn);
        v.save_exr(&path).unwrap();
        let back = Vdm::load(&path).unwrap();
        assert_eq!(back.side, v.side);
        assert!((back.sample(0.1, 0.2) - v.sample(0.1, 0.2)).length() < 1e-4);
        let (_, _, grey) = read_exr_grey(&path).unwrap();
        assert_eq!(grey.len(), v.side * v.side);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// `cargo test --release cut_timing -- --ignored --nocapture`: what cutting a stamp costs on a fine sheet (the smoothing stops at its time limit).
    #[test]
    #[ignore]
    fn cut_timing() {
        for n in [200usize, 400, 800] {
            let mut pos = Vec::new();
            for j in 0..=n {
                for i in 0..=n {
                    let (x, y) = (i as f32 / n as f32 * 2.0 - 1.0, j as f32 / n as f32 * 2.0 - 1.0);
                    let d = (x * x + y * y).sqrt();
                    pos.push(Vec3::new(x, y, 0.25 * (1.0 - (d / 0.4).min(1.0).powi(2)).powi(2)));
                }
            }
            let mut tris = Vec::new();
            for j in 0..n {
                for i in 0..n {
                    let a = (j * (n + 1) + i) as u32;
                    let (b, c, d) = (a + 1, a + n as u32 + 1, a + n as u32 + 2);
                    tris.push([a, b, d]);
                    tris.push([a, d, c]);
                }
            }
            let mesh = SculptMesh::new(pos, tris);
            let patch = Patch::new(Vec3::ZERO, Vec3::Z, Vec3::X, 0.6);
            let t = std::time::Instant::now();
            let v = Gathered::of(&mesh, &patch).and_then(|g| g.cut(MODEL_SIDE));
            println!("{} triangles ({} in the square): {:.0} ms, {}", mesh.tris.len(), (n as f32 * 0.6) as usize * (n as f32 * 0.6) as usize * 4, t.elapsed().as_secs_f32() * 1000.0, v.map_or("nothing".to_string(), |v| format!("{:.2} high", v.reach())));
        }
    }
}
