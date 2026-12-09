//! Colour on the clay: a colour on every point, painted with the Paint brush (or filled into a face set, the masked clay or all of it) for blocking out
//! a model's colours before it goes to Umber to be painted properly. It goes out in a `.glb` as `COLOR_0`, which Umber bakes to a texture.
//!
//! **What is kept.** One word a point, the bytes red, green, blue and how much of it there is (0 is bare clay, 255 is all paint), red and green and
//! blue in sRGB as a colour picker gives them. The view shows the clay's own colour under a point's paint by that last byte, so a soft edge fades
//! into the clay rather than into white. The word is what the card reads too (four 8 bit numbers, `Unorm8x4`), so nothing is turned on the way.
//!
//! Like the mask, nothing is made until the first paint, so a model that is never painted costs nothing. The words are shared (`Arc`) so a save or
//! an operation on a worker takes them without a copy; the first paint after that copies them once.
//!
//! **Painting** goes a step at a time towards the colour, never past it, and always at least one step of 255 while the brush reaches a point at
//! all, so a soft brush still gets all the way there (8 bits a channel would otherwise stop short where a step rounds to nothing).

use std::sync::Arc;

/// A point's colour: red, green and blue (sRGB) and how much paint, a byte each, red the lowest.
pub type Rgba = u32;

/// Bare clay: no paint, and white under it, so a file that reads only the colour (and not how much) sees nothing.
pub const BARE: Rgba = pack([255, 255, 255, 0]);

/// How far one full-strength dab takes a point towards the colour at the brush's centre.
pub const RATE: f32 = 0.5;

/// What the colour is called among a saved file's layers (four numbers a point, 0 to 1).
pub const LAYER: &str = "colour";

pub const fn pack(c: [u8; 4]) -> Rgba {
    u32::from_le_bytes(c)
}

pub const fn unpack(c: Rgba) -> [u8; 4] {
    c.to_le_bytes()
}

/// A fresh epoch, never handed out before, so two meshes' colours never look like the same copy.
fn next_epoch() -> u32 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Default)]
pub struct Colour {
    v: Arc<Vec<Rgba>>,
    /// Changes each time the values are replaced whole (a number no other colour has had), so the card knows its copy is stale.
    epoch: u32,
}

impl Colour {
    /// Whether nothing has been painted (no colour kept at all).
    pub fn is_empty(&self) -> bool {
        self.v.is_empty()
    }

    /// Point `i`'s colour, bare clay when nothing is painted.
    #[inline]
    pub fn get(&self, i: usize) -> Rgba {
        self.v.get(i).copied().unwrap_or(BARE)
    }

    /// The words, a point each, empty when nothing was painted. Shared, so a worker can hold them.
    pub fn shared(&self) -> &Arc<Vec<Rgba>> {
        &self.v
    }

    pub fn values(&self) -> &[Rgba] {
        &self.v
    }

    /// Makes room for `n` points, all bare; a no-op once there is.
    pub fn ensure(&mut self, n: usize) {
        if self.v.len() != n {
            self.v = Arc::new(vec![BARE; n]);
            self.epoch = next_epoch();
        }
    }

    /// Room for `n` points when a colour is kept (new ones bare).
    pub fn grow(&mut self, n: usize) {
        if !self.v.is_empty() && self.v.len() < n {
            Arc::make_mut(&mut self.v).resize(n, BARE);
        }
    }

    /// Room for `n` more when a colour is kept.
    pub fn reserve(&mut self, n: usize) {
        if !self.v.is_empty() {
            Arc::make_mut(&mut self.v).reserve(n);
        }
    }

    /// The words to write into, copied first if a save or a step still holds them. Only once there is a colour.
    pub fn words_mut(&mut self) -> &mut Vec<Rgba> {
        Arc::make_mut(&mut self.v)
    }

    pub fn set(&mut self, i: usize, c: Rgba) {
        Arc::make_mut(&mut self.v)[i] = c;
    }

    /// Point `dst` takes the mean of `a` and `b` (dynamic topology splitting an edge, or a join).
    pub fn mix(&mut self, dst: usize, a: usize, b: usize) {
        if self.v.is_empty() {
            return;
        }
        let c = mean(self.v[a], self.v[b]);
        Arc::make_mut(&mut self.v)[dst] = c;
    }

    /// Drops the colour altogether, giving the memory back.
    pub fn clear(&mut self) {
        self.v = Arc::new(Vec::new());
        self.epoch = next_epoch();
    }

    /// Changes whenever the values are replaced whole (made, cleared, installed); single points set later don't count.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// Takes a whole new colour (from a finished operation): all of the mesh's points, or nothing. A colour with no paint anywhere is nothing.
    pub fn install(&mut self, values: Vec<Rgba>) {
        self.install_shared(Arc::new(values));
    }

    pub fn install_shared(&mut self, values: Arc<Vec<Rgba>>) {
        self.v = if values.iter().any(|&c| amount(c) > 0) { values } else { Arc::new(Vec::new()) };
        self.epoch = next_epoch();
    }

    /// The colour as the layer a saved file holds (four numbers a point, 0 to 1), or none when nothing is painted.
    pub fn to_layers(&self) -> Vec<crate::io::Layer> {
        if self.v.is_empty() { Vec::new() } else { vec![crate::io::Layer { name: LAYER.into(), values: to_floats(&self.v) }] }
    }
}

/// Paints every point the mask leaves free with `rgb` (as far as it is free), or with `None` rubs the paint off them, as one undo step: the points
/// changed and the colours they had. A colour left with no paint anywhere is dropped.
pub fn fill(mesh: &mut crate::mesh::SculptMesh, dirty: &mut crate::brush::Dirty, rgb: Option<[u8; 3]>) -> Option<crate::brush::Step> {
    fill_reach(mesh, dirty, rgb, &Reach::Free, 1.0)
}

/// Which points a fill reaches, and how much of the way to the colour each is taken.
pub enum Reach<'a> {
    /// What the mask leaves free (the Paint bar's Fill): a point masked all the way is left alone.
    Free,
    /// Every point, whatever the mask says.
    All,
    /// Only where the mask is, by how much it is (a recipe's `"mask": true`).
    Masked,
    /// Exactly the points flagged (a face set's points, say), whatever the mask says.
    Flags(&'a [bool]),
    /// Each point by its own share, 0 to 1 (a designed shape's coverage), whatever the mask says.
    Weights(&'a [f32]),
}

impl Reach<'_> {
    #[inline]
    fn weight(&self, mesh: &crate::mesh::SculptMesh, v: usize) -> f32 {
        match self {
            Reach::Free => mesh.mask.free(v),
            Reach::All => 1.0,
            Reach::Masked => mesh.mask.get(v),
            Reach::Flags(f) => f.get(v).map_or(0.0, |&on| if on { 1.0 } else { 0.0 }),
            Reach::Weights(w) => w.get(v).map_or(0.0, |&w| w.clamp(0.0, 1.0)),
        }
    }
}

/// `fill` for any of the places `Reach` names, each point taken `strength` (0 to 1) of the way it would be (1 is all the way, the colour outright).
pub fn fill_reach(mesh: &mut crate::mesh::SculptMesh, dirty: &mut crate::brush::Dirty, rgb: Option<[u8; 3]>, reach: &Reach, strength: f32) -> Option<crate::brush::Step> {
    if rgb.is_none() && mesh.colour.is_empty() {
        return None;
    }
    mesh.colour.ensure(mesh.pos.len());
    let (mut verts, mut old) = (Vec::new(), Vec::new());
    for v in 0..mesh.pos.len() {
        let (w, was) = (reach.weight(mesh, v) * strength, mesh.colour.get(v));
        if w <= 0.0 {
            continue;
        }
        let now = match rgb {
            Some(c) => paint(was, c, w),
            None => rub(was, w),
        };
        if now != was {
            verts.push(v as u32);
            old.push(was);
            mesh.colour.set(v, now);
            dirty.note_mask(v as u32);
        }
    }
    if mesh.colour.values().iter().all(|&c| amount(c) == 0) {
        mesh.colour.clear();
    }
    (!verts.is_empty()).then(|| crate::brush::Step { verts, colour: old, ..Default::default() })
}

/// What a channel is taken towards: one number for every point, or a number each (a field, such as the distance from an eye's axis).
pub enum Level<'a> {
    Constant(f32),
    Field(&'a [f32]),
}

/// Takes one channel (0 red, 1 green, 2 blue) of each point `reach` and `strength` give a share of towards `level` (0 to 1), and leaves the other two as they
/// are. `level` is the number the exported `COLOR_0` holds (linear, as a mask is read), not an sRGB colour. The channel is worked on as the file shows it (`to_glb`: bare clay reads white), so a point comes out fully painted with the colour the file would
/// have given it, apart from that channel: three masks in the three channels, a red one written after a green one, never undo each other. A point whose
/// shown colour doesn't change is left as it was.
pub fn fill_channel(mesh: &mut crate::mesh::SculptMesh, dirty: &mut crate::brush::Dirty, channel: usize, level: &Level, reach: &Reach, strength: f32) -> Option<crate::brush::Step> {
    mesh.colour.ensure(mesh.pos.len());
    let (mut verts, mut old) = (Vec::new(), Vec::new());
    for v in 0..mesh.pos.len() {
        let w = (reach.weight(mesh, v) * strength).clamp(0.0, 1.0);
        if w <= 0.0 {
            continue;
        }
        let was = mesh.colour.get(v);
        let mut rgb = [0u8; 3];
        rgb.copy_from_slice(&to_glb(was)[..3]);
        let to = match level {
            Level::Constant(x) => *x,
            Level::Field(f) => f.get(v).copied().unwrap_or(0.0),
        };
        // A channel is a mask, not a colour: the number asked for is what the file's `COLOR_0` holds, which is linear, so it is kept here as the
        // sRGB byte that the export turns back into it (and the share of the way is taken in linear too).
        let to = to.clamp(0.0, 1.0);
        let from = srgb_to_linear(rgb[channel] as f32 / 255.0);
        let new = if w >= 1.0 { to } else { from + (to - from) * w };
        rgb[channel] = (linear_to_srgb(new) * 255.0).round().clamp(0.0, 255.0) as u8;
        if rgb[channel] == to_glb(was)[channel] {
            continue;
        }
        verts.push(v as u32);
        old.push(was);
        mesh.colour.set(v, pack([rgb[0], rgb[1], rgb[2], 255]));
        dirty.note_mask(v as u32);
    }
    if mesh.colour.values().iter().all(|&c| amount(c) == 0) {
        mesh.colour.clear();
    }
    (!verts.is_empty()).then(|| crate::brush::Step { verts, colour: old, ..Default::default() })
}

/// An sRGB value (0 to 1) in linear light, as the `.glb` export turns it (`io::glb`).
fn srgb_to_linear(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// A linear value (0 to 1) as sRGB, the inverse of [`srgb_to_linear`].
fn linear_to_srgb(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

/// The points that have a triangle in any of `sets` round them (set 0 is the clay in no set): a point on the border of two sets is in both.
pub fn set_points(mesh: &crate::mesh::SculptMesh, sets: &[u16]) -> Vec<bool> {
    let n = mesh.pos.len();
    let mut on = vec![false; n];
    for &set in sets {
        for (o, t) in on.iter_mut().zip(crate::faceset::touching(mesh.sets.ids(), &mesh.adj, n, set)) {
            *o |= t;
        }
    }
    on
}

/// How much paint a colour has, 0 to 255.
#[inline]
pub fn amount(c: Rgba) -> u8 {
    (c >> 24) as u8
}

/// The mean of two colours, byte by byte (rounded up, so two equal colours give the same back).
#[inline]
pub fn mean(a: Rgba, b: Rgba) -> Rgba {
    blend(&[(a, 0.5), (b, 0.5)])
}

/// Colours mixed by these shares: the amount of paint by the shares, the colour by the shares and how much paint each has, so bare clay's white
/// never washes into the paint beside it.
pub fn blend(parts: &[(Rgba, f32)]) -> Rgba {
    let (mut rgb, mut a) = ([0.0f32; 3], 0.0f32);
    for &(c, w) in parts {
        let o = unpack(c);
        let wa = o[3] as f32 * w;
        for k in 0..3 {
            rgb[k] += o[k] as f32 * wa;
        }
        a += wa;
    }
    let amount = a.round().clamp(0.0, 255.0);
    if amount < 1.0 {
        return BARE;
    }
    pack([(rgb[0] / a).round().clamp(0.0, 255.0) as u8, (rgb[1] / a).round().clamp(0.0, 255.0) as u8, (rgb[2] / a).round().clamp(0.0, 255.0) as u8, amount as u8])
}

/// A byte moved towards `to` by `w` (0 to 1) of the way, at least one step while `w` is anything, never past it.
#[inline]
fn towards(from: u8, to: u8, w: f32) -> u8 {
    if from == to || w <= 0.0 {
        return from;
    }
    let gap = to as f32 - from as f32;
    let step = (gap * w.min(1.0)).round();
    let step = if step == 0.0 { gap.signum() } else { step };
    (from as f32 + step).clamp(0.0, 255.0) as u8
}

/// One dab of paint on a point: `w` of the way (the brush's falloff times its strength) towards `paint` (red, green and blue). Bare clay takes the
/// colour outright and only its amount goes up, so a soft edge is the colour thinning out, not the colour mixed with the white under it.
#[inline]
pub fn paint(old: Rgba, paint: [u8; 3], w: f32) -> Rgba {
    let o = unpack(old);
    let rgb = if o[3] == 0 { paint } else { std::array::from_fn(|k| towards(o[k], paint[k], w)) };
    pack([rgb[0], rgb[1], rgb[2], towards(o[3], 255, w)])
}

/// The paint thinned out by `w` of the way (the brush inverted): the clay shows through again, the colour itself stays.
#[inline]
pub fn rub(old: Rgba, w: f32) -> Rgba {
    let o = unpack(old);
    let a = towards(o[3], 0, w);
    if a == 0 { BARE } else { pack([o[0], o[1], o[2], a]) }
}

/// What the colour is in a `.glb`'s `COLOR_0`, which multiplies the material's base colour: the paint over white by its amount (bare clay is white,
/// changing nothing), with the amount kept in the fourth byte so the file opens in Barro with its soft edges as they were.
pub fn to_glb(c: Rgba) -> [u8; 4] {
    let o = unpack(c);
    let a = o[3] as f32 / 255.0;
    let over = |x: u8| (255.0 + (x as f32 - 255.0) * a).round() as u8;
    [over(o[0]), over(o[1]), over(o[2]), o[3]]
}

/// A `COLOR_0` read back: the paint taken out from over the white again (the inverse of [`to_glb`]). A file that never said how much (no fourth
/// number, or all of them full) is paint everywhere, unless it is white, which is bare clay.
pub fn from_glb(c: [f32; 4]) -> Rgba {
    let a = c[3].clamp(0.0, 1.0);
    if a <= 0.5 / 255.0 {
        return BARE;
    }
    let ch = |x: f32| ((1.0 - (1.0 - x.clamp(0.0, 1.0)) / a).clamp(0.0, 1.0) * 255.0).round() as u8;
    if a >= 1.0 - 0.5 / 255.0 && c[..3].iter().all(|&x| x >= 1.0 - 0.5 / 255.0) {
        return BARE;
    }
    pack([ch(c[0]), ch(c[1]), ch(c[2]), (a * 255.0).round() as u8])
}

/// The words as a file's layer: four numbers a point, 0 to 1.
pub fn to_floats(v: &[Rgba]) -> Vec<f32> {
    v.iter().flat_map(|&c| unpack(c).map(|x| x as f32 / 255.0)).collect()
}

/// A file's layer back to words, if it fits a mesh of `n` points.
pub fn from_floats(f: &[f32], n: usize) -> Option<Vec<Rgba>> {
    (f.len() == n * 4).then(|| f.chunks_exact(4).map(|c| pack(std::array::from_fn(|k| (c[k].clamp(0.0, 1.0) * 255.0).round() as u8))).collect())
}

/// Takes the `colour` layer of a loaded file out of `layers`, if there is one that fits a mesh of `n` points.
pub fn take_layer(layers: &mut Vec<crate::io::Layer>, n: usize) -> Option<Vec<Rgba>> {
    let at = layers.iter().position(|l| l.name == LAYER)?;
    let l = layers.remove(at);
    from_floats(&l.values, n)
}

/// What goes across a remesh: each new point the colour of where it sits on the old surface (the old triangle's corners, mixed by where on it).
pub fn carry_remesh(old: &[Rgba], tris: &[[u32; 3]], source: &[crate::remesh::Carry]) -> Vec<Rgba> {
    if old.is_empty() {
        return Vec::new();
    }
    // Each colour weighted by how much paint it has, so bare clay's white never washes into the paint beside it.
    let flat: Vec<f32> = old.iter().flat_map(|&c| { let o = unpack(c); let a = o[3] as f32; [o[0] as f32 * a, o[1] as f32 * a, o[2] as f32 * a, a] }).collect();
    let carried = crate::remesh::carry_blend(&flat, 4, tris, source);
    carried.chunks_exact(4).map(|c| {
        let a = c[3].round().clamp(0.0, 255.0);
        if a < 1.0 {
            return BARE;
        }
        pack([(c[0] / c[3]).round().clamp(0.0, 255.0) as u8, (c[1] / c[3]).round().clamp(0.0, 255.0) as u8, (c[2] / c[3]).round().clamp(0.0, 255.0) as u8, a as u8])
    }).collect()
}

/// What goes across an operation that builds a new mesh from old ones (a boolean, a cut, a repair): each new point takes the colour of the nearest
/// place on the old surfaces, mixed from that triangle's corners by where on it. `old` is each old mesh's points, triangles and colours (empty
/// colours are bare clay). Empty when none of them was painted; on every core, so a worker's job.
pub fn carry_nearest(old: &[(&[glam::Vec3], &[[u32; 3]], &[Rgba])], new: &[glam::Vec3]) -> Vec<Rgba> {
    use rayon::prelude::*;
    if old.iter().all(|o| o.2.is_empty()) || new.is_empty() {
        return Vec::new();
    }
    let trees: Vec<crate::bvh::Bvh> = old.iter().map(|o| crate::bvh::Bvh::build(o.0, o.1)).collect();
    new.par_iter()
        .map(|&p| {
            let mut best: Option<(usize, crate::bvh::Near)> = None;
            for (k, t) in trees.iter().enumerate() {
                let reach = best.map_or(f32::INFINITY, |b| b.1.dist2.sqrt());
                if let Some(n) = t.nearest(p, reach, |_| false)
                    && best.is_none_or(|b| n.dist2 < b.1.dist2)
                {
                    best = Some((k, n));
                }
            }
            let Some((k, n)) = best else { return BARE };
            let (pos, tris, cols) = old[k];
            if cols.is_empty() {
                return BARE;
            }
            let t = tris[n.tri as usize];
            let [a, b, c] = t.map(|v| pos[v as usize]);
            let w = barycentric(n.point, a, b, c);
            let ch = t.map(|v| cols.get(v as usize).copied().unwrap_or(BARE));
            blend(&[(ch[0], w[0]), (ch[1], w[1]), (ch[2], w[2])])
        })
        .collect()
}

/// Where `p` (on the triangle) is, as shares of its three corners.
fn barycentric(p: glam::Vec3, a: glam::Vec3, b: glam::Vec3, c: glam::Vec3) -> [f32; 3] {
    let (v0, v1, v2) = (b - a, c - a, p - a);
    let (d00, d01, d11, d20, d21) = (v0.dot(v0), v0.dot(v1), v1.dot(v1), v2.dot(v0), v2.dot(v1));
    let den = d00 * d11 - d01 * d01;
    if den.abs() < 1e-30 {
        return [1.0, 0.0, 0.0];
    }
    let v = ((d11 * d20 - d01 * d21) / den).clamp(0.0, 1.0);
    let w = ((d00 * d21 - d01 * d20) / den).clamp(0.0, 1.0 - v);
    [1.0 - v - w, v, w]
}

/// The colour of each point of a mesh made from another by picking which old point each new one is (`-` for a point made new, which takes `fill`).
pub fn pick(old: &[Rgba], from: impl Iterator<Item = Option<usize>>) -> Vec<Rgba> {
    if old.is_empty() {
        return Vec::new();
    }
    from.map(|o| o.and_then(|i| old.get(i).copied()).unwrap_or(BARE)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_painted_costs_nothing_and_reads_bare() {
        let c = Colour::default();
        assert!(c.is_empty());
        assert_eq!(c.get(7), BARE);
        assert_eq!(amount(BARE), 0);
    }

    #[test]
    fn a_soft_brush_still_gets_all_the_way_and_never_past() {
        let red = [200, 30, 10];
        let mut c = BARE;
        for _ in 0..400 {
            c = paint(c, red, 0.01);
        }
        assert_eq!(unpack(c), [200, 30, 10, 255]);
        // Over another colour: every channel goes there, step by step, and stops.
        let mut d = pack([10, 250, 128, 255]);
        let mut last = d;
        for _ in 0..600 {
            d = paint(d, red, 0.02);
            let (a, b) = (unpack(last), unpack(d));
            for k in 0..3 {
                assert!((b[k] as i32 - red[k] as i32).abs() <= (a[k] as i32 - red[k] as i32).abs(), "never moves away");
            }
            last = d;
        }
        assert_eq!(unpack(d), [200, 30, 10, 255]);
        // Bare clay takes the colour outright, so a light first dab is the colour, thin.
        let first = unpack(paint(BARE, red, 0.1));
        assert_eq!(&first[..3], &red);
        assert!(first[3] > 0 && first[3] < 60);
    }

    #[test]
    fn rubbing_thins_the_paint_back_to_bare_clay() {
        let mut c = pack([40, 80, 120, 255]);
        for _ in 0..300 {
            c = rub(c, 0.05);
        }
        assert_eq!(c, BARE);
    }

    #[test]
    fn the_glb_colour_comes_back_as_it_went() {
        for &c in &[pack([200, 30, 10, 255]), pack([12, 34, 56, 128]), pack([0, 0, 0, 40]), BARE, pack([255, 255, 255, 255])] {
            let g = to_glb(c).map(|x| x as f32 / 255.0);
            let back = unpack(from_glb(g));
            let want = unpack(c);
            if want[3] == 0 || want[..3] == [255, 255, 255] && want[3] == 255 {
                assert_eq!(from_glb(g), BARE);
                continue;
            }
            assert_eq!(back[3], want[3]);
            // The paint comes back within what the white over it rounded away (a thin coat holds fewer steps of colour).
            let slack = (255.0 / want[3] as f32).ceil() as i32;
            for k in 0..3 {
                assert!((back[k] as i32 - want[k] as i32).abs() <= slack, "{want:?} came back {back:?}");
            }
        }
        // A file's own colours with no amount (all full): a colour is paint, white is the clay.
        assert_eq!(unpack(from_glb([1.0, 0.0, 0.0, 1.0])), [255, 0, 0, 255]);
        assert_eq!(from_glb([1.0, 1.0, 1.0, 1.0]), BARE);
    }

    #[test]
    fn the_saved_layer_comes_back_exactly() {
        let v = vec![pack([1, 2, 3, 4]), BARE, pack([255, 0, 128, 255])];
        let back = from_floats(&to_floats(&v), 3).unwrap();
        assert_eq!(back, v);
        assert!(from_floats(&to_floats(&v), 4).is_none());
    }

    /// A sphere whose triangles on the +X side (their middle at x > 0) are set 2 and the rest set 1.
    fn two_sets() -> crate::mesh::SculptMesh {
        let mut m = crate::mesh::SculptMesh::icosphere(4, 1.0);
        let ids: Vec<u16> = m.tris.iter().map(|t| if t.iter().map(|&v| m.pos[v as usize].x).sum::<f32>() > 0.0 { 2 } else { 1 }).collect();
        m.set_face_sets(ids);
        m
    }

    #[test]
    fn a_fill_by_face_set_colours_exactly_the_points_of_that_set() {
        let mut m = two_sets();
        let mut d = crate::brush::Dirty::default();
        d.begin(m.pos.len());
        let on = set_points(&m, &[2]);
        let mut step = fill_reach(&mut m, &mut d, Some([10, 200, 30]), &Reach::Flags(&on), 1.0).unwrap();
        let in_two: Vec<bool> = (0..m.pos.len()).map(|v| m.tris_of(v as u32).iter().any(|&t| m.sets.id(t as usize) == 2)).collect();
        assert!(in_two.iter().any(|&b| b) && in_two.iter().any(|&b| !b));
        for v in 0..m.pos.len() {
            assert_eq!(m.colour.get(v), if in_two[v] { pack([10, 200, 30, 255]) } else { BARE }, "point {v}");
        }
        assert_eq!(step.verts.len(), in_two.iter().filter(|&&b| b).count());
        // The clay in set 1 away from the border is untouched, and the whole thing is one undo step.
        let deep = (0..m.pos.len()).find(|&v| m.pos[v].x < -0.8).unwrap();
        assert_eq!(m.colour.get(deep), BARE);
        step.swap(&mut m, &mut d);
        assert!(m.colour.is_empty() || m.colour.values().iter().all(|&c| c == BARE));
        // A list of sets is the points of either; set 0 is the clay in no set (none here).
        assert!(set_points(&m, &[0]).iter().all(|&b| !b));
        let both = set_points(&m, &[1, 2]);
        assert!(both.iter().all(|&b| b));
    }

    #[test]
    fn a_channel_write_moves_one_channel_and_leaves_the_other_two() {
        let mut m = crate::mesh::SculptMesh::icosphere(3, 1.0);
        let n = m.pos.len();
        let mut d = crate::brush::Dirty::default();
        d.begin(n);
        // Start from black, then write three masks, one a channel, each over the +X, +Y and +Z half.
        fill_reach(&mut m, &mut d, Some([0, 0, 0]), &Reach::All, 1.0).unwrap();
        let half = |axis: usize| -> Vec<f32> { m.pos.iter().map(|p| if p[axis] > 0.0 { 1.0 } else { 0.0 }).collect() };
        let (hx, hy, hz) = (half(0), half(1), half(2));
        fill_channel(&mut m, &mut d, 0, &Level::Constant(1.0), &Reach::Weights(&hx), 1.0).unwrap();
        fill_channel(&mut m, &mut d, 1, &Level::Constant(0.5), &Reach::Weights(&hy), 1.0).unwrap();
        let mut last = fill_channel(&mut m, &mut d, 2, &Level::Constant(1.0), &Reach::Weights(&hz), 1.0).unwrap();
        for (v, p) in m.pos.iter().enumerate() {
            // 0.5 in the file's linear `COLOR_0` is the sRGB byte 188.
            let want = [if p.x > 0.0 { 255 } else { 0 }, if p.y > 0.0 { 188 } else { 0 }, if p.z > 0.0 { 255 } else { 0 }, 255];
            assert_eq!(unpack(m.colour.get(v)), want, "point {v}");
        }
        // One undo step takes only the last channel back.
        last.swap(&mut m, &mut d);
        for (v, p) in m.pos.iter().enumerate() {
            assert_eq!(unpack(m.colour.get(v))[2], 0);
            assert_eq!(unpack(m.colour.get(v))[0], if p.x > 0.0 { 255 } else { 0 });
        }
        // A share of the way, by the weight times the strength; a point nothing changes in is left out of the step.
        let half_way = fill_channel(&mut m, &mut d, 2, &Level::Constant(1.0), &Reach::Weights(&vec![0.5; n]), 0.5).unwrap();
        assert_eq!(half_way.verts.len(), n);
        // A quarter of the way in linear (0.25), the sRGB byte 137.
        assert!((0..n).all(|v| unpack(m.colour.get(v))[2] == 137));
        assert!(fill_channel(&mut m, &mut d, 0, &Level::Constant(0.0), &Reach::Weights(&vec![0.0; n]), 1.0).is_none());
        // A field gives each point its own number, and a bare point reads white (the file's view), so writing 1 into red changes nothing there.
        let mut b = crate::mesh::SculptMesh::icosphere(3, 1.0);
        let field: Vec<f32> = b.pos.iter().map(|p| p.x.abs()).collect();
        assert!(fill_channel(&mut b, &mut d, 0, &Level::Constant(1.0), &Reach::All, 1.0).is_none());
        let mut st = fill_channel(&mut b, &mut d, 0, &Level::Field(&field), &Reach::All, 1.0).unwrap();
        for (v, p) in b.pos.iter().enumerate() {
            let c = unpack(b.colour.get(v));
            assert_eq!([c[0], c[1], c[2]], [(linear_to_srgb(p.x.abs()) * 255.0).round() as u8, 255, 255]);
            // What the export writes is the number asked for, to within a byte's step.
            assert!((srgb_to_linear(c[0] as f32 / 255.0) - p.x.abs()).abs() < 0.005, "point {v}: {} for {}", c[0], p.x.abs());
        }
        st.swap(&mut b, &mut d);
        assert!(b.colour.is_empty() || b.colour.values().iter().all(|&c| c == BARE));
    }

    #[test]
    fn a_fill_by_mask_is_weighted_by_it_or_by_what_is_not_masked() {
        let mut m = crate::mesh::SculptMesh::icosphere(4, 1.0);
        m.mask.install(m.pos.iter().map(|p| if p.x > 0.0 { 0.5 } else { 0.0 }).collect());
        let mut d = crate::brush::Dirty::default();
        d.begin(m.pos.len());
        // Where the mask is, by how much: half way from bare clay is the colour outright and half the paint.
        let step = fill_reach(&mut m, &mut d, Some([100, 100, 100]), &Reach::Masked, 1.0).unwrap();
        for (v, p) in m.pos.iter().enumerate() {
            let c = unpack(m.colour.get(v));
            if p.x > 0.0 {
                assert_eq!(c, [100, 100, 100, 128]);
            } else {
                assert_eq!(m.colour.get(v), BARE);
            }
        }
        let mut step = step;
        step.swap(&mut m, &mut d);
        // Outside it is the window's Fill: the free clay, which is all the unmasked and half the masked.
        fill_reach(&mut m, &mut d, Some([100, 100, 100]), &Reach::Free, 1.0).unwrap();
        for (v, p) in m.pos.iter().enumerate() {
            assert_eq!(unpack(m.colour.get(v)), if p.x > 0.0 { [100, 100, 100, 128] } else { [100, 100, 100, 255] });
        }
        // The window's Fill is `fill`, the same.
        let mut w = crate::mesh::SculptMesh::icosphere(4, 1.0);
        w.mask.install(m.mask.values().to_vec());
        fill(&mut w, &mut d, Some([100, 100, 100])).unwrap();
        assert_eq!(w.colour.values(), m.colour.values());
    }

    #[test]
    fn a_fill_with_a_strength_goes_that_far_over_what_is_there() {
        let mut m = crate::mesh::SculptMesh::icosphere(3, 1.0);
        let mut d = crate::brush::Dirty::default();
        d.begin(m.pos.len());
        fill_reach(&mut m, &mut d, Some([0, 0, 0]), &Reach::All, 1.0).unwrap();
        fill_reach(&mut m, &mut d, Some([200, 100, 0]), &Reach::All, 0.5).unwrap();
        assert!(m.colour.values().iter().all(|&c| unpack(c) == [100, 50, 0, 255]), "half way from black to the colour");
        // Bare clay takes the colour itself and a share of the paint, as one dab of the brush does.
        let mut b = crate::mesh::SculptMesh::icosphere(3, 1.0);
        fill_reach(&mut b, &mut d, Some([200, 100, 0]), &Reach::All, 0.25).unwrap();
        assert!(b.colour.values().iter().all(|&c| unpack(c) == [200, 100, 0, 64]));
        // A strength of 0 changes nothing.
        let mut z = crate::mesh::SculptMesh::icosphere(3, 1.0);
        assert!(fill_reach(&mut z, &mut d, Some([1, 2, 3]), &Reach::All, 0.0).is_none());
    }

    #[test]
    fn mixing_two_points_gives_their_mean() {
        let mut c = Colour::default();
        c.ensure(3);
        c.set(0, pack([0, 100, 200, 255]));
        c.set(1, pack([100, 101, 0, 0]));
        c.mix(2, 0, 1);
        // Half the paint, all of it the painted point's colour: the other point has none, so its colour counts for nothing.
        assert_eq!(unpack(c.get(2)), [0, 100, 200, 128]);
        c.set(1, pack([100, 0, 0, 255]));
        c.mix(2, 0, 1);
        assert_eq!(unpack(c.get(2)), [50, 50, 100, 255]);
    }
}
