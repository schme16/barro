//! Quad retopology: the model remade as a game-ready low-poly mesh of clean quads, from its own surface. GPU-free, and run on a worker.
//!
//! Barro is triangles throughout (pages, picking, Loop levels), so the result is a triangle mesh whose quads are **kept as pairs**: each quad
//! is two triangles sharing a diagonal, and [`Quadded::pair`] says which triangle is whose other half. A quad export or a wireframe reads the
//! quads back with [`Quadded::quads`] and [`Quadded::loose`] (the triangles that found no partner, at the poles and defects every quad mesh
//! of a closed surface has). [`quad_copy`] is the same on a copy of the points and triangles alone, for the game export to call.
//!
//! The way there is the field-aligned remeshing of Instant Meshes (Jakob et al. 2015), with a simpler extraction:
//!
//! 1. **Fields** (`retopofield.rs`). A direction field that counts only modulo a quarter turn, and a field of lattice positions a quad's width
//!    apart, are smoothed over the model on a hierarchy. Feature lines (the borders of face sets, a hole's rim, creases) are held to: the
//!    lattice has a row on each, so an edge loop follows it. Where the surface bends more one way than the other the direction leans along it.
//! 2. **Sites.** Every point votes for the lattice node nearest it; points that agree are one site, and the sites are where the new points go.
//! 3. **Cells.** Each of the model's points is given to the site nearest it (grown outwards, so every cell is one lump), and any stretch no site
//!    reached gets one more. The cells touch like a Voronoi diagram, so the triangle between three sites that meet is a triangle of the new mesh
//!    (the Delaunay dual), wound as the model is. A square lattice makes cells that meet four at a time, which this turns into two triangles.
//!    Where cells touch twice or wrap round, the dual isn't a clean surface; it is mended (a repeated triangle dropped, a hole capped, a point
//!    that two fans meet at split) until every edge has two sides.
//! 4. **Quads.** The triangles that make the squarest quad with a neighbour are paired, best first. A regular patch of lattice pairs off
//!    completely; what is left is the triangles round the defects, as the field turns a quarter round a point.
//! 5. **Settling.** The points move to the mean of their neighbours (not across a quad's diagonal) and back onto the model's surface. Points on
//!    a feature line stay on it, so a face set's border is an edge loop of the new mesh.
//!
//! Each new triangle's face set is voted by its points (those on a border are on both sides), so a border is a loop of edges and not a ragged
//! line; hidden bits go by the model's triangle nearest each, and the mask and colour by where each point sits on the old surface.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

use glam::Vec3;
use rayon::prelude::*;

use crate::bvh::Bvh;
use crate::mesh::{is_blank, paged_order};
use crate::remesh::{Carry, Ctl, Stop};
use crate::retopofield::{self as field, FREE, LINE, Level, NONE, POINT};

/// A quad is only made of two triangles whose corners are within this many degrees of square.
const SQUARE_WITHIN: f32 = 42.0;
/// A quad is made of triangles that can't make a better one when its corners are within this many degrees of square.
const SQUARE_AT_WORST: f32 = 62.0;
/// Two triangles that make a quad lean no further apart than this (the cosine of the angle between their normals).
const QUAD_FLAT: f32 = 0.6;
/// A feature line turning by more than this many degrees at a point has a corner there.
const CORNER_DEG: f32 = 50.0;
/// A corner is looked for on the line smoothed over this many lattice steps (more than a line is smoothed for, so a border that wanders is not taken for a corner).
const CORNER_BLUR: f32 = 1.6;
/// A closed feature line (a pupil, an eye's iris) is held to at least this many nodes, so a small one still comes out a ring of edges however few lattice steps round it.
const MIN_RING: usize = 8;
/// A closed feature line shorter than this many lattice steps is let go of (it is too small for a quad to follow).
const MIN_LOOP: f32 = 2.0;
/// A feature line is resampled this many times a lattice step before it is smoothed.
const LINE_SAMPLES: f32 = 10.0;
/// How much the curvature prior counts: nothing until the surface's two principal curvatures differ by this much (in lattice steps), then this much more for each step more, never above `CURVE_MOST`.
const CURVE_FROM: f32 = 0.4;
const CURVE_GAIN: f32 = 0.8;
const CURVE_MOST: f32 = 0.3;
/// How many rounds of settling the points get at the end, and how many times they are settled, flipped and paired again before that.
const SETTLE_ROUNDS: usize = 4;
const CYCLES: usize = 3;
/// A model keeps at least this many triangles for each quad asked for (a quad is made out of a handful of the model's points).
const TRIS_PER_QUAD: usize = 3;

#[derive(Clone, Debug)]
pub struct Options {
    /// How many quads to end with (about: the lattice lands near it, not on it).
    pub target: usize,
    /// How much finer than the rest each face set is wanted, by set number: 2 is twice as many quads across (four times as many quads).
    pub density: Vec<(u16, f32)>,
    /// How much finer under the mask: 1 is no difference, 2 is twice as many quads across where it is full.
    pub mask_density: f32,
    /// Edge loops follow the borders of face sets (and of what's hidden).
    pub follow_sets: bool,
    /// Edge loops follow folds sharper than `crease_deg`.
    pub follow_creases: bool,
    pub crease_deg: f32,
    /// Lean the quads along the way the surface bends most.
    pub curvature: bool,
    /// Guide lines drawn on the model (`lines.rs`), as polylines in space: each is laid on this mesh as a path of its edges and held to like a
    /// face set's border, so a loop runs along it. A stretch of one further than a couple of edges from the surface is left out.
    pub guides: Vec<Vec<Vec3>>,
}

impl Default for Options {
    fn default() -> Options {
        Options { target: 2000, density: Vec::new(), mask_density: 1.0, follow_sets: true, follow_creases: true, crease_deg: 45.0, curvature: true, guides: Vec::new() }
    }
}

/// What goes in. `mask`, `hidden` and `sets` are empty when the model has none; triangles with a corner twice (the free slots dynamic
/// topology leaves) are skipped.
pub struct Input<'a> {
    pub pos: &'a [Vec3],
    pub tris: &'a [[u32; 3]],
    pub mask: &'a [f32],
    pub hidden: &'a [u64],
    pub sets: &'a [u16],
}

/// How it came out, for the line the window says and for the tests.
#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)] // the tests read all of it; the window says a few
pub struct Stats {
    /// Quads (pairs of triangles), and triangles with no partner.
    pub quads: usize,
    pub loose: usize,
    /// The edge length the lattice was cut at.
    pub edge: f32,
    /// Sites the lattice gave, and how many more the stretches it missed needed.
    pub sites: usize,
    pub added: usize,
    /// Holes in the first dual that were capped, triangles dropped to make it a surface, and points split because two fans met at them.
    pub capped: usize,
    pub dropped: usize,
    pub split: usize,
    /// Edges that still have one side only (an open model's rim is not counted).
    pub open_edges: usize,
}

/// A model remade as quads.
pub struct Quadded {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    /// For each triangle, the triangle that is the other half of its quad, or `NONE` when it stands alone.
    pub pair: Vec<u32>,
    /// For each new point, where it stands on the old surface (for the mask and colour).
    pub source: Vec<Carry>,
    /// For each new triangle, the old triangle nearest it (for hidden bits).
    pub tri_from: Vec<u32>,
    /// For each new triangle, its face set, or empty when the model had none.
    pub sets: Vec<u16>,
    /// The triangles the model had to begin with (blank slots not counted).
    pub from_tris: usize,
    pub stats: Stats,
}

pub const UNPAIRED: u32 = NONE;

#[allow(dead_code)] // a quad export or a wireframe reads these (task 153's pairing, and the tests)
impl Quadded {
    /// The quads, each as four points in order round it (wound as the triangles are).
    pub fn quads(&self) -> Vec<[u32; 4]> {
        quads_of(&self.tris, &self.pair)
    }

    /// The triangles that stand alone.
    pub fn loose(&self) -> Vec<[u32; 3]> {
        self.tris.iter().zip(&self.pair).filter(|(_, p)| **p == UNPAIRED).map(|(t, _)| *t).collect()
    }

    /// The share of the faces (counting a quad as two triangles' worth of area) that are quads, 0 to 1.
    pub fn quad_share(&self) -> f32 {
        if self.tris.is_empty() { 0.0 } else { self.pair.iter().filter(|&&p| p != UNPAIRED).count() as f32 / self.tris.len() as f32 }
    }
}

/// The quads a pairing of triangles makes, each as four points in order round it (a quad of triangles `t` and `pair[t]`, from the lower
/// numbered one).
pub fn quads_of(tris: &[[u32; 3]], pair: &[u32]) -> Vec<[u32; 4]> {
    let mut out = Vec::new();
    for (t, &u) in pair.iter().enumerate() {
        if u == UNPAIRED || (u as usize) < t {
            continue;
        }
        let a = tris[t];
        let b = tris[u as usize];
        // The shared edge runs x to y in `a` and y to x in `b`; the quad goes x, b's third, y, a's third.
        for k in 0..3 {
            let (x, y) = (a[k], a[(k + 1) % 3]);
            if let Some(m) = (0..3).find(|&m| b[m] == y && b[(m + 1) % 3] == x) {
                out.push([x, b[(m + 2) % 3], y, a[(k + 2) % 3]]);
                break;
            }
        }
    }
    out
}

/// The quads of a pairing of triangles, each as a fan of two triangles from its first point: a quad `[a, b, c, d]` read as the triangles `abc` and `acd` is the
/// pair's own two (the lower numbered one first, wound as it is), so a file's quad reads back as the triangles it came from. [`quads_of`]'s order starts
/// at the other end of the diagonal.
pub fn fan_quads(tris: &[[u32; 3]], pair: &[u32]) -> Vec<[u32; 4]> {
    quads_of(tris, pair).into_iter().map(|q| [q[2], q[3], q[0], q[1]]).collect()
}

/// The order to write triangles in so that the two halves of each quad are next to each other (a pair stands where its lower triangle did, the rest as they
/// were), for a file with no quads in it (a `.glb`): a reader that wants them back finds each pair in two neighbouring triangles. A pairing of the wrong length
/// leaves the order as it is.
pub fn paired_order(pair: &[u32], tris: usize) -> Vec<u32> {
    if pair.len() != tris {
        return (0..tris as u32).collect();
    }
    let mut out = Vec::with_capacity(tris);
    for t in 0..tris {
        let u = pair[t];
        if u == UNPAIRED {
            out.push(t as u32);
        } else if (u as usize) > t {
            out.extend([t as u32, u]);
        }
    }
    out
}

/// Whether `pair` is a pairing of `tris`: one entry for each triangle, each pair mutual, and the two triangles of a pair sharing an edge (run opposite ways, as the
/// two halves of a quad of a surface do).
pub fn is_pairing(tris: &[[u32; 3]], pair: &[u32]) -> bool {
    if pair.len() != tris.len() {
        return false;
    }
    pair.iter().enumerate().all(|(t, &u)| {
        if u == UNPAIRED {
            return true;
        }
        let u = u as usize;
        if u >= tris.len() || u == t || pair[u] != t as u32 || is_blank(tris[t]) || is_blank(tris[u]) {
            return false;
        }
        let (a, b) = (tris[t], tris[u]);
        (0..3).any(|k| (0..3).any(|m| b[m] == a[(k + 1) % 3] && b[(m + 1) % 3] == a[k]))
    })
}

/// A pairing of a model's triangles, kept with the model (`SculptMesh::quads`) for as long as it has the triangles the pairing is of: a stroke only moves
/// points, so it lasts through sculpting; a step that changes the triangles (dynamic topology, a remesh, an undo past it) leaves it behind, which
/// [`Quads::holds`] says. It is saved in the project (`qpar`, see `io/barro.rs`), drawn as quads by the wireframe and written as quads to an `.obj`.
#[derive(Clone)]
pub struct Quads {
    tris: Arc<Vec<[u32; 3]>>,
    /// For each triangle, the triangle that is the other half of its quad, or [`UNPAIRED`].
    pub pair: Arc<Vec<u32>>,
}

impl Quads {
    /// A pairing of these triangles, if it is one (see [`is_pairing`]) and has a pair in it.
    pub fn new(tris: Arc<Vec<[u32; 3]>>, pair: Arc<Vec<u32>>) -> Option<Quads> {
        (is_pairing(&tris, &pair) && pair.iter().any(|&p| p != UNPAIRED)).then_some(Quads { tris, pair })
    }

    /// Whether the model's triangles are the ones this is a pairing of (the same list, or the same triangles after a step that copied them).
    pub fn holds(&self, tris: &Arc<Vec<[u32; 3]>>) -> bool {
        Arc::ptr_eq(&self.tris, tris) || *self.tris == **tris
    }

    /// The same pairing, now of this list of triangles (which `holds` said are the same), so the next check is a pointer's.
    pub fn follow(&mut self, tris: &Arc<Vec<[u32; 3]>>) {
        self.tris = tris.clone();
    }

    /// How many quads there are.
    #[allow(dead_code)] // for the tests, and a readout
    pub fn count(&self) -> usize {
        self.pair.iter().filter(|&&p| p != UNPAIRED).count() / 2
    }
}

/// What the wireframe's shader reads for each triangle of the card's list: bit `c` is set when the edge opposite corner `c` (the one between the other two) is
/// the shared diagonal of a quad, which the wireframe leaves out so a quad shows as a quad. A pair shows its diagonal once either half is hidden (the
/// edge is a rim then). The card's list is either slot for slot (`packed` false: every triangle, a hidden one blank) or packed to the shown ones. One word
/// more than the triangles at the end, so a list is never one word long (the shader reads a single word as "no quads here").
pub fn diagonal_flags(tris: &[[u32; 3]], pair: &[u32], hidden: &dyn Fn(usize) -> bool, packed: bool) -> Vec<u32> {
    let mut out = Vec::with_capacity(tris.len() + 1);
    for (t, tri) in tris.iter().enumerate() {
        let gone = hidden(t);
        if gone && packed {
            continue;
        }
        let mut bits = 0u32;
        let u = pair.get(t).copied().unwrap_or(UNPAIRED);
        if !gone && u != UNPAIRED && !hidden(u as usize) {
            let other = tris[u as usize];
            // The shared edge runs x to y here and y to x in the other half; it is opposite the corner after y.
            for k in 0..3 {
                let (x, y) = (tri[k], tri[(k + 1) % 3]);
                if (0..3).any(|m| other[m] == y && other[(m + 1) % 3] == x) {
                    bits = 1 << ((k + 2) % 3);
                    break;
                }
            }
        }
        out.push(bits);
    }
    out.push(0);
    out
}

/// The most quads a model of `tris` triangles can be asked for.
pub fn most_quads(tris: usize) -> usize {
    (tris / TRIS_PER_QUAD).max(1)
}

/// A quad mesh of a copy of a model's points and triangles, for what wants one and has no business with the scene (the game export): the points,
/// the triangles, and for each triangle the one it is paired with (or [`UNPAIRED`]). The model itself is untouched.
#[allow(dead_code)] // the game export (task 153) calls this; it's tested here ahead of it
pub fn quad_copy(pos: &[Vec3], tris: &[[u32; 3]], target: usize, ctl: &Ctl) -> Result<(Vec<Vec3>, Vec<[u32; 3]>, Vec<u32>), Stop> {
    let out = quadrangulate(&Input { pos, tris, mask: &[], hidden: &[], sets: &[] }, &Options { target, ..Default::default() }, ctl)?;
    Ok((out.pos, out.tris, out.pair))
}

/// The game export's low from a quad retopology (`baking::LowMaker`): for each object, a mesh of about `quads` quads, with the face sets it was given
/// (so the export's parts and seams follow the borders the loops follow). It gives triangles, as the export wants; the quads are the pairs
/// [`quadrangulate`] and [`quad_copy`] record, which the low carries (`baking::Piece::pair`) so the export writes each quad's two triangles next to each other.
pub struct QuadLow {
    pub quads: usize,
    pub options: Options,
    /// A count of quads for the objects named (any case), in place of `quads`.
    pub budgets: Vec<(String, usize)>,
}

impl QuadLow {
    pub fn new(quads: usize) -> QuadLow {
        QuadLow { quads, options: Options::default(), budgets: Vec::new() }
    }
}

impl crate::baking::LowMaker for QuadLow {
    fn name(&self) -> String {
        format!("Quad retopology to {} quads", self.quads)
    }

    fn make(&self, high: &crate::baking::Piece, ctl: &Ctl) -> Result<crate::baking::Piece, Stop> {
        self.make_with(self.quads, high, ctl)
    }

    fn make_named(&self, name: &str, high: &crate::baking::Piece, ctl: &Ctl) -> Result<crate::baking::Piece, Stop> {
        let quads = self.budgets.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or(self.quads, |b| b.1);
        self.make_with(quads, high, ctl)
    }
}

impl QuadLow {
    fn make_with(&self, quads: usize, high: &crate::baking::Piece, ctl: &Ctl) -> Result<crate::baking::Piece, Stop> {
        let sets = if high.sets.len() == high.tris.len() { &high.sets[..] } else { &[] };
        let out = quadrangulate(&Input { pos: &high.pos, tris: &high.tris, mask: &[], hidden: &[], sets }, &Options { target: quads, ..self.options.clone() }, ctl)?;
        // No colour: the export takes it from the nearest place on the high.
        Ok(crate::baking::Piece { pos: out.pos, tris: out.tris, sets: out.sets, colour: Vec::new(), pair: out.pair })
    }
}

// ---------------------------------------------------------------------------------------------
// The model as the fields want it

struct Work {
    pos: Vec<Vec3>,
    tris: Vec<[u32; 3]>,
    /// Each triangle's number in the input.
    orig: Vec<u32>,
    /// Each point's number in the input.
    vorig: Vec<u32>,
}

fn compact(input: &Input) -> Work {
    let live: Vec<u32> = (0..input.tris.len() as u32).filter(|&t| !is_blank(input.tris[t as usize])).collect();
    let mut remap = vec![NONE; input.pos.len()];
    let mut vorig = Vec::new();
    let mut tris = Vec::with_capacity(live.len());
    for &t in &live {
        let mut tri = input.tris[t as usize];
        for v in &mut tri {
            if remap[*v as usize] == NONE {
                remap[*v as usize] = vorig.len() as u32;
                vorig.push(*v);
            }
            *v = remap[*v as usize];
        }
        tris.push(tri);
    }
    let pos = vorig.iter().map(|&v| input.pos[v as usize]).collect();
    Work { pos, tris, orig: live, vorig }
}

/// A compressed list of lists: `list(i)` is `items[start[i]..start[i + 1]]`.
struct Rows {
    start: Vec<u32>,
    items: Vec<u32>,
}

impl Rows {
    fn of(n: usize, pairs: &[(u32, u32)]) -> Rows {
        let mut start = vec![0u32; n + 1];
        for &(a, _) in pairs {
            start[a as usize + 1] += 1;
        }
        for i in 0..n {
            start[i + 1] += start[i];
        }
        let mut fill = start.clone();
        let mut items = vec![0u32; pairs.len()];
        for &(a, b) in pairs {
            items[fill[a as usize] as usize] = b;
            fill[a as usize] += 1;
        }
        Rows { start, items }
    }

    fn list(&self, i: usize) -> &[u32] {
        &self.items[self.start[i] as usize..self.start[i + 1] as usize]
    }
}

/// What the model's edges are: every edge once, and the ones a loop should follow.
struct Edges {
    all: Vec<(u32, u32)>,
    feature: Vec<(u32, u32)>,
    /// For an edge between two face sets, keyed by its two points (lower first): the set of the triangle that runs from the lower to the higher (on its left), and the other.
    sides: HashMap<(u32, u32), (u16, u16)>,
    /// The edges of the model's own rim (and any edge three triangles or more share): these are held to exactly, where a border between face sets is smoothed.
    open: HashSet<(u32, u32)>,
}

fn classify(w: &Work, nrm: &[Vec3], input: &Input, opts: &Options) -> Edges {
    let mut keyed: Vec<(u64, u32)> = Vec::with_capacity(w.tris.len() * 3);
    for (t, tri) in w.tris.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (tri[k].min(tri[(k + 1) % 3]), tri[k].max(tri[(k + 1) % 3]));
            keyed.push(((a as u64) << 32 | b as u64, t as u32));
        }
    }
    keyed.par_sort_unstable();
    let cos = opts.crease_deg.to_radians().cos();
    let set = |t: u32| if input.sets.is_empty() { 0 } else { input.sets[w.orig[t as usize] as usize] };
    let hid = |t: u32| !input.hidden.is_empty() && input.hidden.get(w.orig[t as usize] as usize / 64).is_some_and(|b| b >> (w.orig[t as usize] % 64) & 1 == 1);
    let (mut all, mut feature) = (Vec::new(), Vec::new());
    let mut sides: HashMap<(u32, u32), (u16, u16)> = HashMap::new();
    let mut open: HashSet<(u32, u32)> = HashSet::new();
    let mut at = 0;
    while at < keyed.len() {
        let key = keyed[at].0;
        let from = at;
        while at < keyed.len() && keyed[at].0 == key {
            at += 1;
        }
        let e = ((key >> 32) as u32, (key & 0xFFFF_FFFF) as u32);
        all.push(e);
        let sharp = match at - from {
            2 => {
                let (mut t0, mut t1) = (keyed[from].1, keyed[from + 1].1);
                if !input.sets.is_empty() && set(t0) != set(t1) {
                    // `t0` is made the triangle that has the edge running from the lower point to the higher.
                    let runs = w.tris[t0 as usize].iter().zip(w.tris[t0 as usize].iter().cycle().skip(1)).any(|(&p, &q)| (p, q) == e);
                    if !runs {
                        std::mem::swap(&mut t0, &mut t1);
                    }
                    sides.insert(e, (set(t0), set(t1)));
                }
                (opts.follow_sets && (set(t0) != set(t1) || hid(t0) != hid(t1))) || (opts.follow_creases && nrm[t0 as usize].dot(nrm[t1 as usize]) < cos)
            }
            _ => {
                open.insert(e);
                true
            }
        };
        if sharp {
            feature.push(e);
        }
    }
    Edges { all, feature, sides, open }
}

/// The points of the model with the fields' constraints (`Level` 0 without the fields).
struct Prepared {
    l0: Level,
    /// Each point sits on a feature line.
    on_line: Vec<bool>,
    /// The feature edges of each point.
    feat: Rows,
    edge: f32,
    /// The evenly spaced nodes along every feature line, and the lattice step there.
    chain_nodes: Vec<(Vec3, f32)>,
    /// The line that parts face sets, point by point, and which set is on which side.
    rails: Vec<Rail>,
}

/// A point on the smoothed line along a border between face sets, and which set lies on each side of it.
struct Rail {
    p: Vec3,
    /// Along the surface, at right angles to the line, towards `left`.
    side: Vec3,
    left: u16,
    right: u16,
}

fn prepare(w: &Work, input: &Input, opts: &Options) -> Prepared {
    let nv = w.pos.len();
    let nt = w.tris.len();
    // Normals and areas.
    let mut n = vec![Vec3::ZERO; nv];
    let mut area = vec![0.0f32; nv];
    let mut tri_nrm = Vec::with_capacity(nt);
    for tri in &w.tris {
        let [a, b, c] = tri.map(|v| w.pos[v as usize]);
        let cr = (b - a).cross(c - a);
        let ar = cr.length() * 0.5;
        tri_nrm.push(cr.normalize_or_zero());
        for &v in tri {
            n[v as usize] += cr;
            area[v as usize] += ar / 3.0;
        }
    }
    let n: Vec<Vec3> = n.iter().map(|v| v.try_normalize().unwrap_or(Vec3::Z)).collect();
    let mut edges = classify(w, &tri_nrm, input, opts);
    // The guide lines drawn on the model are feature lines too.
    if !opts.guides.is_empty() {
        let net = crate::lines::Plain::of(&w.pos, &w.tris);
        let paths: Vec<Vec<u32>> = opts.guides.iter().flat_map(|g| crate::lines::snap(&net, g, net.edge * 0.5, net.edge * crate::lines::REACH_EDGES)).collect();
        let have: HashSet<(u32, u32)> = edges.feature.iter().copied().collect();
        let mut more: Vec<(u32, u32)> = crate::lines::edges_of(paths.iter().map(|p| &p[..])).into_iter().filter(|e| !have.contains(e)).collect();
        more.sort_unstable();
        edges.feature.extend(more);
    }
    // Links, both ways.
    let both: Vec<(u32, u32)> = edges.all.iter().flat_map(|&(a, b)| [(a, b), (b, a)]).collect();
    let links = Rows::of(nv, &both);
    let fboth: Vec<(u32, u32)> = edges.feature.iter().flat_map(|&(a, b)| [(a, b), (b, a)]).collect();
    let feat = Rows::of(nv, &fboth);
    // How much finer each point is wanted (by the set its triangles are in, and the mask), and the edge length that makes the target.
    let mut dens = vec![1.0f32; nv];
    if !opts.density.is_empty() && !input.sets.is_empty() {
        let by = |s: u16| opts.density.iter().find(|(id, _)| *id == s).map_or(1.0, |(_, d)| d.clamp(0.1, 10.0));
        dens.iter_mut().for_each(|d| *d = 0.0);
        for (t, tri) in w.tris.iter().enumerate() {
            let d = by(input.sets[w.orig[t] as usize]);
            for &v in tri {
                dens[v as usize] = dens[v as usize].max(d);
            }
        }
        dens.iter_mut().for_each(|d| if *d == 0.0 { *d = 1.0 });
    }
    if opts.mask_density != 1.0 && !input.mask.is_empty() {
        for (v, d) in dens.iter_mut().enumerate() {
            *d *= 1.0 + (opts.mask_density.clamp(0.1, 10.0) - 1.0) * input.mask[w.vorig[v] as usize].clamp(0.0, 1.0);
        }
    }
    let weighted: f64 = w.tris.iter().map(|t| {
        let [a, b, c] = t.map(|v| w.pos[v as usize]);
        let d = (dens[t[0] as usize] + dens[t[1] as usize] + dens[t[2] as usize]) / 3.0;
        ((b - a).cross(c - a).length() * 0.5 * d * d) as f64
    }).sum();
    let edge = ((weighted / opts.target.max(1) as f64).sqrt() as f32).max(1e-9);
    let scale: Vec<f32> = dens.iter().map(|d| edge / d).collect();
    let mut l0 = Level { p: w.pos.clone(), n, area, scale, start: links.start.clone(), nbr: links.items.clone(), w: vec![1.0; links.items.len()], hard: vec![Vec3::ZERO; nv], soft: vec![Vec3::ZERO; nv], kind: vec![FREE; nv], cp: w.pos.clone(), cd: vec![Vec3::ZERO; nv], cw: vec![0.0; nv], parent: Vec::new(), o: Vec::new(), q: Vec::new() };
    // Feature lines: the direction runs along, the lattice has a row on it; a corner has a node on it.
    let mut on_line = vec![false; nv];
    for v in 0..nv {
        let fs = feat.list(v);
        if fs.is_empty() {
            continue;
        }
        on_line[v] = true;
        let (p, nv_) = (l0.p[v], l0.n[v]);
        let tangent = |d: Vec3| (d - nv_ * nv_.dot(d)).normalize_or_zero();
        let (dir, corner) = match fs.len() {
            2 => {
                let u = (p - l0.p[fs[0] as usize]).normalize_or_zero();
                let o = (l0.p[fs[1] as usize] - p).normalize_or_zero();
                (u + o, false)
            }
            _ => ((l0.p[fs[0] as usize] - p).normalize_or_zero(), true),
        };
        let t = tangent(dir);
        l0.hard[v] = t;
        l0.kind[v] = if corner { POINT } else if t != Vec3::ZERO { LINE } else { FREE };
        l0.cw[v] = 1.0;
        l0.cd[v] = t;
        if t == Vec3::ZERO && !corner {
            l0.cw[v] = 0.0;
        }
    }
    let (chain_nodes, rails) = space_chains(&mut l0, &feat, &edges.sides, &edges.open);
    // The principal curvature, leant along where the surface bends one way more than the other.
    if opts.curvature {
        let soft: Vec<Vec3> = (0..nv).into_par_iter().map(|v| if feat.list(v).is_empty() { curvature_prior(&l0, &links, v, edge) } else { Vec3::ZERO }).collect();
        l0.soft = soft;
    }
    Prepared { l0, on_line, feat, edge, chain_nodes, rails }
}

/// Walks each feature line from corner to corner (or once round, for a loop) and gives its points to evenly spaced lattice nodes: the line is cut
/// into as many equal parts as are nearest a lattice step, and every point of it is held to the node it is nearest. So the rows along a feature
/// line are evenly spaced and a corner always has a node, and the lattice beside the line lines up with them.
fn space_chains(l: &mut Level, feat: &Rows, sides: &HashMap<(u32, u32), (u16, u16)>, open: &HashSet<(u32, u32)>) -> (Vec<(Vec3, f32)>, Vec<Rail>) {
    let n = l.len();
    let mut nodes: Vec<(Vec3, f32)> = Vec::new();
    let mut rails: Vec<Rail> = Vec::new();
    let mut seen: HashSet<(u32, u32)> = HashSet::new();
    let is_end = |_: &Level, v: usize| feat.list(v).len() != 2;
    let mut chains: Vec<Vec<u32>> = Vec::new();
    let walk = |l: &Level, from: usize, first: u32, seen: &mut HashSet<(u32, u32)>| -> Vec<u32> {
        let mut chain = vec![from as u32, first];
        seen.insert((from.min(first as usize) as u32, from.max(first as usize) as u32));
        loop {
            let cur = *chain.last().unwrap() as usize;
            if is_end(l, cur) || cur == from {
                break;
            }
            let prev = chain[chain.len() - 2];
            let Some(&next) = feat.list(cur).iter().find(|&&u| u != prev) else { break };
            seen.insert((cur.min(next as usize) as u32, cur.max(next as usize) as u32));
            chain.push(next);
        }
        chain
    };
    for v in 0..n {
        if feat.list(v).is_empty() || !is_end(l, v) {
            continue;
        }
        for &u in feat.list(v) {
            if !seen.contains(&(v.min(u as usize) as u32, v.max(u as usize) as u32)) {
                chains.push(walk(l, v, u, &mut seen));
            }
        }
    }
    // What's left is loops of plain line points.
    for v in 0..n {
        if feat.list(v).len() != 2 {
            continue;
        }
        for &u in feat.list(v) {
            if !seen.contains(&(v.min(u as usize) as u32, v.max(u as usize) as u32)) {
                chains.push(walk(l, v, u, &mut seen));
            }
        }
    }
    let mut pieces: Vec<Vec<u32>> = Vec::new();
    for chain in chains {
        split_at_corners(l, chain, open, &mut pieces);
    }
    // A closed line with fewer than a ring's steps round it (a small pupil) makes the lattice finer round it, so the ring has its edges and the quads beside it
    // are the size of its own: the rows at the line's own step, falling back to the model's over two of the model's steps.
    for chain in &pieces {
        if chain.first() != chain.last() {
            continue;
        }
        let raw: Vec<Vec3> = chain.iter().map(|&v| l.p[v as usize]).collect();
        let mut raw_cum = vec![0.0f32];
        for k in 1..raw.len() {
            raw_cum.push(raw_cum[k - 1] + (raw[k] - raw[k - 1]).length());
        }
        let step = chain.iter().map(|&v| l.scale[v as usize]).sum::<f32>() / chain.len() as f32;
        let total = *evened(&raw, &raw_cum, true, step, !exact_line(chain, open)).1.last().unwrap();
        if total >= MIN_LOOP * step && total < MIN_RING as f32 * step {
            finer_round(l, chain, total / MIN_RING as f32, 2.0 * step);
        }
    }
    for chain in pieces {
        let raw: Vec<Vec3> = chain.iter().map(|&v| l.p[v as usize]).collect();
        let mut raw_cum = vec![0.0f32];
        for k in 1..raw.len() {
            raw_cum.push(raw_cum[k - 1] + (raw[k] - raw[k - 1]).length());
        }
        let step = chain.iter().map(|&v| l.scale[v as usize]).sum::<f32>() / chain.len() as f32;
        let closed = chain.first() == chain.last();
        // The line the lattice follows is the model's border made smooth: a border carried across a remesh or painted by hand steps along the
        // model's triangles, and rows cut along every step of that would be a zigzag.
        let (pts, cum, held, ds) = evened(&raw, &raw_cum, closed, step, !exact_line(&chain, open));
        let total = *cum.last().unwrap();
        // A closed line smaller than a couple of lattice steps round (a single triangle of another set, left by a border carried across a remesh) is
        // too small for a quad to follow, and a site of its own would only pull the border beside it out of line.
        if closed && total < MIN_LOOP * step {
            continue;
        }
        // A closed line has at least a ring of eight, however small it is (a pupil).
        let parts = ((total / step).round() as usize).max(if closed { MIN_RING } else { 1 });
        let each = total / parts as f32;
        if each <= 0.0 {
            continue;
        }
        let at =|a: f32| if closed { along(&pts, &cum, a.rem_euclid(total)) } else { along(&pts, &cum, a.clamp(0.0, total)) };
        for k in 0..=parts {
            if closed && k == parts {
                break;
            }
            nodes.push((at((k as f32 * each).min(total)), step));
        }
        // Which set lies on each side of the line, from the model's own border edges it was walked along: left of the way the line runs, or right.
        if !sides.is_empty() {
            let samples = if closed { pts.len() - 1 } else { pts.len() };
            for i in 0..samples {
                let k = raw_cum.partition_point(|&c| c <= i as f32 * ds).saturating_sub(1).min(chain.len() - 2);
                let (u, w) = (chain[k], chain[k + 1]);
                let Some(&(lower, higher)) = sides.get(&(u.min(w), u.max(w))) else { continue };
                let (left, right) = if u < w { (lower, higher) } else { (higher, lower) };
                let (before, after) = (if i > 0 { i - 1 } else if closed { samples - 1 } else { 0 }, if i + 1 < samples { i + 1 } else if closed { 0 } else { samples - 1 });
                let side = l.n[u as usize].cross(pts[after] - pts[before]).normalize_or_zero();
                if left != right && side != Vec3::ZERO {
                    rails.push(Rail { p: pts[i], side, left, right });
                }
            }
        }
        for (k, &v) in chain.iter().enumerate() {
            let v = v as usize;
            if l.cw[v] <= 0.0 && l.kind[v] == FREE {
                continue;
            }
            let here = held[k];
            let node = (here / each).round() * each;
            let reach = 0.75 * step;
            let t = at(here + reach) - at(here - reach);
            let t = (t - l.n[v] * l.n[v].dot(t)).normalize_or_zero();
            if t != Vec3::ZERO {
                l.hard[v] = t;
                l.cd[v] = t;
            }
            l.kind[v] = POINT;
            l.cp[v] = at(node.min(total));
            l.cw[v] = 1.0;
        }
    }
    (nodes, rails)
}

/// The point `a` along a polyline whose running lengths are `cum`.
fn along(pts: &[Vec3], cum: &[f32], a: f32) -> Vec3 {
    let k = cum.partition_point(|&c| c < a).clamp(1, pts.len() - 1);
    let t = ((a - cum[k - 1]) / (cum[k] - cum[k - 1]).max(1e-30)).clamp(0.0, 1.0);
    pts[k - 1] + (pts[k] - pts[k - 1]) * t
}

/// Makes the lattice finer round a feature line: `fine` at the line, the model's own step again `reach` away (found over the model's edges).
fn finer_round(l: &mut Level, chain: &[u32], fine: f32, reach: f32) {
    let mut dist: HashMap<u32, f32> = chain.iter().map(|&v| (v, 0.0)).collect();
    let mut heap: BinaryHeap<Reverse<(u32, u32)>> = chain.iter().map(|&v| Reverse((0, v))).collect();
    while let Some(Reverse((d, v))) = heap.pop() {
        let d = f32::from_bits(d);
        if d > dist[&v] {
            continue;
        }
        for e in l.start[v as usize] as usize..l.start[v as usize + 1] as usize {
            let u = l.nbr[e];
            let nd = d + (l.p[u as usize] - l.p[v as usize]).length();
            if nd < reach && nd < dist.get(&u).copied().unwrap_or(f32::MAX) {
                dist.insert(u, nd);
                heap.push(Reverse((nd.to_bits(), u)));
            }
        }
    }
    for (&v, &d) in &dist {
        let w = 1.0 - d / reach;
        l.scale[v as usize] = l.scale[v as usize].min(l.scale[v as usize] * (1.0 - w) + fine * w);
    }
}

/// Whether a feature line is the model's own rim all along (so it is held to exactly, and not smoothed).
fn exact_line(chain: &[u32], open: &HashSet<(u32, u32)>) -> bool {
    chain.windows(2).all(|w| open.contains(&(w[0].min(w[1]), w[0].max(w[1]))))
}

/// A feature line made smooth and even: resampled every `LINE_SAMPLES`th of a lattice step, then smoothed, so the steps of the model's own border go and its bends stay. The ends of an open line stay where they are (a corner is
/// exactly where it was). Gives the points, their running lengths (a closed line's last point is its first), and for each of `raw`'s points
/// how far along the new line it stands.
fn evened(raw: &[Vec3], raw_cum: &[f32], closed: bool, step: f32, smooth: bool) -> (Vec<Vec3>, Vec<f32>, Vec<f32>, f32) {
    let total = *raw_cum.last().unwrap();
    let segs = ((total * LINE_SAMPLES / step).ceil() as usize).max(if closed { 8 } else { 2 });
    let ds = total / segs as f32;
    let n = if closed { segs } else { segs + 1 };
    let mut s: Vec<Vec3> = (0..n).map(|i| along(raw, raw_cum, i as f32 * ds)).collect();
    // Averaged over a window a lattice step wide, three times over (a bell that has no say over bends longer than a few steps and none at all over
    // steps shorter than one), and the part it took off the bends put back (twice what the average is, less the average of the average) so a round line
    // stays as round as it was, where a plain average would shrink it. The ends of an open line stay.
    let half = ((0.5 * step / ds).round() as usize).clamp(1, (n / 4).max(1));
    let blur = |from: &[Vec3]| -> Vec<Vec3> {
        let mut s = from.to_vec();
        for _ in 0..3 {
            let prev = s.clone();
            for i in 0..n {
                let h = if closed { half } else { half.min(i).min(n - 1 - i) };
                let mut sum = Vec3::ZERO;
                for d in 0..=2 * h {
                    sum += prev[if closed { (i + n + d - h) % n } else { i + d - h }];
                }
                s[i] = sum / (2 * h + 1) as f32;
            }
        }
        s
    };
    if smooth {
        let once = blur(&s);
        let twice = blur(&once);
        for i in 0..n {
            s[i] = once[i] * 2.0 - twice[i];
        }
    }
    if closed {
        s.push(s[0]);
    }
    // The new line is shorter than the old (the steps are gone), so its running lengths are worked out again.
    let mut cum = vec![0.0f32];
    for i in 1..s.len() {
        cum.push(cum[i - 1] + (s[i] - s[i - 1]).length());
    }
    // Each original point stands at the nearest sample of the new line within reach of where it was, by its share of the way along.
    let reach = (n / 8).max(12);
    let held: Vec<f32> = (0..raw.len())
        .map(|k| {
            let guess = (raw_cum[k] / total.max(1e-30) * segs as f32).round() as i64;
            let mut best = (f32::MAX, guess.rem_euclid(n as i64) as usize);
            for d in -(reach as i64)..=reach as i64 {
                let j = if closed { (guess + d).rem_euclid(n as i64) as usize } else { (guess + d).clamp(0, n as i64 - 1) as usize };
                let dist = (s[j] - raw[k]).length_squared();
                if dist < best.0 {
                    best = (dist, j);
                }
            }
            // Between that sample and its neighbours, where on the segments it lies, so a straight line keeps every point where it was along it.
            let mut at = (f32::MAX, cum[best.1]);
            let (lo, hi) = (best.1.saturating_sub(1), (best.1 + 1).min(s.len() - 1));
            for a in lo..hi {
                let ab = s[a + 1] - s[a];
                let t = if ab.length_squared() > 0.0 { ((raw[k] - s[a]).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
                let dist = (s[a] + ab * t - raw[k]).length_squared();
                if dist < at.0 {
                    at = (dist, cum[a] + (cum[a + 1] - cum[a]) * t);
                }
            }
            at.1
        })
        .collect();
    (s, cum, held, ds)
}

/// Cuts a feature line where it turns sharply, measured over a lattice step either side on the line made smooth (`evened`), so the ragged edges of the
/// model's own border (one carried across a remesh steps back and forth by a triangle or two) don't count as corners: only a true turn, past
/// `CORNER_DEG`, and the sharpest of a run of them, cut at the point that turns most on the line as it is.
fn split_at_corners(l: &Level, chain: Vec<u32>, open: &HashSet<(u32, u32)>, out: &mut Vec<Vec<u32>>) {
    let pts: Vec<Vec3> = chain.iter().map(|&v| l.p[v as usize]).collect();
    let mut cum = vec![0.0f32];
    for k in 1..pts.len() {
        cum.push(cum[k - 1] + (pts[k] - pts[k - 1]).length());
    }
    let total = *cum.last().unwrap();
    let step = chain.iter().map(|&v| l.scale[v as usize]).sum::<f32>() / chain.len() as f32;
    let reach = 0.75 * step;
    if pts.len() < 3 || total < 2.5 * reach {
        out.push(chain);
        return;
    }
    let (smooth, scum, held, _) = evened(&pts, &cum, chain.first() == chain.last(), step * CORNER_BLUR, !exact_line(&chain, open));
    let stotal = *scum.last().unwrap();
    // A loop that goes round in fewer steps than a ring has edges is a round thing (a pupil), not a polygon; a bigger one has to turn by more than a
    // good part of what a circle of its size does over the same stretch before it has a corner.
    let closed = chain.first() == chain.last();
    if closed && stotal < MIN_RING as f32 * step {
        out.push(chain);
        return;
    }
    let limit = if closed { CORNER_DEG + 0.5 * 360.0 * 2.0 * reach / stotal } else { CORNER_DEG };
    let angle =|a: Vec3, b: Vec3, c: Vec3| (b - a).normalize_or_zero().dot((c - b).normalize_or_zero()).clamp(-1.0, 1.0).acos().to_degrees();
    let turn: Vec<f32> = (0..pts.len())
        .map(|k| {
            if held[k] < reach || held[k] + reach > stotal {
                return 0.0;
            }
            angle(along(&smooth, &scum, held[k] - reach), along(&smooth, &scum, held[k]), along(&smooth, &scum, held[k] + reach))
        })
        .collect();
    let exact: Vec<f32> = (0..pts.len())
        .map(|k| if cum[k] < reach || cum[k] + reach > total { 0.0 } else { angle(along(&pts, &cum, cum[k] - reach), pts[k], along(&pts, &cum, cum[k] + reach)) })
        .collect();
    let mut cuts: Vec<usize> = Vec::new();
    for k in 0..pts.len() {
        if turn[k] > limit && (0..pts.len()).all(|j| (held[j] - held[k]).abs() >= reach || turn[j] < turn[k] || (turn[j] == turn[k] && j >= k)) {
            let at = (0..pts.len()).filter(|&j| (cum[j] - cum[k]).abs() <= 0.5 * reach && exact[j] > 0.0).max_by(|&a, &b| exact[a].total_cmp(&exact[b]).then(b.cmp(&a))).unwrap_or(k);
            cuts.push(at);
        }
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut from = 0;
    for k in cuts {
        out.push(chain[from..=k].to_vec());
        from = k;
    }
    out.push(chain[from..].to_vec());
}

/// Where the surface at point `v` bends most, as a direction as long as how much it should count (0 to 0.5).
fn curvature_prior(l: &Level, links: &Rows, v: usize, edge: f32) -> Vec3 {
    let (p, n) = (l.p[v], l.n[v]);
    let any = if n.x.abs() < 0.7 { Vec3::X } else { Vec3::Y };
    let e1 = n.cross(any).normalize_or_zero();
    let e2 = n.cross(e1);
    // Fit the shape operator [[a, b], [b, c]] to dn = S e over the neighbours, by least squares.
    let (mut m, mut r) = ([[0.0f64; 3]; 3], [0.0f64; 3]);
    for &j in links.list(v) {
        let j = j as usize;
        let e = l.p[j] - p;
        let dn = l.n[j] - n;
        let (u, w) = (e.dot(e1) as f64, e.dot(e2) as f64);
        let (du, dv) = (dn.dot(e1) as f64, dn.dot(e2) as f64);
        for (row, rhs) in [([u, w, 0.0], du), ([0.0, u, w], dv)] {
            for a in 0..3 {
                for b in 0..3 {
                    m[a][b] += row[a] * row[b];
                }
                r[a] += row[a] * rhs;
            }
        }
    }
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det.abs() < 1e-30 {
        return Vec3::ZERO;
    }
    let solve = |col: usize| {
        let mut t = m;
        for row in 0..3 {
            t[row][col] = r[row];
        }
        (t[0][0] * (t[1][1] * t[2][2] - t[1][2] * t[2][1]) - t[0][1] * (t[1][0] * t[2][2] - t[1][2] * t[2][0]) + t[0][2] * (t[1][0] * t[2][1] - t[1][1] * t[2][0])) / det
    };
    let (a, b, c) = (solve(0), solve(1), solve(2));
    let (mean, diff) = ((a + c) * 0.5, (a - c) * 0.5);
    let rad = (diff * diff + b * b).sqrt();
    let (k1, k2) = (mean + rad, mean - rad);
    // Only where it bends one way markedly more than the other, so a surface that is round (a ball) or noisy has no say, and a limb or a ring leans along itself.
    let strength = ((rad * 2.0) as f32 * edge - CURVE_FROM) * CURVE_GAIN;
    if strength <= 0.0 {
        return Vec3::ZERO;
    }
    let theta = 0.5 * (b).atan2(diff);
    let big = e1 * theta.cos() as f32 + e2 * theta.sin() as f32;
    let dir = if k1.abs() >= k2.abs() { big } else { n.cross(big) };
    dir * strength.min(CURVE_MOST)
}

// ---------------------------------------------------------------------------------------------
// Sites

struct Sites {
    pos: Vec<Vec3>,
    scale: Vec<f32>,
    /// The vertex each is grown from.
    seed: Vec<u32>,
    /// On a feature line: held exactly where it is.
    fixed: Vec<bool>,
}

struct Grid {
    cell: f32,
    cells: HashMap<[i32; 3], Vec<u32>>,
}

impl Grid {
    fn new(cell: f32) -> Grid {
        Grid { cell: cell.max(1e-9), cells: HashMap::new() }
    }

    fn key(&self, p: Vec3) -> [i32; 3] {
        [(p.x / self.cell).floor() as i32, (p.y / self.cell).floor() as i32, (p.z / self.cell).floor() as i32]
    }

    fn add(&mut self, p: Vec3, id: u32) {
        self.cells.entry(self.key(p)).or_default().push(id);
    }

    /// Calls `f` with every id within a cell's reach of `p` (and so within `r` of it, and a few more).
    fn each(&self, p: Vec3, r: f32, mut f: impl FnMut(u32)) {
        let k = self.key(p);
        let reach = (r / self.cell).ceil() as i32;
        for dx in -reach..=reach {
            for dy in -reach..=reach {
                for dz in -reach..=reach {
                    if let Some(ids) = self.cells.get(&[k[0] + dx, k[1] + dy, k[2] + dz]) {
                        ids.iter().for_each(|&i| f(i));
                    }
                }
            }
        }
    }

    /// Whether some id within `r` of `p` passes `test` (given its id).
    fn any(&self, p: Vec3, r: f32, test: impl Fn(u32) -> bool) -> bool {
        let k = self.key(p);
        let reach = (r / self.cell).ceil() as i32;
        for dx in -reach..=reach {
            for dy in -reach..=reach {
                for dz in -reach..=reach {
                    if let Some(ids) = self.cells.get(&[k[0] + dx, k[1] + dy, k[2] + dz]) {
                        if ids.iter().any(|&i| test(i)) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
}

struct Dsu(Vec<u32>);

impl Dsu {
    fn find(&mut self, mut a: u32) -> u32 {
        while self.0[a as usize] != a {
            self.0[a as usize] = self.0[self.0[a as usize] as usize];
            a = self.0[a as usize];
        }
        a
    }

    fn union(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a.max(b) as usize] = a.min(b);
        }
    }
}

/// The sites the lattice gives: the points that agree on a node are one site, at the mean of what they agree on (exactly at a corner).
fn lattice_sites(l: &Level) -> Vec<(Vec3, f32, usize, bool)> {
    let n = l.len();
    let node: Vec<Vec3> = (0..n).into_par_iter().map(|i| field::node_near(l, i, l.p[i])).collect();
    let mut dsu = Dsu((0..n as u32).collect());
    for i in 0..n {
        for e in l.start[i] as usize..l.start[i + 1] as usize {
            let j = l.nbr[e] as usize;
            if j > i {
                // The node of j's lattice nearest i's node: the same node if j agrees.
                let r = field::node_near(l, j, node[i]);
                if (r - node[i]).length() < 0.3 * l.scale[j].min(l.scale[i]) && (node[j] - node[i]).length() < 0.5 * l.scale[j].max(l.scale[i]) {
                    dsu.union(i as u32, j as u32);
                }
            }
        }
    }
    let mut sum: HashMap<u32, (Vec3, f32, usize, Option<Vec3>)> = HashMap::new();
    for i in 0..n {
        let r = dsu.find(i as u32);
        let e = sum.entry(r).or_insert((Vec3::ZERO, 0.0, 0, None));
        e.0 += node[i];
        e.1 += l.scale[i];
        e.2 += 1;
        if l.kind[i] == POINT && l.cw[i] >= 0.99 && l.cp[i] == l.p[i] {
            e.3 = Some(l.p[i]);
        }
    }
    let mut out: Vec<(u32, (Vec3, f32, usize, Option<Vec3>))> = sum.into_iter().collect();
    out.sort_unstable_by_key(|(r, _)| *r);
    out.into_iter().map(|(_, (s, sc, c, corner))| (corner.unwrap_or(s / c as f32), sc / c as f32, c, corner.is_some())).collect()
}

/// Every point of the model given to the nearest site, grown outwards from each site's seed (so a cell is one lump). `NONE` for points no site reached.
fn flood(l: &Level, sites: &Sites) -> Vec<u32> {
    let mut label = vec![NONE; l.len()];
    let mut heap: BinaryHeap<Reverse<(u32, u32, u32)>> = BinaryHeap::new();
    for (s, &seed) in sites.seed.iter().enumerate() {
        heap.push(Reverse((0, seed, s as u32)));
    }
    while let Some(Reverse((_, v, s))) = heap.pop() {
        if label[v as usize] != NONE {
            continue;
        }
        label[v as usize] = s;
        let at = sites.pos[s as usize];
        for e in l.start[v as usize] as usize..l.start[v as usize + 1] as usize {
            let u = l.nbr[e];
            if label[u as usize] == NONE {
                heap.push(Reverse(((l.p[u as usize] - at).length().to_bits(), u, s)));
            }
        }
    }
    label
}

/// The vertex of the triangle nearest `p` that is nearest `p`.
fn seed_vertex(w: &Work, tri: u32, p: Vec3) -> u32 {
    *w.tris[tri as usize].iter().min_by(|&&a, &&b| (w.pos[a as usize] - p).length_squared().total_cmp(&(w.pos[b as usize] - p).length_squared())).unwrap()
}

// ---------------------------------------------------------------------------------------------
// The dual triangulation

fn roundness(p: [Vec3; 3]) -> f32 {
    let area = (p[1] - p[0]).cross(p[2] - p[0]).length() * 0.5;
    let sq = (p[1] - p[0]).length_squared() + (p[2] - p[1]).length_squared() + (p[0] - p[2]).length_squared();
    if sq <= 0.0 { 0.0 } else { 4.0 * 3f32.sqrt() * area / sq }
}

struct Repaired {
    tris: Vec<[u32; 3]>,
    capped: usize,
    dropped: usize,
    split: usize,
    /// Directed edges with no partner that aren't the model's own rim.
    open: usize,
}

/// A set of triangles over the sites, mended into a surface: no triangle twice, an edge used by one triangle each way, holes capped, and a point
/// that two separate fans meet at split in two. `rim` is the directed edges that are the model's own open boundary (left open). Returns the
/// triangles and the points they now use (`pos` may have grown).
fn repair(tris: Vec<[u32; 3]>, pos: &mut Vec<Vec3>, rim: &HashSet<(u32, u32)>) -> Repaired {
    let mut dropped = 0;
    // 1. One of each, and none that the model gave both ways.
    let mut seen: HashMap<[u32; 3], Vec<usize>> = HashMap::new();
    for (i, t) in tris.iter().enumerate() {
        let mut k = *t;
        k.sort_unstable();
        seen.entry(k).or_default().push(i);
    }
    let mut alive = vec![true; tris.len()];
    for ids in seen.values() {
        if ids.len() == 1 {
            continue;
        }
        let first = tris[ids[0]];
        let same = |t: [u32; 3]| (0..3).any(|k| t[k] == first[0] && t[(k + 1) % 3] == first[1]);
        let agree = ids.iter().all(|&i| same(tris[i]));
        // The same triangle twice is one; a triangle the model gave both ways is none.
        for (n, &i) in ids.iter().enumerate() {
            if !agree || n > 0 {
                alive[i] = false;
                dropped += 1;
            }
        }
    }
    // 2. An edge, one way, once: of the triangles that claim one, the roundest stays.
    let mut claims: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (i, t) in tris.iter().enumerate() {
        if alive[i] {
            for k in 0..3 {
                claims.entry((t[k], t[(k + 1) % 3])).or_default().push(i);
            }
        }
    }
    let quality = |i: usize| roundness(tris[i].map(|v| pos[v as usize]));
    let mut crowded: Vec<&Vec<usize>> = claims.values().filter(|v| v.len() > 1).collect();
    crowded.sort_unstable_by_key(|v| v[0]);
    for ids in crowded {
        let live: Vec<usize> = ids.iter().copied().filter(|&i| alive[i]).collect();
        if live.len() > 1 {
            let best = *live.iter().max_by(|&&a, &&b| quality(a).total_cmp(&quality(b)).then(b.cmp(&a))).unwrap();
            for &i in &live {
                if i != best {
                    alive[i] = false;
                    dropped += 1;
                }
            }
        }
    }
    let mut out: Vec<[u32; 3]> = tris.iter().zip(&alive).filter(|(_, a)| **a).map(|(t, _)| *t).collect();
    // 3. Holes: the edges with no partner, followed round, and capped by cutting off ears.
    let mut capped = 0;
    for _ in 0..4 {
        let have: HashSet<(u32, u32)> = out.iter().flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3]))).collect();
        let mut undirected: HashSet<(u32, u32)> = have.iter().map(|&(a, b)| (a.min(b), a.max(b))).collect();
        // The fill edge for an unmatched (a, b) is (b, a): next[b] holds a.
        let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut unmatched: Vec<(u32, u32)> = have.iter().copied().filter(|&(a, b)| !have.contains(&(b, a)) && !rim.contains(&(a, b))).collect();
        unmatched.sort_unstable();
        if unmatched.is_empty() {
            break;
        }
        for &(a, b) in &unmatched {
            next.entry(b).or_default().push(a);
        }
        let mut used: HashSet<(u32, u32)> = HashSet::new();
        for &(a, b) in &unmatched {
            let (x, y) = (b, a);
            if used.contains(&(x, y)) {
                continue;
            }
            let mut ring = vec![x, y];
            used.insert((x, y));
            let mut closed = false;
            loop {
                let cur = *ring.last().unwrap();
                let Some(&nx) = next.get(&cur).and_then(|c| c.iter().find(|&&c| !used.contains(&(cur, c)))) else { break };
                used.insert((cur, nx));
                if nx == ring[0] {
                    closed = true;
                    break;
                }
                if ring.contains(&nx) {
                    break;
                }
                ring.push(nx);
            }
            if !closed || ring.len() < 3 {
                continue;
            }
            // Cut ears, the shortest new edge first, none that lies where an edge already is.
            while ring.len() > 3 {
                let n = ring.len();
                let mut best: Option<(f32, usize)> = None;
                for i in 0..n {
                    let (a, b, c) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
                    if undirected.contains(&(a.min(c), a.max(c))) {
                        continue;
                    }
                    let d = (pos[a as usize] - pos[c as usize]).length();
                    let q = roundness([pos[a as usize], pos[b as usize], pos[c as usize]]);
                    let cost = d / (1e-9 + q.max(0.05));
                    if best.is_none_or(|(bc, _)| cost < bc) {
                        best = Some((cost, i));
                    }
                }
                let i = best.map_or(0, |b| b.1);
                let (a, b, c) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
                out.push([a, b, c]);
                undirected.insert((a.min(c), a.max(c)));
                capped += 1;
                ring.remove(i);
            }
            out.push([ring[0], ring[1], ring[2]]);
            capped += 1;
        }
    }
    // 4. A point that two fans meet at is two points.
    let mut split = 0;
    let mut fans: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, t) in out.iter().enumerate() {
        for &v in t {
            fans.entry(v).or_default().push(i);
        }
    }
    let mut verts: Vec<u32> = fans.keys().copied().collect();
    verts.sort_unstable();
    for v in verts {
        let ts = &fans[&v];
        if ts.len() < 2 {
            continue;
        }
        // Two triangles of the fan are one fan if they share an edge at v.
        let mut dsu = Dsu((0..ts.len() as u32).collect());
        let mut by_link: HashMap<u32, usize> = HashMap::new();
        for (k, &t) in ts.iter().enumerate() {
            for &u in &out[t] {
                if u == v {
                    continue;
                }
                match by_link.get(&u) {
                    Some(&other) => dsu.union(k as u32, other as u32),
                    None => {
                        by_link.insert(u, k);
                    }
                }
            }
        }
        let root0 = dsu.find(0);
        let mut copies: HashMap<u32, u32> = HashMap::new();
        for (k, &t) in ts.iter().enumerate() {
            let r = dsu.find(k as u32);
            if r == root0 {
                continue;
            }
            let copy = *copies.entry(r).or_insert_with(|| {
                pos.push(pos[v as usize]);
                split += 1;
                pos.len() as u32 - 1
            });
            for c in out[t].iter_mut() {
                if *c == v {
                    *c = copy;
                }
            }
        }
    }
    let have: HashSet<(u32, u32)> = out.iter().flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3]))).collect();
    let open = have.iter().filter(|&&(a, b)| !have.contains(&(b, a)) && !rim.contains(&(a, b))).count();
    Repaired { tris: out, capped, dropped, split, open }
}

// ---------------------------------------------------------------------------------------------
// Quads

/// The corner angle at `b` between `a` and `c`, in degrees.
fn angle_at(a: Vec3, b: Vec3, c: Vec3) -> f32 {
    let (u, v) = ((a - b).normalize_or_zero(), (c - b).normalize_or_zero());
    u.dot(v).clamp(-1.0, 1.0).acos().to_degrees()
}

/// How square the quad of two triangles sharing an edge is, 0 to 1 (`None` when it is no quad: a corner far from square, or the two lean too far apart).
fn square_score(p: [Vec3; 4]) -> Option<f32> {
    let mut worst = 0.0f32;
    for k in 0..4 {
        let a = angle_at(p[(k + 3) % 4], p[k], p[(k + 1) % 4]);
        worst = worst.max((a - 90.0).abs());
    }
    if worst > SQUARE_AT_WORST {
        return None;
    }
    let lens: Vec<f32> = (0..4).map(|k| (p[(k + 1) % 4] - p[k]).length()).collect();
    let (lo, hi) = (lens.iter().cloned().fold(f32::MAX, f32::min), lens.iter().cloned().fold(0.0, f32::max));
    if hi <= 0.0 {
        return None;
    }
    // A quad within `SQUARE_WITHIN` of square is a good one; up to `SQUARE_AT_WORST` is one only if no better pairing is left for its triangles.
    Some(1.0 - worst / 90.0 - 0.6 * (1.0 - lo / hi) - if worst > SQUARE_WITHIN { 1.0 } else { 0.0 })
}

/// Pairs triangles into quads, the squarest first. `set` holds each triangle's face set (or is empty): a quad stays inside one.
fn pair_up(tris: &[[u32; 3]], pos: &[Vec3], set: &[u16]) -> Vec<u32> {
    let mut by_edge: HashMap<(u32, u32), u32> = HashMap::with_capacity(tris.len() * 3);
    for (t, tri) in tris.iter().enumerate() {
        for k in 0..3 {
            by_edge.insert((tri[k], tri[(k + 1) % 3]), t as u32);
        }
    }
    let nrm: Vec<Vec3> = tris.iter().map(|t| { let [a, b, c] = t.map(|v| pos[v as usize]); (b - a).cross(c - a).normalize_or_zero() }).collect();
    let mut cands: Vec<(f32, u32, u32)> = Vec::new();
    for (t, tri) in tris.iter().enumerate() {
        for k in 0..3 {
            let (x, y) = (tri[k], tri[(k + 1) % 3]);
            let Some(&u) = by_edge.get(&(y, x)) else { continue };
            if (u as usize) < t || (!set.is_empty() && set[t] != set[u as usize]) || nrm[t].dot(nrm[u as usize]) < QUAD_FLAT {
                continue;
            }
            let other = tris[u as usize];
            let w = other[(0..3).find(|&m| other[m] != x && other[m] != y).unwrap()];
            let z = tri[(k + 2) % 3];
            if let Some(s) = square_score([pos[x as usize], pos[w as usize], pos[y as usize], pos[z as usize]]) {
                cands.push((s, t as u32, u));
            }
        }
    }
    cands.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut pair = vec![UNPAIRED; tris.len()];
    for &(_, t, u) in &cands {
        if pair[t as usize] == UNPAIRED && pair[u as usize] == UNPAIRED {
            pair[t as usize] = u;
            pair[u as usize] = t;
        }
    }
    // A triangle left alone next to a pair whose other half could take another partner: move the partner on, and the lone one in.
    let mut friends: Vec<Vec<u32>> = vec![Vec::new(); tris.len()];
    for &(_, t, u) in &cands {
        friends[t as usize].push(u);
        friends[u as usize].push(t);
    }
    fn augment(t: u32, friends: &[Vec<u32>], pair: &mut [u32], seen: &mut Vec<u32>, depth: usize) -> bool {
        for &u in &friends[t as usize] {
            if seen.contains(&u) {
                continue;
            }
            seen.push(u);
            let w = pair[u as usize];
            if w == UNPAIRED {
                pair[t as usize] = u;
                pair[u as usize] = t;
                return true;
            }
            if depth > 0 && w != t && augment(w, friends, pair, seen, depth - 1) {
                pair[t as usize] = u;
                pair[u as usize] = t;
                return true;
            }
        }
        false
    }
    for t in 0..tris.len() as u32 {
        if pair[t as usize] == UNPAIRED && !friends[t as usize].is_empty() {
            let mut seen = vec![t];
            augment(t, &friends, &mut pair, &mut seen, 3);
        }
    }
    pair
}

// ---------------------------------------------------------------------------------------------
// Barycentres and the surface

fn bary(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> [f32; 3] {
    let (v0, v1, v2) = (b - a, c - a, p - a);
    let (d00, d01, d11, d20, d21) = (v0.dot(v0), v0.dot(v1), v1.dot(v1), v2.dot(v0), v2.dot(v1));
    let den = d00 * d11 - d01 * d01;
    if den.abs() < 1e-30 {
        return [1.0, 0.0, 0.0];
    }
    let v = (d11 * d20 - d01 * d21) / den;
    let w = (d00 * d21 - d01 * d20) / den;
    let (v, w) = (v.clamp(0.0, 1.0), w.clamp(0.0, 1.0));
    let s = v + w;
    let (v, w) = if s > 1.0 { (v / s, w / s) } else { (v, w) };
    [1.0 - v - w, v, w]
}

/// The point on the nearest of the segments `a` to `b` to `p`.
fn on_segment(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let ab = b - a;
    let t = if ab.length_squared() > 0.0 { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
    a + ab * t
}

// ---------------------------------------------------------------------------------------------
// The whole of it

/// Remakes the model as quads. Fails (`Stop::Failed`) for a model too small or with no surface to follow, and `Stop::Cancelled` when `ctl` says stop.
pub fn quadrangulate(input: &Input, opts: &Options, ctl: &Ctl) -> Result<Quadded, Stop> {
    let w = compact(input);
    let from_tris = w.tris.len();
    if from_tris < 12 {
        return Err(Stop::Failed("the model has too few triangles to make quads from".to_string()));
    }
    let target = opts.target.clamp(6, most_quads(from_tris));
    let opts = Options { target, ..opts.clone() };
    let say = |f: f32| (ctl.say)(f);
    say(0.0);
    let mut prep = prepare(&w, input, &opts);
    ctl.check()?;
    say(0.03);
    let bvh = Bvh::build(&w.pos, &w.tris);
    let on_line = std::mem::take(&mut prep.on_line);
    let edge = prep.edge;
    let chain_nodes = std::mem::take(&mut prep.chain_nodes);
    let rails = std::mem::take(&mut prep.rails);
    let feat = std::mem::replace(&mut prep.feat, Rows { start: vec![0], items: Vec::new() });
    let l = field::solve(prep.l0, ctl, 0.03, 0.62)?;
    ctl.check()?;

    // Sites: the lattice's, snapped onto the surface, the closer ones of any two dropped.
    let mut cands = lattice_sites(&l);
    let _ = &on_line;
    cands.sort_by(|a, b| b.3.cmp(&a.3).then(b.2.cmp(&a.2)).then(a.0.x.total_cmp(&b.0.x)).then(a.0.y.total_cmp(&b.0.y)).then(a.0.z.total_cmp(&b.0.z)));
    let max_scale = l.scale.iter().cloned().fold(0.0f32, f32::max).max(edge);
    let mut sites = Sites { pos: Vec::new(), scale: Vec::new(), seed: Vec::new(), fixed: Vec::new() };
    let mut grid = Grid::new(max_scale * 0.45);
    // The feature lines' points, to tell a node that is on one from a node that is half a step beside it.
    let mut line_grid = Grid::new(max_scale);
    for v in 0..l.len() {
        if on_line[v] {
            line_grid.add(l.p[v], v as u32);
        }
    }
    let line_distance = |p: Vec3, reach: f32| -> f32 {
        let mut best = f32::MAX;
        line_grid.each(p, reach, |v| {
            let v = v as usize;
            for &u in feat.list(v) {
                best = best.min((on_segment(p, l.p[v], l.p[u as usize]) - p).length());
            }
        });
        best
    };
    // The feature lines' nodes first: evenly spaced, every one a site, so each line is a row of sites whose cells follow along it and touch.
    for &(p, sc) in &chain_nodes {
        if grid.any(p, 0.05 * sc, |i| (sites.pos[i as usize] - p).length() < 0.05 * sc) {
            continue;
        }
        let mut seed = (f32::MAX, NONE);
        line_grid.each(p, 1.5 * sc, |v| {
            let d = (l.p[v as usize] - p).length_squared();
            if d < seed.0 {
                seed = (d, v);
            }
        });
        if seed.1 == NONE {
            let Some(hit) = bvh.nearest(p, sc * 2.0, |_| false) else { continue };
            seed.1 = seed_vertex(&w, hit.tri, p);
        }
        grid.add(p, sites.pos.len() as u32);
        sites.pos.push(p);
        sites.scale.push(sc);
        sites.seed.push(seed.1);
        sites.fixed.push(true);
    }
    // Then the lattice's, snapped onto the surface and the closer ones of any two dropped; none within reach of a line, which has its own.
    for (p, sc, _size, _corner) in cands {
        let Some(hit) = bvh.nearest(p, sc * 2.0, |_| false) else { continue };
        let pos = hit.point;
        if !chain_nodes.is_empty() && line_distance(pos, sc) < 0.6 * sc {
            continue;
        }
        if grid.any(pos, 0.45 * sc, |i| (sites.pos[i as usize] - pos).length() < 0.45 * sc.min(sites.scale[i as usize])) {
            continue;
        }
        grid.add(pos, sites.pos.len() as u32);
        sites.pos.push(pos);
        sites.scale.push(sc);
        sites.seed.push(seed_vertex(&w, hit.tri, pos));
        sites.fixed.push(false);
    }
    let lattice_sites = sites.pos.len();
    // Cells; any stretch further than a cell's width from its site gets a site of its own.
    let mut label = flood(&l, &sites);
    for _ in 0..3 {
        ctl.check()?;
        let mut far: Vec<(f32, u32)> = (0..l.len() as u32)
            .filter_map(|v| {
                let lab = label[v as usize];
                let r = if lab == NONE { f32::INFINITY } else { (l.p[v as usize] - sites.pos[lab as usize]).length() / l.scale[v as usize] };
                (r > 1.05).then_some((r, v))
            })
            .collect();
        if far.is_empty() {
            break;
        }
        far.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut grid = Grid::new(max_scale * 0.8);
        for (i, p) in sites.pos.iter().enumerate() {
            grid.add(*p, i as u32);
        }
        let before = sites.pos.len();
        for (_, v) in far {
            let p = l.p[v as usize];
            let sc = l.scale[v as usize];
            if grid.any(p, 0.8 * sc, |i| (sites.pos[i as usize] - p).length() < 0.8 * sc) || (!chain_nodes.is_empty() && line_distance(p, sc) < 0.5 * sc) {
                continue;
            }
            grid.add(p, sites.pos.len() as u32);
            sites.pos.push(p);
            sites.scale.push(sc);
            sites.seed.push(v);
            sites.fixed.push(false);
        }
        if sites.pos.len() == before {
            break;
        }
        label = flood(&l, &sites);
    }
    let added = sites.pos.len() - lattice_sites;
    say(0.68);

    // The dual: each triangle of the model whose three points are in three cells is a triangle of the new mesh.
    let mut dual: Vec<[u32; 3]> = Vec::new();
    for tri in &w.tris {
        let t = tri.map(|v| label[v as usize]);
        if t[0] != NONE && t[1] != NONE && t[2] != NONE && t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
            dual.push(t);
        }
    }
    // The model's own rim, between cells, is left open.
    let mut rim: HashSet<(u32, u32)> = HashSet::new();
    {
        let mut count: HashMap<(u32, u32), u32> = HashMap::new();
        for tri in &w.tris {
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                *count.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
        for tri in &w.tris {
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                if count[&(a.min(b), a.max(b))] == 1 {
                    let (la, lb) = (label[a as usize], label[b as usize]);
                    if la != NONE && lb != NONE && la != lb {
                        rim.insert((la, lb));
                    }
                }
            }
        }
    }
    let mut pos = sites.pos.clone();
    let fixed = repair(dual, &mut pos, &rim);
    ctl.check()?;
    say(0.78);
    // Only the sites that made it into a triangle go on.
    let mut tris = fixed.tris;
    let mut remap = vec![NONE; pos.len()];
    let mut origin: Vec<u32> = Vec::new();
    for t in &tris {
        for &v in t {
            if remap[v as usize] == NONE {
                remap[v as usize] = origin.len() as u32;
                origin.push(v);
            }
        }
    }
    let mut pos: Vec<Vec3> = origin.iter().map(|&v| pos[v as usize]).collect();
    for t in &mut tris {
        *t = t.map(|v| remap[v as usize]);
    }
    if tris.len() < 4 {
        return Err(Stop::Failed("couldn't find a lattice of quads on this model; try more quads".to_string()));
    }
    // A point made by a split stands in the cell of the nearest site.
    let site_idx: Vec<usize> = (0..pos.len()).map(|p| { let o = origin[p] as usize; if o < sites.pos.len() { o } else { nearest_site(&sites, pos[p]) } }).collect();

    // The points on a feature line are the line's own nodes, held exactly where they are.
    let fixed_pt: Vec<bool> = (0..pos.len()).map(|p| (origin[p] as usize) < sites.pos.len() && sites.fixed[origin[p] as usize]).collect();

    // Face sets. The points on a feature line are on every side; the others are in regions, lumps joined by edges that don't cross from one set to
    // another (and any edge from a point close to a line, where the model's own sets are only so sure), and a region is the set most of it
    // lies in. So a border is exactly the line of points on it: nothing ragged, whatever the model's own border does between its points.
    let live_set = |p: Vec3| -> u16 {
        if input.sets.is_empty() {
            return 0;
        }
        bvh.nearest(p, f32::MAX, |_| false).map_or(0, |h| input.sets[w.orig[h.tri as usize] as usize])
    };
    // Close to a border, which side a point is on is told by the smoothed line the border was held to (and which set is on each side of it), not by
    // the model's own border, which steps back and forth where it was carried across a remesh.
    let mut rail_grid = Grid::new(max_scale);
    for (i, r) in rails.iter().enumerate() {
        rail_grid.add(r.p, i as u32);
    }
    let side_set = |p: Vec3, reach: f32| -> Option<u16> {
        let mut best = (f32::MAX, NONE);
        rail_grid.each(p, reach, |i| {
            let d = (rails[i as usize].p - p).length_squared();
            if d < best.0 {
                best = (d, i);
            }
        });
        (best.1 != NONE && best.0 <= reach * reach).then(|| {
            let r = &rails[best.1 as usize];
            if (p - r.p).dot(r.side) >= 0.0 { r.left } else { r.right }
        })
    };
    let sets: Vec<u16> = if input.sets.is_empty() {
        Vec::new()
    } else {
        let railed: Vec<Option<u16>> = (0..pos.len()).into_par_iter().map(|p| if fixed_pt[p] { None } else { side_set(pos[p], 0.75 * sites.scale[site_idx[p]]) }).collect();
        let vote: Vec<u16> = (0..pos.len()).into_par_iter().map(|p| if fixed_pt[p] { u16::MAX } else { railed[p].unwrap_or_else(|| live_set(pos[p])) }).collect();
        let sure: Vec<bool> = (0..pos.len()).map(|p| !fixed_pt[p] && line_distance(pos[p], sites.scale[site_idx[p]]) >= 0.5 * sites.scale[site_idx[p]]).collect();
        let mut dsu = Dsu((0..pos.len() as u32).collect());
        for t in &tris {
            for k in 0..3 {
                let (a, b) = (t[k] as usize, t[(k + 1) % 3] as usize);
                if !fixed_pt[a] && !fixed_pt[b] {
                    dsu.union(a as u32, b as u32);
                }
            }
        }
        let mut tally: HashMap<(u32, u16), usize> = HashMap::new();
        for p in 0..pos.len() {
            if !fixed_pt[p] && sure[p] {
                *tally.entry((dsu.find(p as u32), vote[p])).or_default() += 1;
            }
        }
        // A region's set is the one most of its points are in; a region that is plainly in two (the line of points that should part it has a gap)
        // is left to each point's own vote.
        let mut by_region: HashMap<u32, Vec<(u16, usize)>> = HashMap::new();
        let mut entries: Vec<(&(u32, u16), &usize)> = tally.iter().collect();
        entries.sort_unstable();
        for (&(r, set), &n) in entries {
            by_region.entry(r).or_default().push((set, n));
        }
        let region: HashMap<u32, u16> = by_region
            .into_iter()
            .filter_map(|(r, mut v)| {
                v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                let total: usize = v.iter().map(|x| x.1).sum();
                let rest = total - v[0].1;
                (rest * 25 <= total).then_some((r, v[0].0))
            })
            .collect();
        let point_set: Vec<u16> = (0..pos.len()).map(|p| if fixed_pt[p] { u16::MAX } else if let Some(s) = railed[p] { s } else { region.get(&dsu.find(p as u32)).copied().unwrap_or(vote[p]) }).collect();
        tris.iter()
            .map(|t| {
                let votes: Vec<u16> = t.iter().map(|&v| point_set[v as usize]).filter(|&s| s != u16::MAX).collect();
                let first = votes.first().copied();
                match first {
                    Some(f) if votes.iter().filter(|&&x| x == f).count() * 2 > votes.len() => f,
                    Some(_) if votes.len() == 3 => { let mut v = votes.clone(); v.sort_unstable(); v[1] }
                    _ => { let c = (pos[t[0] as usize] + pos[t[1] as usize] + pos[t[2] as usize]) / 3.0; side_set(c, max_scale).unwrap_or_else(|| live_set(c)) }
                }
            })
            .collect()
    };
    say(0.82);

    // Pair, settle, flip to what the settled points want, and pair again: the points square up as the quads firm, and more triangles find a partner.
    let mut pair = pair_up(&tris, &pos, &sets);
    for cycle in 0..CYCLES {
        ctl.check()?;
        settle(&tris, &pair, &mut pos, &fixed_pt, &bvh, edge, 2);
        flip_to_delaunay(&mut tris, &pos, &sets);
        pair = pair_up(&tris, &pos, &sets);
        say(0.82 + 0.08 * (cycle + 1) as f32 / CYCLES as f32);
    }
    settle(&tris, &pair, &mut pos, &fixed_pt, &bvh, edge, SETTLE_ROUNDS);
    say(0.93);
    // Where each point and triangle stands on the old surface, and the triangles in the order the pages want.
    let source: Vec<Carry> = pos
        .par_iter()
        .map(|&p| match bvh.nearest(p, f32::MAX, |_| false) {
            Some(h) => {
                let [a, b, c] = w.tris[h.tri as usize].map(|v| w.pos[v as usize]);
                Carry { tri: w.orig[h.tri as usize], bary: bary(h.point, a, b, c) }
            }
            None => Carry { tri: w.orig[0], bary: [1.0, 0.0, 0.0] },
        })
        .collect();
    let tri_from: Vec<u32> = tris
        .par_iter()
        .map(|t| {
            let c = (pos[t[0] as usize] + pos[t[1] as usize] + pos[t[2] as usize]) / 3.0;
            bvh.nearest(c, f32::MAX, |_| false).map_or(w.orig[0], |h| w.orig[h.tri as usize])
        })
        .collect();
    let order = paged_order(&pos);
    let mut renum = vec![0u32; pos.len()];
    for (new, &o) in order.iter().enumerate() {
        renum[o as usize] = new as u32;
    }
    let new_pos: Vec<Vec3> = order.iter().map(|&o| pos[o as usize]).collect();
    let new_source: Vec<Carry> = order.iter().map(|&o| source[o as usize]).collect();
    let mut tidx: Vec<u32> = (0..tris.len() as u32).collect();
    let moved: Vec<[u32; 3]> = tris.iter().map(|t| t.map(|v| renum[v as usize])).collect();
    tidx.par_sort_unstable_by_key(|&t| (moved[t as usize].into_iter().min().unwrap_or(0), t));
    let mut place = vec![0u32; tris.len()];
    for (new, &t) in tidx.iter().enumerate() {
        place[t as usize] = new as u32;
    }
    let out_tris: Vec<[u32; 3]> = tidx.iter().map(|&t| moved[t as usize]).collect();
    let out_pair: Vec<u32> = tidx.iter().map(|&t| { let u = pair[t as usize]; if u == UNPAIRED { u } else { place[u as usize] } }).collect();
    let out_from: Vec<u32> = tidx.iter().map(|&t| tri_from[t as usize]).collect();
    let out_sets: Vec<u16> = if sets.is_empty() { Vec::new() } else { tidx.iter().map(|&t| sets[t as usize]).collect() };
    let quads = out_pair.iter().filter(|&&p| p != UNPAIRED).count() / 2;
    let loose = out_tris.len() - quads * 2;
    say(0.97);
    Ok(Quadded { pos: new_pos, tris: out_tris, pair: out_pair, source: new_source, tri_from: out_from, sets: out_sets, from_tris, stats: Stats { quads, loose, edge, sites: lattice_sites, added, capped: fixed.capped, dropped: fixed.dropped, split: fixed.split, open_edges: fixed.open } })
}

/// Settles the points: each free point to the mean of its neighbours (not across a quad's diagonal), then back onto the model's surface,
/// never into a fold. Points on a feature line stay.
fn settle(tris: &[[u32; 3]], pair: &[u32], pos: &mut [Vec3], fixed: &[bool], bvh: &Bvh, edge: f32, rounds: usize) {
    let mut diag: HashSet<(u32, u32)> = HashSet::new();
    for (t, &u) in pair.iter().enumerate() {
        if u != UNPAIRED && (u as usize) > t {
            let (a, b) = (tris[t], tris[u as usize]);
            for k in 0..3 {
                let (x, y) = (a[k], a[(k + 1) % 3]);
                if (0..3).any(|m| b[m] == y && b[(m + 1) % 3] == x) {
                    diag.insert((x.min(y), x.max(y)));
                }
            }
        }
    }
    let mut nbrs: Vec<Vec<u32>> = vec![Vec::new(); pos.len()];
    let mut incident: Vec<Vec<u32>> = vec![Vec::new(); pos.len()];
    for (t, tri) in tris.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            incident[a as usize].push(t as u32);
            if !diag.contains(&(a.min(b), a.max(b))) {
                nbrs[a as usize].push(b);
            }
        }
    }
    for list in &mut nbrs {
        list.sort_unstable();
        list.dedup();
    }
    let normal = |pos: &[Vec3], t: u32| { let [a, b, c] = tris[t as usize].map(|v| pos[v as usize]); (b - a).cross(c - a) };
    for _ in 0..rounds {
        for p in 0..pos.len() {
            if fixed[p] || nbrs[p].len() < 2 {
                continue;
            }
            let mean = nbrs[p].iter().map(|&u| pos[u as usize]).sum::<Vec3>() / nbrs[p].len() as f32;
            let Some(hit) = bvh.nearest(mean, edge * 4.0, |_| false) else { continue };
            let before: Vec<Vec3> = incident[p].iter().map(|&t| normal(pos, t)).collect();
            let old = pos[p];
            pos[p] = hit.point;
            let folded = incident[p].iter().zip(&before).any(|(&t, b)| {
                let n = normal(pos, t);
                n.dot(*b) <= 0.15 * b.length() * n.length().max(1e-30) || n.length() < 0.05 * b.length()
            });
            if folded {
                pos[p] = old;
            }
        }
    }
}

/// Flips every edge that isn't Delaunay (the angles opposite it add to more than a half turn) when that leaves a clean pair of triangles on
/// the same face set and the same side of the surface. Triangles keep their numbers, so a pairing made before the flips is stale after them.
fn flip_to_delaunay(tris: &mut [[u32; 3]], pos: &[Vec3], set: &[u16]) {
    let normal = |t: [u32; 3]| { let [a, b, c] = t.map(|v| pos[v as usize]); (b - a).cross(c - a) };
    for _ in 0..8 {
        let mut by_edge: HashMap<(u32, u32), u32> = HashMap::with_capacity(tris.len() * 3);
        for (t, tri) in tris.iter().enumerate() {
            for k in 0..3 {
                by_edge.insert((tri[k], tri[(k + 1) % 3]), t as u32);
            }
        }
        let mut flips = 0;
        for t in 0..tris.len() {
            for k in 0..3 {
                let tri = tris[t];
                let (a, b, c) = (tri[k], tri[(k + 1) % 3], tri[(k + 2) % 3]);
                let Some(&u) = by_edge.get(&(b, a)) else { continue };
                let u = u as usize;
                if u < t || tris[u] == [0, 0, 0] {
                    continue;
                }
                // The partner must still be the triangle it was (an earlier flip this pass may have changed it).
                let other = tris[u];
                if !(0..3).any(|m| other[m] == b && other[(m + 1) % 3] == a) {
                    continue;
                }
                let d = other[(0..3).find(|&m| other[m] != a && other[m] != b).unwrap()];
                if !set.is_empty() && set[t] != set[u] {
                    continue;
                }
                if by_edge.contains_key(&(c, d)) || by_edge.contains_key(&(d, c)) {
                    continue;
                }
                let (pa, pb, pc, pd) = (pos[a as usize], pos[b as usize], pos[c as usize], pos[d as usize]);
                if angle_at(pa, pc, pb) + angle_at(pa, pd, pb) <= 180.5 {
                    continue;
                }
                let (n1, n2) = (normal(tri), normal(other));
                let (t1, t2) = ([a, d, c], [d, b, c]);
                let (m1, m2) = (normal(t1), normal(t2));
                let old = (n1 + n2).normalize_or_zero();
                if n1.normalize_or_zero().dot(n2.normalize_or_zero()) < 0.8 || m1.normalize_or_zero().dot(old) < 0.5 || m2.normalize_or_zero().dot(old) < 0.5 {
                    continue;
                }
                for e in [(a, b), (b, c), (c, a)] {
                    by_edge.remove(&e);
                }
                for e in [(b, a), (a, d), (d, b)] {
                    by_edge.remove(&e);
                }
                tris[t] = t1;
                tris[u] = t2;
                for (idx, tr) in [(t, t1), (u, t2)] {
                    for j in 0..3 {
                        by_edge.insert((tr[j], tr[(j + 1) % 3]), idx as u32);
                    }
                }
                flips += 1;
                break;
            }
        }
        if flips == 0 {
            break;
        }
    }
}

fn nearest_site(sites: &Sites, p: Vec3) -> usize {
    (0..sites.pos.len()).min_by(|&a, &b| (sites.pos[a] - p).length_squared().total_cmp(&(sites.pos[b] - p).length_squared())).unwrap_or(0)
}

/// A ball made of quads (a level-4 sphere to about 150 of them), for the tests of what reads a pairing: the points, the triangles and the pairing.
#[cfg(test)]
pub(crate) fn sample_quads() -> (Vec<Vec3>, Vec<[u32; 3]>, Vec<u32>) {
    let m = crate::mesh::SculptMesh::icosphere(4, 1.0);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let got = quad_copy(&m.pos, &m.tris, 150, &Ctl { say: &|_| {}, cancel: &cancel }).expect("the ball makes quads");
    assert!(got.2.iter().filter(|&&p| p != UNPAIRED).count() > 100, "the sample has quads in it");
    got
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn ctl_run<T>(f: impl FnOnce(&Ctl) -> T) -> T {
        let cancel = AtomicBool::new(false);
        f(&Ctl { say: &|_| {}, cancel: &cancel })
    }

    pub fn ball(level: u32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let m = crate::mesh::SculptMesh::icosphere(level, 1.0);
        (m.pos.clone(), m.tris.to_vec())
    }

    /// A cube with `n` squares a side, `n` times a subdivided, corners at plus or minus one, wound outwards.
    pub fn cube(n: usize) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let mut pos = Vec::new();
        let mut tris = Vec::new();
        let mut at: HashMap<[i64; 3], u32> = HashMap::new();
        for face in 0..6 {
            let (axis, sign) = (face / 2, if face % 2 == 0 { 1.0f32 } else { -1.0 });
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let mut id = |i: usize, j: usize| {
                let mut p = [0.0f32; 3];
                p[axis] = sign;
                p[u] = -1.0 + 2.0 * i as f32 / n as f32;
                p[v] = -1.0 + 2.0 * j as f32 / n as f32;
                let key = p.map(|x| (x * 1000.0).round() as i64);
                *at.entry(key).or_insert_with(|| {
                    pos.push(Vec3::from_array(p));
                    pos.len() as u32 - 1
                })
            };
            for i in 0..n {
                for j in 0..n {
                    let (a, b, c, d) = (id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1));
                    // Alternate the diagonals so the grid has no grain.
                    if (i + j) % 2 == 0 { tris.extend([[a, b, c], [a, c, d]]) } else { tris.extend([[a, b, d], [b, c, d]]) }
                }
            }
        }
        for t in &mut tris {
            let (a, b, c) = (pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]);
            if (b - a).cross(c - a).dot((a + b + c) / 3.0) < 0.0 {
                t.swap(1, 2);
            }
        }
        (pos, tris)
    }

    /// A torus of major radius 1 and minor radius `r`, `nu` by `nv` squares.
    pub fn torus(r: f32, nu: usize, nv: usize) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let mut pos = Vec::new();
        for i in 0..nu {
            for j in 0..nv {
                let (a, b) = (i as f32 / nu as f32 * std::f32::consts::TAU, j as f32 / nv as f32 * std::f32::consts::TAU);
                pos.push(Vec3::new((1.0 + r * b.cos()) * a.cos(), (1.0 + r * b.cos()) * a.sin(), r * b.sin()));
            }
        }
        let id = |i: usize, j: usize| ((i % nu) * nv + j % nv) as u32;
        let mut tris = Vec::new();
        for i in 0..nu {
            for j in 0..nv {
                let (a, b, c, d) = (id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1));
                tris.extend([[a, b, c], [a, c, d]]);
            }
        }
        (pos, tris)
    }

    pub struct Report {
        pub closed: bool,
        pub manifold_points: bool,
        pub euler: i64,
        pub volume: f32,
        pub valence: [usize; 9],
        pub share_four: f32,
        pub max_off: f32,
        pub mean_off: f32,
    }

    /// Everything the tests ask of a result: a closed surface, wound outwards, what the points' valence is in the quads, and how far it is from the model.
    pub fn analyse(out: &Quadded, pos: &[Vec3], tris: &[[u32; 3]]) -> Report {
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in &out.tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        let closed = dir.iter().all(|(&(a, b), &n)| n == 1 && dir.get(&(b, a)) == Some(&1));
        let mut fans: HashMap<u32, Vec<[u32; 3]>> = HashMap::new();
        for t in &out.tris {
            for &v in t {
                fans.entry(v).or_default().push(*t);
            }
        }
        // One fan each: the triangles at a point chain edge to edge in one cycle.
        let manifold_points = fans.iter().all(|(&v, ts)| {
            let mut next: HashMap<u32, u32> = HashMap::new();
            for t in ts {
                let k = (0..3).find(|&k| t[k] == v).unwrap();
                next.insert(t[(k + 1) % 3], t[(k + 2) % 3]);
            }
            if next.len() != ts.len() {
                return false;
            }
            let start = *next.keys().next().unwrap();
            let (mut at, mut n) = (start, 0);
            loop {
                let Some(&to) = next.get(&at) else { return false };
                at = to;
                n += 1;
                if at == start || n > ts.len() {
                    break;
                }
            }
            n == ts.len()
        });
        let used = fans.len() as i64;
        let edges = (dir.len() / 2) as i64;
        let euler = used - edges + out.tris.len() as i64;
        let volume: f32 = out.tris.iter().map(|t| { let [a, b, c] = t.map(|v| out.pos[v as usize]); a.dot(b.cross(c)) / 6.0 }).sum();
        // The valence in the quad mesh: edges that aren't a quad's diagonal.
        let mut diag: HashSet<(u32, u32)> = HashSet::new();
        for q in out.quads() {
            let _ = q;
        }
        for (t, &u) in out.pair.iter().enumerate() {
            if u != UNPAIRED {
                for k in 0..3 {
                    let (x, y) = (out.tris[t][k], out.tris[t][(k + 1) % 3]);
                    if out.tris[u as usize].contains(&x) && out.tris[u as usize].contains(&y) {
                        diag.insert((x.min(y), x.max(y)));
                    }
                }
            }
        }
        let mut nb: HashMap<u32, HashSet<u32>> = HashMap::new();
        for t in &out.tris {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if !diag.contains(&(a.min(b), a.max(b))) {
                    nb.entry(a).or_default().insert(b);
                    nb.entry(b).or_default().insert(a);
                }
            }
        }
        let mut valence = [0usize; 9];
        for s in nb.values() {
            valence[s.len().min(8)] += 1;
        }
        let share_four = valence[4] as f32 / nb.len().max(1) as f32;
        let bvh = Bvh::build(pos, tris);
        let mut worst = 0.0f32;
        let mut sum = 0.0f32;
        let mut n = 0;
        for t in &out.tris {
            let p = t.map(|v| out.pos[v as usize]);
            for s in [p[0], p[1], p[2], (p[0] + p[1] + p[2]) / 3.0, (p[0] + p[1]) / 2.0] {
                let d = bvh.nearest(s, f32::MAX, |_| false).map_or(f32::MAX, |h| h.dist2.sqrt());
                worst = worst.max(d);
                sum += d;
                n += 1;
            }
        }
        Report { closed, manifold_points, euler, volume, valence, share_four, max_off: worst, mean_off: sum / n as f32 }
    }

    fn show(name: &str, o: &Quadded, r: &Report, target: usize) {
        println!(
            "{name}: target {target}, {} polygons ({} quads, {} loose), {:.1}% of faces quads, {:.1}% of triangles in quads, points {} (valence 3:{} 4:{} 5:{} other:{}; {:.0}% four), euler {}, volume {:.3}, off max {:.3} mean {:.4} edge {:.3}, sites {} +{}, capped {} dropped {} split {} open {}",
            o.stats.quads + o.stats.loose, o.stats.quads, o.stats.loose, o.stats.quads as f32 / (o.stats.quads + o.stats.loose) as f32 * 100.0, o.quad_share() * 100.0,
            o.pos.len(), r.valence[3], r.valence[4], r.valence[5], r.valence.iter().sum::<usize>() - r.valence[3] - r.valence[4] - r.valence[5],
            r.share_four * 100.0, r.euler, r.volume, r.max_off, r.mean_off, o.stats.edge, o.stats.sites, o.stats.added, o.stats.capped, o.stats.dropped, o.stats.split, o.stats.open_edges
        );
    }

    fn run(pos: &[Vec3], tris: &[[u32; 3]], sets: &[u16], opts: Options) -> Quadded {
        ctl_run(|c| quadrangulate(&Input { pos, tris, mask: &[], hidden: &[], sets }, &opts, c)).unwrap()
    }

    fn face_share(o: &Quadded) -> f32 {
        o.stats.quads as f32 / (o.stats.quads + o.stats.loose) as f32
    }

    /// What every good result is: one closed manifold skin wound outwards, near the target, hugging the model.
    fn assert_good(name: &str, o: &Quadded, r: &Report, target: usize, euler: i64, share: f32) {
        show(name, o, r, target);
        assert!(r.closed, "{name}: some edge has one side only");
        assert!(r.manifold_points, "{name}: a point has two fans of triangles");
        assert_eq!(r.euler, euler, "{name}: the surface has the wrong shape");
        assert!(r.volume > 0.0, "{name}: wound inwards");
        assert_eq!(o.stats.open_edges, 0);
        let polygons = (o.stats.quads + o.stats.loose) as f32;
        assert!(polygons > target as f32 * 0.7 && polygons < target as f32 * 1.5, "{name}: {polygons} faces for {target} asked");
        assert!(face_share(o) >= share, "{name}: only {:.1}% of the faces are quads", face_share(o) * 100.0);
        assert!(r.max_off < 0.35 * o.stats.edge, "{name}: strays {} from the model", r.max_off);
        assert!(r.share_four > 0.7, "{name}: only {:.0}% of the points have four neighbours", r.share_four * 100.0);
    }

    #[test]
    fn a_ball_comes_out_a_closed_surface_of_mostly_quads() {
        let (pos, tris) = ball(5);
        for target in [300, 800] {
            let o = run(&pos, &tris, &[], Options { target, ..Default::default() });
            let r = analyse(&o, &pos, &tris);
            assert_good("ball", &o, &r, target, 2, 0.9);
            assert!(o.quad_share() > 0.92);
        }
    }

    #[test]
    fn a_cube_keeps_its_corners_and_its_edges_are_loops() {
        let (pos, tris) = cube(24);
        let o = run(&pos, &tris, &[], Options { target: 600, ..Default::default() });
        let r = analyse(&o, &pos, &tris);
        assert_good("cube", &o, &r, 600, 2, 0.82);
        // All eight corners are points.
        for c in 0..8 {
            let corner = Vec3::new(if c & 1 == 0 { -1.0 } else { 1.0 }, if c & 2 == 0 { -1.0 } else { 1.0 }, if c & 4 == 0 { -1.0 } else { 1.0 });
            assert!(o.pos.iter().any(|p| (*p - corner).length() < 1e-3), "corner {corner} is gone");
        }
        // Each of the twelve edges is a chain of the new mesh's edges from corner to corner.
        let mut edges: HashSet<(u32, u32)> = HashSet::new();
        for t in &o.tris {
            for k in 0..3 {
                edges.insert((t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3])));
            }
        }
        for axis in 0..3 {
            for sign in [(-1.0f32, -1.0f32), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
                let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
                let mut on: Vec<(f32, u32)> = o.pos.iter().enumerate().filter(|(_, p)| (p[a] - sign.0).abs() < 1e-3 && (p[b] - sign.1).abs() < 1e-3).map(|(i, p)| (p[axis], i as u32)).collect();
                on.sort_by(|x, y| x.0.total_cmp(&y.0));
                assert!(on.len() >= 4, "edge {axis} {sign:?} has {} points", on.len());
                assert!((on[0].0 + 1.0).abs() < 1e-3 && (on.last().unwrap().0 - 1.0).abs() < 1e-3);
                for w in on.windows(2) {
                    assert!(edges.contains(&(w[0].1.min(w[1].1), w[0].1.max(w[1].1))), "edge {axis} {sign:?} is broken between {} and {}", w[0].0, w[1].0);
                }
            }
        }
    }

    #[test]
    fn a_torus_comes_out_a_closed_surface_with_a_hole() {
        let (pos, tris) = torus(0.4, 120, 48);
        let o = run(&pos, &tris, &[], Options { target: 800, ..Default::default() });
        let r = analyse(&o, &pos, &tris);
        assert_good("torus", &o, &r, 800, 0, 0.88);
    }

    /// The edges that have a different face set each side.
    fn border_edges(o: &Quadded) -> Vec<(u32, u32)> {
        let mut by: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (t, tri) in o.tris.iter().enumerate() {
            for k in 0..3 {
                by.entry((tri[k].min(tri[(k + 1) % 3]), tri[k].max(tri[(k + 1) % 3]))).or_default().push(t);
            }
        }
        let mut out: Vec<(u32, u32)> = by.into_iter().filter(|(_, ts)| ts.len() == 2 && o.sets[ts[0]] != o.sets[ts[1]]).map(|(e, _)| e).collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn a_face_sets_border_becomes_an_edge_loop() {
        let (pos, tris) = ball(5);
        // A band round the middle (two loops) and a round patch up top (one: an eye).
        let sets: Vec<u16> = tris.iter().map(|t| { let c = (pos[t[0] as usize] + pos[t[1] as usize] + pos[t[2] as usize]) / 3.0; if c.z.abs() < 0.2 { 1 } else if c.normalize().dot(Vec3::new(0.0, 0.5, 0.866)) > 0.97 { 2 } else { 0 } }).collect();
        let o = run(&pos, &tris, &sets, Options { target: 700, ..Default::default() });
        let r = analyse(&o, &pos, &tris);
        assert_good("ball with sets", &o, &r, 700, 2, 0.85);
        assert_eq!(o.sets.len(), o.tris.len());
        let border = border_edges(&o);
        // Every point on the border has exactly two border edges: loops, not ragged ends; and a quad stays inside one set.
        let mut degree: HashMap<u32, usize> = HashMap::new();
        for &(a, b) in &border {
            *degree.entry(a).or_default() += 1;
            *degree.entry(b).or_default() += 1;
        }
        assert!(degree.values().all(|&d| d == 2), "the border has loose ends or forks: {:?}", degree.values().filter(|&&d| d != 2).count());
        for (t, &u) in o.pair.iter().enumerate() {
            assert!(u == UNPAIRED || o.sets[t] == o.sets[u as usize], "a quad straddles a border");
        }
        // The loops lie on the model's own borders: every point of one is on an edge between two of the model's sets, within a tenth of a quad.
        let mut model_border: Vec<(Vec3, Vec3)> = Vec::new();
        let mut by: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (t, tri) in tris.iter().enumerate() {
            for k in 0..3 {
                by.entry((tri[k].min(tri[(k + 1) % 3]), tri[k].max(tri[(k + 1) % 3]))).or_default().push(t);
            }
        }
        for (&(a, b), ts) in &by {
            if ts.len() == 2 && sets[ts[0]] != sets[ts[1]] {
                model_border.push((pos[a as usize], pos[b as usize]));
            }
        }
        let mut band = 0;
        let mut patch = 0;
        for p in degree.keys().map(|&v| o.pos[v as usize]) {
            let d = model_border.iter().map(|&(a, b)| (on_segment(p, a, b) - p).length()).fold(f32::MAX, f32::min);
            if d >= 0.1 * o.stats.edge { println!("border point {p} is {d} off ({:.2} of an edge)", d / o.stats.edge); }
            if p.z.abs() < 0.3 { band += 1 } else { patch += 1 }
        }
        let mut hist: HashMap<u16, usize> = HashMap::new();
        for &x in &o.sets { *hist.entry(x).or_default() += 1; }
        println!("set histogram {hist:?}, border edges {}", border.len());
        println!("border points: band {band}, patch {patch}, edge {}", o.stats.edge);
        // Roughly a loop's length over a quad's width: 2 pi 0.98 = 6.2 each for the band's two.
        let want_band = (2.0 * 6.16 / o.stats.edge) as usize;
        assert!(band > want_band * 7 / 10 && band < want_band * 14 / 10, "{band} band points for about {want_band}");
        assert!(patch >= 6, "the patch has {patch} points");
    }

    /// A closed polyline on the ball: a tilted circle (so no latitude of the model's own lies on it), drawn as it would be by hand, a point every so often.
    fn tilted_circle(radius: f32) -> Vec<Vec3> {
        let (u, v) = (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 0.8, 0.6));
        (0..=96).map(|i| { let a = i as f32 / 96.0 * std::f32::consts::TAU; (u * a.cos() + v * a.sin()) * radius }).collect()
    }

    #[test]
    fn a_guide_line_becomes_a_chain_of_edges_along_it() {
        let (pos, tris) = ball(5);
        let guide = tilted_circle(1.0);
        let o = run(&pos, &tris, &[], Options { target: 700, guides: vec![guide.clone()], ..Default::default() });
        let r = analyse(&o, &pos, &tris);
        assert_good("ball with a guide", &o, &r, 700, 2, 0.85);
        // The new points within a fifth of an edge of the guide.
        let near = |q: Vec3| guide.windows(2).map(|w| (on_segment(q, w[0], w[1]) - q).length()).fold(f32::MAX, f32::min);
        let on: HashSet<u32> = (0..o.pos.len() as u32).filter(|&v| near(o.pos[v as usize]) < 0.2 * o.stats.edge).collect();
        // They join up along the new mesh's own edges into one loop: every one has two neighbours on the guide.
        let mut degree: HashMap<u32, usize> = HashMap::new();
        for t in &o.tris {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if a < b && on.contains(&a) && on.contains(&b) {
                    *degree.entry(a).or_default() += 1;
                    *degree.entry(b).or_default() += 1;
                }
            }
        }
        // (A quad's diagonal is an edge of the triangles too, so a chain point can have a third where a diagonal runs along it; the loop is the points with two or more.)
        let chain = degree.values().filter(|&&d| d >= 2).count();
        let want = (std::f32::consts::TAU / o.stats.edge) as usize;
        println!("guide: {chain} chain points for about {want}, edge {}", o.stats.edge);
        assert!(chain * 10 >= want * 8 && chain <= want * 14 / 10, "{chain} points along the guide, about {want} expected");
        assert!(degree.values().all(|&d| d >= 2), "the chain has loose ends");
        // Without the guide nothing runs along it: the loop is a guide's doing.
        let free = run(&pos, &tris, &[], Options { target: 700, ..Default::default() });
        let free_on = (0..free.pos.len()).filter(|&v| near(free.pos[v]) < 0.2 * free.stats.edge).count();
        assert!(free_on * 2 < chain, "{free_on} points are on the guide without it, {chain} with");
    }

    #[test]
    fn a_denser_face_set_gets_more_quads() {
        let (pos, tris) = ball(5);
        let sets: Vec<u16> = tris.iter().map(|t| { let c = (pos[t[0] as usize] + pos[t[1] as usize] + pos[t[2] as usize]) / 3.0; if c.z > 0.0 { 1 } else { 0 } }).collect();
        let flat = run(&pos, &tris, &sets, Options { target: 600, ..Default::default() });
        let fine = run(&pos, &tris, &sets, Options { target: 600, density: vec![(1, 2.0)], ..Default::default() });
        let count = |o: &Quadded, up: bool| o.tris.iter().filter(|t| { let c = (o.pos[t[0] as usize] + o.pos[t[1] as usize] + o.pos[t[2] as usize]) / 3.0; (c.z > 0.05) == up && (c.z.abs() > 0.05) }).count() as f32;
        let (a_up, a_down) = (count(&flat, true), count(&flat, false));
        let (b_up, b_down) = (count(&fine, true), count(&fine, false));
        println!("flat {a_up}/{a_down}, fine {b_up}/{b_down}");
        assert!((a_up / a_down - 1.0).abs() < 0.2, "even to begin with");
        // Twice as many quads across is four times the quads in the area.
        assert!(b_up / b_down > 2.6 && b_up / b_down < 6.0, "the finer half has {}x the faces", b_up / b_down);
        let r = analyse(&fine, &pos, &tris);
        assert!(r.closed && r.manifold_points && r.euler == 2);
    }

    #[test]
    fn a_mask_asks_for_finer_quads_where_it_is_and_the_hidden_carry_across() {
        let (pos, tris) = ball(5);
        let mask: Vec<f32> = pos.iter().map(|p| if p.z > 0.0 { 1.0 } else { 0.0 }).collect();
        // The southern triangles are hidden.
        let mut hidden = vec![0u64; tris.len().div_ceil(64)];
        for (t, tri) in tris.iter().enumerate() {
            if tri.iter().map(|&v| pos[v as usize].y).sum::<f32>() < -0.3 {
                hidden[t / 64] |= 1 << (t % 64);
            }
        }
        let opts = Options { target: 600, mask_density: 2.0, ..Default::default() };
        let o = ctl_run(|c| quadrangulate(&Input { pos: &pos, tris: &tris, mask: &mask, hidden: &hidden, sets: &[] }, &opts, c)).unwrap();
        let count = |up: bool| o.tris.iter().filter(|t| { let c = (o.pos[t[0] as usize] + o.pos[t[1] as usize] + o.pos[t[2] as usize]) / 3.0; (c.z > 0.05) == up && c.z.abs() > 0.05 }).count() as f32;
        println!("masked {} unmasked {}", count(true), count(false));
        assert!(count(true) / count(false) > 2.5, "the masked half has {}x the faces", count(true) / count(false));
        let r = analyse(&o, &pos, &tris);
        assert!(r.closed && r.manifold_points && r.euler == 2);
        // Hidden bits go across by the old triangle nearest each new one: a new triangle is hidden when it sits where the old ones were.
        let bits = crate::hide::gather_bits(&hidden, &o.tri_from);
        let hid = |t: usize| bits[t / 64] >> (t % 64) & 1 == 1;
        let (mut wrong, mut total) = (0, 0);
        for (t, tri) in o.tris.iter().enumerate() {
            let c = (o.pos[tri[0] as usize] + o.pos[tri[1] as usize] + o.pos[tri[2] as usize]) / 3.0;
            if c.y.abs() > 0.5 {
                total += 1;
                wrong += (hid(t) != (c.y < 0.0)) as usize;
            }
        }
        assert!(total > 100 && wrong == 0, "{wrong} of {total} triangles took the wrong hidden bit");
    }

    #[test]
    fn an_open_model_keeps_its_rim() {
        let (pos, all) = ball(5);
        let tris: Vec<[u32; 3]> = all.into_iter().filter(|t| t.iter().map(|&v| pos[v as usize].z).sum::<f32>() > 0.0).collect();
        let o = run(&pos, &tris, &[], Options { target: 300, ..Default::default() });
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in &o.tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        assert!(dir.values().all(|&n| n == 1), "an edge is used twice the same way");
        let rim: Vec<(u32, u32)> = dir.keys().copied().filter(|&(a, b)| !dir.contains_key(&(b, a))).collect();
        assert!(rim.len() >= 8, "the rim has {} edges", rim.len());
        // The rim is the model's: every point of it is on one of the model's own boundary edges.
        let mut count: HashMap<(u32, u32), u32> = HashMap::new();
        for t in &tris {
            for k in 0..3 {
                *count.entry((t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3]))).or_default() += 1;
            }
        }
        let boundary: Vec<(Vec3, Vec3)> = count.iter().filter(|(_, n)| **n == 1).map(|((a, b), _)| (pos[*a as usize], pos[*b as usize])).collect();
        for &(a, b) in &rim {
            for v in [a, b] {
                let p = o.pos[v as usize];
                let d = boundary.iter().map(|&(x, y)| (on_segment(p, x, y) - p).length()).fold(f32::MAX, f32::min);
                assert!(d < 0.05 * o.stats.edge, "a rim point is {d} off the model's rim");
            }
        }
        assert!(o.quad_share() > 0.8, "{:.0}% in quads", o.quad_share() * 100.0);
        // The rim is one loop (every point on it has one edge out).
        let mut out_of: HashMap<u32, u32> = HashMap::new();
        for &(a, b) in &rim {
            assert!(out_of.insert(a, b).is_none(), "two rim edges leave point {a}");
        }
    }

    #[test]
    fn the_pairing_reads_back_as_quads_and_loose_triangles() {
        let (pos, tris) = ball(4);
        let o = run(&pos, &tris, &[], Options { target: 150, ..Default::default() });
        let quads = o.quads();
        let loose = o.loose();
        assert_eq!(quads.len() * 2 + loose.len(), o.tris.len());
        assert_eq!(quads.len(), o.stats.quads);
        for (t, &u) in o.pair.iter().enumerate() {
            if u != UNPAIRED {
                assert_eq!(o.pair[u as usize], t as u32, "the pairing isn't mutual");
            }
        }
        // A quad's four corners are four points, and it is wound the way its triangles are (its normal agrees with theirs).
        for q in &quads {
            let mut s = *q;
            s.sort_unstable();
            assert!(s.windows(2).all(|w| w[0] != w[1]));
            let p = q.map(|v| o.pos[v as usize]);
            let n = (p[2] - p[0]).cross(p[3] - p[1]);
            assert!(n.dot((p[0] + p[1] + p[2] + p[3]) / 4.0) > 0.0, "a quad faces inwards");
        }
        // Everything that came with the triangles is the right length, and points to something real.
        assert_eq!(o.tri_from.len(), o.tris.len());
        assert_eq!(o.source.len(), o.pos.len());
        assert!(o.tri_from.iter().all(|&t| (t as usize) < tris.len()));
        for c in &o.source {
            assert!((c.tri as usize) < tris.len());
            assert!((c.bary.iter().sum::<f32>() - 1.0).abs() < 1e-3);
        }
        // The copy the exporter asks for gives the same pairing.
        let (p2, t2, pair2) = ctl_run(|c| quad_copy(&pos, &tris, 150, c)).unwrap();
        assert_eq!((p2.len(), t2.len()), (o.pos.len(), o.tris.len()));
        assert_eq!(quads_of(&t2, &pair2).len(), quads.len());
    }

    #[test]
    fn cancelling_stops_it() {
        let (pos, tris) = ball(5);
        let input = Input { pos: &pos, tris: &tris, mask: &[], hidden: &[], sets: &[] };
        let cancel = AtomicBool::new(true);
        let early = quadrangulate(&input, &Options::default(), &Ctl { say: &|_| {}, cancel: &cancel });
        assert!(matches!(early, Err(Stop::Cancelled)));
        // And half way: the flag goes up once the progress passes a half.
        let cancel = AtomicBool::new(false);
        let say = |f: f32| if f > 0.5 { cancel.store(true, std::sync::atomic::Ordering::Relaxed) };
        let mid = quadrangulate(&input, &Options::default(), &Ctl { say: &say, cancel: &cancel });
        assert!(matches!(mid, Err(Stop::Cancelled)));
    }

    #[test]
    fn a_model_too_small_says_so() {
        let tris = vec![[0, 1, 2], [0, 2, 3]];
        let pos = vec![Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0), Vec3::Y];
        let r = ctl_run(|c| quadrangulate(&Input { pos: &pos, tris: &tris, mask: &[], hidden: &[], sets: &[] }, &Options::default(), c));
        assert!(matches!(r, Err(Stop::Failed(_))));
    }

    #[test]
    #[ignore = "timing: cargo test --release retopo::tests::timing -- --ignored --nocapture"]
    fn timing_on_two_hundred_thousand_triangles() {
        let (pos, tris) = torus(0.4, 400, 250);
        println!("{} triangles", tris.len());
        for target in [2000, 8000, 30000] {
            let stages = std::sync::Mutex::new(Vec::<(f32, std::time::Instant)>::new());
            let say = |f: f32| stages.lock().unwrap().push((f, std::time::Instant::now()));
            let cancel = AtomicBool::new(false);
            let t = std::time::Instant::now();
            let o = quadrangulate(&Input { pos: &pos, tris: &tris, mask: &[], hidden: &[], sets: &[] }, &Options { target, ..Default::default() }, &Ctl { say: &say, cancel: &cancel }).unwrap();
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            let r = analyse(&o, &pos, &tris);
            show("200k", &o, &r, target);
            let st = stages.lock().unwrap();
            let marks: Vec<String> = [0.03, 0.62, 0.68, 0.78, 0.82, 0.93].iter().map(|&m| st.iter().find(|s| s.0 >= m).map_or("-".to_string(), |s| format!("{m}:{:.0}ms", s.1.duration_since(t).as_secs_f32() * 1000.0))).collect();
            println!("200k to {target}: {ms:.0} ms total; progress marks {}", marks.join(" "));
            assert!(r.closed && r.manifold_points && r.euler == 0);
        }
    }

    // ---- the pairing kept past the window (task 161) ----

    /// The undirected edges of the triangles that the wireframe would draw: every edge of every triangle but the ones `flags` hides.
    fn drawn_edges(tris: &[[u32; 3]], flags: &[u32]) -> HashSet<(u32, u32)> {
        let mut out = HashSet::new();
        for (t, tri) in tris.iter().enumerate() {
            for c in 0..3 {
                // The edge opposite corner `c` runs between the other two.
                if flags[t] >> c & 1 == 1 {
                    continue;
                }
                let (a, b) = (tri[(c + 1) % 3], tri[(c + 2) % 3]);
                out.insert((a.min(b), a.max(b)));
            }
        }
        out
    }

    #[test]
    fn the_wireframe_hides_exactly_the_shared_diagonals() {
        let (_, tris, pair) = sample_quads();
        assert!(is_pairing(&tris, &pair));
        let flags = diagonal_flags(&tris, &pair, &|_| false, false);
        assert_eq!(flags.len(), tris.len() + 1, "one word a triangle and one more");
        // Each pair's diagonal, found from the quads: the two points of the pair's shared edge are the quad's first and third.
        let diagonals: HashSet<(u32, u32)> = fan_quads(&tris, &pair).iter().map(|q| (q[0].min(q[2]), q[0].max(q[2]))).collect();
        assert_eq!(diagonals.len(), quads_of(&tris, &pair).len(), "each quad has its own diagonal");
        let everything = drawn_edges(&tris, &vec![0; tris.len() + 1]);
        let drawn = drawn_edges(&tris, &flags);
        let hidden: HashSet<(u32, u32)> = everything.difference(&drawn).copied().collect();
        assert_eq!(hidden, diagonals, "the edges left out are the diagonals and nothing else");
        // A triangle with no partner has all three edges, and a pair's two halves each lose the one edge they share.
        for (t, &u) in pair.iter().enumerate() {
            assert_eq!(flags[t].count_ones(), if u == UNPAIRED { 0 } else { 1 }, "triangle {t}");
            assert!(flags[t] < 8);
        }
        // Every quad still has its four sides drawn.
        for q in fan_quads(&tris, &pair) {
            for k in 0..4 {
                let (a, b) = (q[k], q[(k + 1) % 4]);
                assert!(drawn.contains(&(a.min(b), a.max(b))), "the side {a}-{b} of a quad is missing");
            }
        }
    }

    #[test]
    fn a_hidden_half_leaves_its_partner_with_its_diagonal_as_a_rim_and_a_packed_list_leaves_the_hidden_out() {
        let (_, tris, pair) = sample_quads();
        let t = pair.iter().position(|&p| p != UNPAIRED).unwrap();
        let u = pair[t] as usize;
        let hidden = |x: usize| x == t;
        let slots = diagonal_flags(&tris, &pair, &hidden, false);
        assert_eq!((slots[t], slots[u]), (0, 0), "the diagonal of a quad with a hidden half is a rim, so it is drawn");
        assert_eq!(slots.len(), tris.len() + 1, "slot for slot: a hidden triangle is a blank word");
        let packed = diagonal_flags(&tris, &pair, &hidden, true);
        assert_eq!(packed.len(), tris.len(), "packed to the shown ones, and the one more");
        let whole = diagonal_flags(&tris, &pair, &|_| false, false);
        let mut expect: Vec<u32> = whole[..tris.len()].iter().enumerate().filter(|(x, _)| *x != t).map(|(x, w)| if x == u { 0 } else { *w }).collect();
        expect.push(0);
        assert_eq!(packed, expect);
    }

    #[test]
    fn a_quad_written_as_a_fan_reads_back_as_its_two_triangles() {
        let (_, tris, pair) = sample_quads();
        let canon = |t: [u32; 3]| { let k = (0..3).min_by_key(|&k| t[k]).unwrap(); [t[k], t[(k + 1) % 3], t[(k + 2) % 3]] };
        let mut back: Vec<[u32; 3]> = Vec::new();
        for q in fan_quads(&tris, &pair) {
            back.extend([[q[0], q[1], q[2]], [q[0], q[2], q[3]]]);
        }
        back.extend(tris.iter().zip(&pair).filter(|(_, p)| **p == UNPAIRED).map(|(t, _)| *t));
        let mut want: Vec<[u32; 3]> = tris.iter().map(|&t| canon(t)).collect();
        let mut got: Vec<[u32; 3]> = back.into_iter().map(canon).collect();
        want.sort();
        got.sort();
        assert_eq!(got, want, "the same triangles, wound the same way");
    }

    #[test]
    fn a_pairing_is_checked_and_follows_the_triangles_only_while_they_are_the_same() {
        let (_, tris, pair) = sample_quads();
        let tris = Arc::new(tris);
        let q = Quads::new(tris.clone(), Arc::new(pair.clone())).expect("a pairing");
        assert!(q.count() > 50);
        assert!(q.holds(&tris), "the same list");
        assert!(q.holds(&Arc::new((*tris).clone())), "a copy of the same triangles");
        let mut changed = (*tris).clone();
        changed.swap(0, 1);
        assert!(!q.holds(&Arc::new(changed)), "other triangles");
        assert!(!q.holds(&Arc::new(tris[..tris.len() - 1].to_vec())), "fewer triangles");
        // Not a pairing: too short, a pair that isn't mutual, two triangles that share no edge.
        assert!(Quads::new(tris.clone(), Arc::new(pair[..10].to_vec())).is_none());
        let mut broken = pair.clone();
        let t = broken.iter().position(|&p| p != UNPAIRED).unwrap();
        let u = broken[t] as usize;
        broken[u] = UNPAIRED;
        assert!(!is_pairing(&tris, &broken), "a one-way pair");
        let far = (0..tris.len()).find(|&x| x != t && x != u && !tris[x].iter().any(|v| tris[t].contains(v))).unwrap();
        let mut stranger = vec![UNPAIRED; tris.len()];
        stranger[t] = far as u32;
        stranger[far] = t as u32;
        assert!(!is_pairing(&tris, &stranger), "two triangles that touch nowhere");
        assert!(Quads::new(tris.clone(), Arc::new(vec![UNPAIRED; tris.len()])).is_none(), "no pair in it");
    }

    #[test]
    fn written_in_pair_order_each_quads_halves_are_neighbours_and_nothing_is_lost() {
        let (_, tris, pair) = sample_quads();
        let order = paired_order(&pair, tris.len());
        assert_eq!(order.len(), tris.len());
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert!(sorted.iter().enumerate().all(|(i, &t)| t as usize == i), "a permutation");
        let mut place = vec![0usize; tris.len()];
        for (at, &t) in order.iter().enumerate() {
            place[t as usize] = at;
        }
        for (t, &u) in pair.iter().enumerate() {
            if u != UNPAIRED {
                assert_eq!(place[t].abs_diff(place[u as usize]), 1, "the halves of the quad of {t} are side by side");
            }
        }
        // A pairing of the wrong length leaves the order as it was.
        assert_eq!(paired_order(&pair[..5], tris.len()), (0..tris.len() as u32).collect::<Vec<_>>());
    }
}
