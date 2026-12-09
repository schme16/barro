//! The game export pair: for each part of the model a low mesh with game UVs and its high, written so Umber's high-to-low bake matches them by name.
//!
//! **What comes out.** Two files beside each other, `name_low.glb` and `name_high.glb`. The low has a node for each part, called `<part>`, with points, normals,
//! UVs (all the parts packed into one 0 to 1 square, so one set of maps covers them) and the painted colour (`COLOR_0`) if there is some. The high has the same
//! parts as `<part>_high`, with points, normals and colour. Umber takes the name without its `_low` or `_high` ending, so `Arm` bakes only from `Arm_high` and
//! a finger never picks up its neighbour's detail. Part names are made safe for that (no `.001` ending, none ending in a marker Umber would strip, no two
//! alike), so the match can't go wrong from the names alone.
//!
//! **A part** is an object, or, with face sets, each face set of an object (`Arm_set2`, with what is in no set as `Arm_rest`).
//!
//! **The high** is the sculpt as it is, or the top level of its levels (`multires.rs`) stepped up to on the worker. Its normals are split at folds past [`CREASE`]
//! (`io::baking::split_normals`) so a hard edge stays hard in its file; the low's are smooth.
//!
//! **The low** is one of: a level of the multires (the same level for every object, never above the high), a decimate of the high (`decimate.rs`: edges and
//! the borders of face sets kept sharp, so the parts' outlines hold), or whatever a [`LowMaker`] makes. The last is the hook for a retopology: it gets the
//! high and gives back a triangle mesh (a quad mesh is split first), and nothing else here needs to change. A low that has no face sets takes each triangle's
//! from the nearest triangle of the high, and one that has no colour takes it from the nearest place on the high (`colour::carry_nearest`).
//!
//! **The UVs** come from the one unwrap Barro has (`rebake::unwrap`), grown to respect seams: a chart never crosses the border between two face sets (even when
//! the sets stay together as one part), nor an edge named in [`Seams`](crate::rebake::Seams). All the parts' charts are packed together at one size, so the
//! texels are the same size on every part. The edges named are the **seam lines** drawn on the model with the Lines tool (`lines.rs`): each is a path of the
//! high's edges, so it is laid on the low by where it runs (`lines::snap`: each stretch of it within a couple of the low's edges is joined by the shortest edge
//! path between the low's nearest points), and a stretch of it that isn't near a part's low is left to the part it is near.
//!
//! **The budget** of a thinned low is for all the objects together. [`share_budget`] gives each object a share by how many triangles its high has, but no object
//! goes under `min_tris` (for each part it will be split into: a small pupil keeps a pupil's worth), an object named in `budgets` gets exactly the count it names,
//! and the rest share what is left, so the total stays as near the one asked for as the floors allow.
//!
//! **The size** is the scene's unit read as metres, or a unit of its own, or the whole model's height asked for in metres ([`Size`]), and both files get the same one.
//!
//! **Exploded**, each part (its low and its high together, by the same amount) is moved away from the middle of the model until its box clears every other,
//! so a baker that ignores names can't catch a neighbour's surface. Left in place, the names alone do the matching.
//!
//! Nothing here touches the window or the GPU: the app takes a [`Scene`] (a copy of the objects) and a worker calls [`export`].

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use glam::Vec3;
use rayon::prelude::*;

use crate::decimate::{self, Target};
use crate::io::{Progress, Scene};
use crate::mesh::{SculptMesh, is_blank};
use crate::multires::{self, Source};
use crate::rebake::{self, Seams};
use crate::uvislands;
use crate::remesh::{Ctl, Stop};
use crate::units::Unit;

/// What a part of the model is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parts {
    /// An object is a part.
    Objects,
    /// Each face set of an object is a part (an object with no face sets is one part, as with `Objects`).
    FaceSets,
}

/// Where the high comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighFrom {
    /// The level on screen, as sculpted.
    Sculpt,
    /// The top level of the model's levels (the sculpt itself when it has none).
    TopLevel,
}

/// Where the low comes from.
#[derive(Clone)]
pub enum LowFrom {
    /// A level of the multires, counted from 0 (a model without levels, or a level that isn't below the high, is thinned to a quarter instead, and says so).
    Level(usize),
    /// The high thinned (`decimate.rs`). `Target::Tris` is for all the objects together, shared out by how many triangles each high has.
    Decimate(Target),
    /// Whatever a retopology (or anything else) makes of the high.
    Made(Arc<dyn LowMaker>),
}

/// A way to make a low mesh from a high one, which is where a quad retopology plugs in. It runs on a worker, for one object at a time (its whole surface,
/// face sets and colour in the high's own numbering). It gives back triangles; the face sets and colour are optional (see the module's note).
pub trait LowMaker: Send + Sync {
    /// What to call it in a message.
    #[allow(dead_code)] // for a message, when a maker has something to say
    fn name(&self) -> String;
    fn make(&self, high: &Piece, ctl: &Ctl) -> Result<Piece, Stop>;
    /// The same for the object called `name`, which a maker may give a count of its own; by default it is the same as [`make`](LowMaker::make).
    fn make_named(&self, _name: &str, high: &Piece, ctl: &Ctl) -> Result<Piece, Stop> {
        self.make(high, ctl)
    }
}

/// What the person chose.
#[derive(Clone)]
pub struct Options {
    pub parts: Parts,
    pub high: HighFrom,
    pub low: LowFrom,
    /// Move the parts apart, leaving this share of each part's own size between boxes; `None` leaves them where they stand.
    pub explode: Option<f32>,
    /// How many texels the maps are on a side (the UVs are packed with room for that).
    pub side: u32,
    /// A chart stops at the border between two face sets.
    pub sets_as_seams: bool,
    /// A chart stops along the seam lines drawn on the model (`lines.rs`), laid on the low by where they run.
    pub seam_lines: bool,
    /// About how many UV islands the whole low is cut into (parts that are separate pieces get one each at least), laid flat with as little stretch as they
    /// go and packed tight (`uvislands.rs`); 0 grows charts only while a triangle faces about the way its chart does (`rebake::unwrap_seamed`: many small ones).
    pub islands: usize,
    /// Leave out the triangles that are hidden.
    pub visible_only: bool,
    /// The scene's unit, and the file's (glTF says metres).
    pub from: Unit,
    pub to: Unit,
    /// How big the model comes out in the file.
    pub size: Size,
    /// A thinned low gives no object (or, with face sets as parts, no part of one) fewer triangles than this, unless its high has fewer.
    pub min_tris: usize,
    /// Triangles (or, for a quad retopology, quads) for the objects named (any case), taken out of the budget before the rest is shared.
    pub budgets: Vec<(String, usize)>,
}

/// How big the model comes out in the files.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    /// One scene unit is what the scene says (`Options::from`), as the ordinary glTF export does: a model 3 across in a scene of millimetres is 3 mm.
    Scene,
    /// One scene unit is this, whatever the scene says.
    Unit(Unit),
    /// The model is this many metres from its lowest point to its highest, whatever its units (the size of the model's y).
    Height(f32),
}

impl Default for Options {
    fn default() -> Options {
        Options { parts: Parts::Objects, high: HighFrom::TopLevel, low: LowFrom::Decimate(Target::Tris(10_000)), explode: None, side: 2048, sets_as_seams: true, seam_lines: true, islands: 10, visible_only: true, from: Unit::Mm, to: Unit::M, size: Size::Scene, min_tris: 200, budgets: Vec::new() }
    }
}

/// A mesh as the pair works with it: points and triangles that are all live and all used, a face set for each triangle and a colour for each point
/// (either empty for none), and which triangle is the other half of each one's quad (`retopo::Quads`; empty for none), which a quad retopology's low carries
/// so the export keeps each quad's two triangles together.
#[derive(Clone, Default, Debug)]
pub struct Piece {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    pub sets: Vec<u16>,
    pub colour: Vec<u32>,
    pub pair: Vec<u32>,
}

impl Piece {
    /// The triangles `keep` says yes to (and are not empty slots), the points they use renumbered in order, the sets and colours following. A pair whose halves
    /// are both kept stays a pair, at their new numbers; one that lost a half is a triangle on its own.
    pub fn tidy(pos: &[Vec3], tris: &[[u32; 3]], sets: &[u16], colour: &[u32], pair: &[u32], keep: impl Fn(usize) -> bool) -> Piece {
        let live: Vec<usize> = (0..tris.len()).filter(|&t| !is_blank(tris[t]) && keep(t)).collect();
        let mut remap = vec![u32::MAX; pos.len()];
        let mut out = Piece::default();
        let (with_sets, with_colour) = (sets.len() == tris.len(), colour.len() == pos.len());
        let new_at: Option<Vec<u32>> = (pair.len() == tris.len()).then(|| {
            let mut at = vec![u32::MAX; tris.len()];
            for (n, &t) in live.iter().enumerate() {
                at[t] = n as u32;
            }
            at
        });
        for &t in &live {
            let mut tri = tris[t];
            for c in &mut tri {
                if remap[*c as usize] == u32::MAX {
                    remap[*c as usize] = out.pos.len() as u32;
                    out.pos.push(pos[*c as usize]);
                    if with_colour {
                        out.colour.push(colour[*c as usize]);
                    }
                }
                *c = remap[*c as usize];
            }
            out.tris.push(tri);
            if with_sets {
                out.sets.push(sets[t]);
            }
            if let Some(at) = &new_at {
                out.pair.push(if pair[t] == crate::retopo::UNPAIRED { u32::MAX } else { at[pair[t] as usize] });
            }
        }
        out
    }

    /// The triangles `keep` says yes to, as a piece of their own.
    pub fn select(&self, keep: impl Fn(usize) -> bool) -> Piece {
        Piece::tidy(&self.pos, &self.tris, &self.sets, &self.colour, &self.pair, keep)
    }

    #[cfg(test)]
    pub fn area(&self) -> f32 {
        self.tris.par_iter().map(|t| { let [a, b, c] = t.map(|i| self.pos[i as usize]); (b - a).cross(c - a).length() * 0.5 }).sum()
    }

    /// The box round it, or nothing for no points.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        (!self.pos.is_empty()).then(|| self.pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| (lo.min(*p), hi.max(*p))))
    }

    /// The face sets that have a triangle here.
    fn set_ids(&self) -> BTreeSet<u16> {
        self.sets.iter().copied().collect()
    }

    /// Moved by `m` (a mirrored placement turns the triangles round again, so they still face out).
    fn placed(&mut self, m: glam::Affine3A) {
        for p in &mut self.pos {
            *p = m.transform_point3(*p);
        }
        if m.matrix3.determinant() < 0.0 {
            for t in &mut self.tris {
                t.swap(1, 2);
            }
        }
    }
}

/// One part of the export: its low with the UVs, and its high.
pub struct Part {
    /// What the low is called; the high is this with `_high` after it.
    pub name: String,
    pub low: Piece,
    /// Three UVs for each triangle of the low (glTF's way up).
    pub uv: Vec<[f32; 2]>,
    pub high: Piece,
}

/// What [`build`] made.
pub struct Built {
    pub parts: Vec<Part>,
    /// How many charts the UVs came to, and how much of the square they cover.
    pub charts: usize,
    pub coverage: f32,
    /// How much the worst triangle of the low's UVs stretches the surface, and the average by area (1 is none, 2 is a texel twice too coarse or too fine one way).
    pub worst_stretch: f32,
    pub mean_stretch: f32,
    /// Things the person should know (a level that wasn't there, a part that lost its low).
    pub notes: Vec<String>,
}

fn failed(e: impl std::fmt::Display) -> Stop {
    Stop::Failed(format!("{e:#}"))
}

// ---------------------------------------------------------------------------------------------
// The levels

/// An object's mesh stepped between its levels, on the worker, as the window's own steps do (`multires::raise` and `lower`).
struct Stepper {
    mesh: SculptMesh,
}

impl Stepper {
    fn new(s: &Scene) -> Result<Stepper> {
        let mut mesh = SculptMesh::from_shared(s.pos.clone(), s.tris.clone());
        if !s.colour.is_empty() {
            mesh.colour.install(s.colour.to_vec());
        }
        let n = mesh.pos.len();
        if !s.hidden.is_empty() {
            mesh.hide.install(s.hidden.to_vec(), &mesh.tris, &mesh.adj, n);
        }
        if !s.sets.is_empty() {
            mesh.sets.install(s.sets.to_vec(), &mesh.tris, &mesh.adj, n);
        }
        if let Some(m) = &s.multires {
            m.check(n, mesh.tris.len())?;
            mesh.multi = Some(m.clone());
        }
        Ok(Stepper { mesh })
    }

    fn level(&self) -> usize {
        self.mesh.multi.as_ref().map_or(0, |m| m.current)
    }

    fn top(&self) -> usize {
        self.mesh.multi.as_ref().map_or(0, |m| m.top())
    }

    /// Steps up or down, one level at a time, to `to`.
    fn go(&mut self, to: usize, say: &(dyn Fn(f32) + Sync)) -> Result<()> {
        while self.level() != to {
            let m = &self.mesh;
            let src = Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: &[], colour: m.colour.values(), hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() };
            let next = if self.level() < to { multires::raise(&src, say)? } else { multires::lower(&src, say)? };
            self.mesh = next;
        }
        Ok(())
    }

    /// The mesh as it is now, without what is empty or (when asked) hidden.
    fn piece(&self, visible_only: bool) -> Piece {
        let m = &self.mesh;
        let hidden = if visible_only { m.hide.bits().clone() } else { Arc::default() };
        Piece::tidy(&m.pos, &m.tris, m.sets.ids(), m.colour.values(), &[], |t| !hidden.get(t >> 6).is_some_and(|w| w >> (t & 63) & 1 == 1))
    }
}

// ---------------------------------------------------------------------------------------------
// Making the lows

/// Each triangle of `low` in the face set of the high's triangle nearest its middle.
pub fn sets_from_nearest(high: &Piece, low: &Piece) -> Vec<u16> {
    if high.sets.len() != high.tris.len() {
        return Vec::new();
    }
    let tree = crate::bvh::Bvh::build(&high.pos, &high.tris);
    low.tris
        .par_iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| low.pos[i as usize]);
            tree.nearest((a + b + c) / 3.0, f32::INFINITY, |_| false).map_or(0, |n| high.sets[n.tri as usize])
        })
        .collect()
}

/// How sharp a fold has to be (in degrees) for the thinning to hold its edge: sculpted detail is full of small folds that would hold the low at many times the triangles asked for, so only a hard-surface corner counts.
const CREASE: f32 = 70.0;

/// The high thinned to `target`, with its face sets and colour carried across.
fn decimated(high: &Piece, target: Target, ctl: &Ctl) -> Result<Piece, Stop> {
    let input = decimate::Input { pos: &high.pos, tris: &high.tris, mask: &[], hidden: &[], sets: &high.sets };
    let done = decimate::decimate(&input, &decimate::Options { target, crease_deg: CREASE, ..Default::default() }, ctl)?;
    let sets = if high.sets.is_empty() { Vec::new() } else { crate::faceset::gather_ids(&high.sets, &done.tri_from) };
    let colour = crate::colour::carry_remesh(&high.colour, &high.tris, &done.source);
    Ok(Piece::tidy(&done.pos, &done.tris, &sets, &colour, &[], |_| true))
}

/// Gives a low the face sets and colour it lacks from the high.
fn dress(high: &Piece, mut low: Piece) -> Piece {
    if low.sets.len() != low.tris.len() {
        low.sets = sets_from_nearest(high, &low);
    }
    if low.colour.len() != low.pos.len() {
        low.colour = crate::colour::carry_nearest(&[(&high.pos, &high.tris, &high.colour)], &low.pos);
    }
    low
}

/// One object on its way to the pair: its name and its high (and a low, when it came from a level).
struct Object {
    name: String,
    high: Piece,
    low: Option<Piece>,
    /// The seam lines drawn on it, as polylines in space where the object stands.
    seams: Vec<Vec<Vec3>>,
}

fn objects_of(scene: &Scene, opts: &Options, ctl: &Ctl, notes: &mut Vec<String>) -> Result<Vec<Object>, Stop> {
    let all: Vec<&Scene> = std::iter::once(scene).chain(scene.more.iter()).collect();
    let mut out = Vec::new();
    for (k, s) in all.iter().enumerate() {
        ctl.check()?;
        let name = if k == 0 && !s.props.name.is_empty() { s.props.name.clone() } else { s.name.clone() };
        let name = if name.is_empty() { format!("Object{}", k + 1) } else { name };
        let share = (k as f32 / all.len() as f32, (k + 1) as f32 / all.len() as f32);
        let say = |f: f32| (ctl.say)(0.4 * (share.0 + (share.1 - share.0) * f));
        let mut stepper = Stepper::new(s).map_err(|e| failed(format!("{name}: {e}")))?;
        let to = match opts.high {
            HighFrom::TopLevel => stepper.top(),
            HighFrom::Sculpt => stepper.level(),
        };
        stepper.go(to, &say).map_err(|e| failed(format!("{name}: {e}")))?;
        let mut high = stepper.piece(opts.visible_only);
        let mut low = None;
        if let LowFrom::Level(n) = &opts.low {
            if *n < to {
                stepper.go(*n, &say).map_err(|e| failed(format!("{name}: {e}")))?;
                low = Some(stepper.piece(opts.visible_only));
            } else {
                notes.push(format!("{name} has no level below its high, so its low was thinned to a quarter of the high instead"));
            }
        }
        let m = glam::Affine3A::from_cols_array(&s.props.transform);
        high.placed(m);
        if let Some(l) = &mut low {
            l.placed(m);
        }
        if high.tris.is_empty() {
            notes.push(format!("{name} has nothing to write (all of it is hidden), so it was left out"));
            continue;
        }
        // The seam lines, where the object stands (its lines were drawn on the model in its own space).
        let seams = if opts.seam_lines { s.lines.iter().filter(|l| l.purpose == crate::lines::Purpose::Seam).map(|l| l.stood().into_iter().map(|p| m.transform_point3(p)).collect()).collect() } else { Vec::new() };
        out.push(Object { name, high, low, seams });
    }
    if out.is_empty() {
        return Err(failed("there is nothing to write: every triangle is hidden or left out"));
    }
    Ok(out)
}

/// Shares `total` triangles out among objects whose highs have `highs` triangles. An object in `fixed` gets that many (no more than its high has); the rest
/// share what is left by the size of their highs, except that none goes under its `floors` entry (or its high, when that has fewer) and none goes over its high,
/// and what that takes from or gives to the others is shared out again among them until it settles. The shares add to `total` when the floors and fixed counts
/// leave room for that, and to a little more when they don't.
pub fn share_budget(total: usize, highs: &[usize], floors: &[usize], fixed: &[Option<usize>]) -> Vec<usize> {
    let n = highs.len();
    let mut out = vec![0usize; n];
    let mut pinned = vec![false; n];
    let mut left = total as f64;
    for i in 0..n {
        if let Some(f) = fixed.get(i).copied().flatten() {
            out[i] = f.min(highs[i]);
            pinned[i] = true;
            left -= out[i] as f64;
        }
    }
    let floor = |i: usize| floors.get(i).copied().unwrap_or(0).min(highs[i]);
    loop {
        let weight: f64 = (0..n).filter(|&i| !pinned[i]).map(|i| highs[i] as f64).sum();
        if weight <= 0.0 {
            break;
        }
        let ideal = |i: usize| left.max(0.0) * highs[i] as f64 / weight;
        // The ones the shares would put under their floor are held at it first; then, with what that leaves, the ones over their high are held at that.
        let low: Vec<usize> = (0..n).filter(|&i| !pinned[i] && ideal(i) < floor(i) as f64).collect();
        let over: Vec<usize> = if low.is_empty() { (0..n).filter(|&i| !pinned[i] && ideal(i) > highs[i] as f64).collect() } else { Vec::new() };
        if low.is_empty() && over.is_empty() {
            // Settled: whole numbers that add up, the largest remainders taking the spare ones.
            let free: Vec<usize> = (0..n).filter(|&i| !pinned[i]).collect();
            let want = left.max(0.0).round() as usize;
            let mut given = 0;
            for &i in &free {
                out[i] = ideal(i).floor() as usize;
                given += out[i];
            }
            let mut order = free.clone();
            order.sort_by(|&a, &b| (ideal(b) - ideal(b).floor()).total_cmp(&(ideal(a) - ideal(a).floor())));
            for &i in order.iter().take(want.saturating_sub(given)) {
                if out[i] < highs[i] {
                    out[i] += 1;
                }
            }
            break;
        }
        for i in low {
            out[i] = floor(i);
            pinned[i] = true;
            left -= out[i] as f64;
        }
        for i in over {
            out[i] = highs[i];
            pinned[i] = true;
            left -= out[i] as f64;
        }
    }
    out
}

/// How many parts the object will be split into: its face sets, when they are parts and it has some, else one.
fn parts_in(o: &Object, opts: &Options) -> usize {
    if opts.parts == Parts::FaceSets && o.high.sets.iter().any(|&s| s != 0) { o.high.set_ids().len().max(1) } else { 1 }
}

/// What `opts.budgets` says for the object called `name`.
fn budget_for(opts: &Options, name: &str) -> Option<usize> {
    opts.budgets.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|b| b.1)
}

/// The low of each object.
fn lows(objects: &mut [Object], opts: &Options, ctl: &Ctl, notes: &mut Vec<String>) -> Result<Vec<Piece>, Stop> {
    let n = objects.len();
    for (name, _) in &opts.budgets {
        if !objects.iter().any(|o| o.name.eq_ignore_ascii_case(name)) {
            notes.push(format!("there is no object called {name} to give a count to (the objects are {})", objects.iter().map(|o| o.name.as_str()).collect::<Vec<_>>().join(", ")));
        }
    }
    // A thinned low is shared out by the budget; the others make theirs as they go.
    let shares = match &opts.low {
        LowFrom::Decimate(Target::Tris(all)) => {
            let highs: Vec<usize> = objects.iter().map(|o| o.high.tris.len()).collect();
            let floors: Vec<usize> = objects.iter().map(|o| opts.min_tris * parts_in(o, opts)).collect();
            let fixed: Vec<Option<usize>> = objects.iter().map(|o| budget_for(opts, &o.name)).collect();
            let shares = share_budget(*all, &highs, &floors, &fixed);
            let sum: usize = shares.iter().sum();
            if sum > *all + n {
                notes.push(format!("the low came to about {sum} triangles, not the {all} asked for: the smallest a part may have ({}) and the counts given to objects came to more than that", opts.min_tris));
            }
            Some(shares)
        }
        _ => None,
    };
    let mut out = Vec::with_capacity(n);
    for (k, o) in objects.iter_mut().enumerate() {
        ctl.check()?;
        let share = (0.4 + 0.3 * k as f32 / n as f32, 0.4 + 0.3 * (k + 1) as f32 / n as f32);
        let say = |f: f32| (ctl.say)(share.0 + (share.1 - share.0) * f);
        let inner = Ctl { say: &say, cancel: ctl.cancel };
        let low = match (&opts.low, o.low.take()) {
            (_, Some(level)) => level,
            (LowFrom::Made(maker), _) => maker.make_named(&o.name, &o.high, &inner)?,
            (LowFrom::Decimate(Target::Tris(_)), _) => decimated(&o.high, Target::Tris(shares.as_ref().map_or(0, |s| s[k])), &inner)?,
            (LowFrom::Decimate(t), _) => decimated(&o.high, *t, &inner)?,
            // A level that isn't there: a quarter, which is what one level down is.
            (LowFrom::Level(_), _) => decimated(&o.high, Target::Percent(25.0), &inner)?,
        };
        if low.tris.is_empty() {
            return Err(failed(format!("{} has no triangles left in its low", o.name)));
        }
        out.push(dress(&o.high, low));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Names

/// Whether Umber would take `name` for a part with a marker on the end (`Arm_low`, `Arm-hp`, `Arm high`...), or a Blender `.001`.
fn has_marker(name: &str) -> bool {
    let s = name.trim().to_lowercase();
    if s.rsplit_once('.').is_some_and(|(_, tail)| !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())) {
        return true;
    }
    ["lowpoly", "highpoly", "low", "high", "lp", "hp"].iter().any(|m| s.strip_suffix(m).is_some_and(|head| head.ends_with(['_', '-', '.', ' ']) && !head.trim().is_empty()))
}

/// A part name Umber matches the right way: no dots, no ending it would strip, and not one that an earlier part (in any case) already has.
pub(crate) fn unique_name(wanted: &str, taken: &mut BTreeSet<String>) -> String {
    let mut base: String = wanted.trim().chars().map(|c| if c == '.' || c.is_control() { '_' } else { c }).collect();
    if base.is_empty() {
        base = "Part".into();
    }
    if has_marker(&base) {
        base.push_str("_part");
    }
    let mut name = base.clone();
    let mut n = 2;
    while !taken.insert(name.to_lowercase()) {
        name = format!("{base}_{n}");
        n += 1;
    }
    name
}

// ---------------------------------------------------------------------------------------------
// Parts

/// Splits each object's high and low into the parts asked for, and names them.
fn split(objects: Vec<Object>, lows: Vec<Piece>, opts: &Options, notes: &mut Vec<String>, owners: &mut Vec<usize>) -> Vec<(String, Piece, Piece)> {
    let mut taken = BTreeSet::new();
    let mut out = Vec::new();
    for (k, (o, low)) in objects.into_iter().zip(lows).enumerate() {
        // Each part made below is owned by this object, which is whose seam lines it takes.
        let owned = |out: &Vec<(String, Piece, Piece)>, owners: &mut Vec<usize>| owners.resize(out.len(), k);
        let by_sets = opts.parts == Parts::FaceSets && (o.high.sets.iter().any(|&s| s != 0) || low.sets.iter().any(|&s| s != 0));
        if !by_sets {
            out.push((unique_name(&o.name, &mut taken), low, o.high));
            owned(&out, owners);
            continue;
        }
        let (in_high, in_low) = (o.high.set_ids(), low.set_ids());
        for id in in_high.union(&in_low) {
            if !(in_high.contains(id) && in_low.contains(id)) {
                notes.push(format!("{} set {id} is {} only, so it was left out", o.name, if in_high.contains(id) { "in the high" } else { "in the low" }));
                continue;
            }
            let label = if *id == 0 { format!("{}_rest", o.name) } else { format!("{}_set{id}", o.name) };
            out.push((unique_name(&label, &mut taken), low.select(|t| low.sets[t] == *id), o.high.select(|t| o.high.sets[t] == *id)));
            owned(&out, owners);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// UVs

/// Unwraps every part's low into one square: charts that stop at the seams, packed at one size.
fn unwrap_lows(parts: &[(String, Piece, Piece)], seam_lines: &[Vec<Vec<Vec3>>], owners: &[usize], opts: &Options, ctl: &Ctl) -> Result<Unwrapped, Stop> {
    // The parts side by side in one mesh, so one packing covers them (they share no points, so no chart joins two parts).
    let (mut pos, mut tris, mut sets) = (Vec::new(), Vec::new(), Vec::new());
    // The seam lines, laid on each part's own low (a line is laid only where it runs beside the low), in the numbers of the whole.
    let mut cuts: HashSet<(u32, u32)> = HashSet::new();
    for (k, (_, low, _)) in parts.iter().enumerate() {
        let base = pos.len() as u32;
        if let Some(lines) = owners.get(k).and_then(|&o| seam_lines.get(o)).filter(|l| !l.is_empty()) {
            let net = crate::lines::Plain::of(&low.pos, &low.tris);
            let paths: Vec<Vec<u32>> = lines.iter().flat_map(|l| crate::lines::snap(&net, l, net.edge * 0.5, net.edge * crate::lines::REACH_EDGES)).collect();
            cuts.extend(crate::lines::edges_of(paths.iter().map(|p| &p[..])).into_iter().map(|(a, b)| (a + base, b + base)));
        }
        pos.extend_from_slice(&low.pos);
        tris.extend(low.tris.iter().map(|t| t.map(|v| v + base)));
        sets.extend(if low.sets.len() == low.tris.len() { low.sets.clone() } else { vec![0; low.tris.len()] });
    }
    let seam_sets: &[u16] = if opts.sets_as_seams && sets.iter().any(|&s| s != 0) { &sets } else { &[] };
    let seams = Seams { sets: seam_sets, edges: (!cuts.is_empty()).then_some(&cuts) };
    let (uv, charts, area, worst_stretch, mean_stretch) = if opts.islands > 0 {
        let got = uvislands::unwrap_islands(&pos, &tris, opts.side, &seams, opts.islands, ctl)?;
        (got.uv, got.charts, got.coverage, got.worst, got.mean)
    } else {
        let got = rebake::unwrap_seamed(&pos, &tris, opts.side, &seams, ctl)?;
        let area: f32 = got.uv.chunks(3).map(|q| { let (a, b, c) = (glam::Vec2::from(q[0]), glam::Vec2::from(q[1]), glam::Vec2::from(q[2])); (b - a).perp_dot(c - a).abs() * 0.5 }).sum();
        let (worst, mean) = uvislands::stretch_of(&pos, &tris, &got.uv);
        (got.uv, got.charts, area, worst, mean)
    };
    let mut uvs = Vec::with_capacity(parts.len());
    let mut at = 0;
    for (_, low, _) in parts.iter() {
        uvs.push(uv[at * 3..(at + low.tris.len()) * 3].to_vec());
        at += low.tris.len();
    }
    Ok(Unwrapped { uvs, charts, coverage: area, worst_stretch, mean_stretch })
}

/// The UVs of every part's low, and how they came out.
struct Unwrapped {
    uvs: Vec<Vec<[f32; 2]>>,
    charts: usize,
    coverage: f32,
    worst_stretch: f32,
    mean_stretch: f32,
}

// ---------------------------------------------------------------------------------------------
// Exploding

/// Moves each part (low and high alike) away from the middle until its box, with `gap` of its own size round it, clears every box placed before it.
/// The biggest part stays where it is. Returns how far each moved.
pub fn explode(parts: &mut [Part], gap: f32) -> Vec<Vec3> {
    let boxes: Vec<(Vec3, Vec3)> = parts
        .iter()
        .map(|p| {
            let (a, b) = (p.low.bounds(), p.high.bounds());
            match (a, b) {
                (Some(a), Some(b)) => (a.0.min(b.0), a.1.max(b.1)),
                (Some(a), None) | (None, Some(a)) => a,
                _ => (Vec3::ZERO, Vec3::ZERO),
            }
        })
        .collect();
    let (all_lo, all_hi) = boxes.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(l, h), b| (l.min(b.0), h.max(b.1)));
    let middle = (all_lo + all_hi) * 0.5;
    let reach = (all_hi - all_lo).length().max(1e-6) * 64.0;
    let mut order: Vec<usize> = (0..parts.len()).collect();
    let volume = |i: usize| { let d = boxes[i].1 - boxes[i].0; d.x * d.y * d.z + d.length() * 1e-9 };
    order.sort_by(|&a, &b| volume(b).total_cmp(&volume(a)));
    let mut placed: Vec<(Vec3, Vec3)> = Vec::new();
    let mut moved = vec![Vec3::ZERO; parts.len()];
    for (rank, &i) in order.iter().enumerate() {
        let (lo, hi) = boxes[i];
        let size = (hi - lo).length().max(1e-6);
        let pad = Vec3::splat(size * gap.max(0.0));
        let from_middle = (lo + hi) * 0.5 - middle;
        // Parts at the middle (one inside another) go out along spread-out directions, one for each.
        let dir = if from_middle.length() > size * 1e-3 {
            from_middle.normalize()
        } else {
            let (z, a) = (1.0 - 2.0 * ((rank as f32 + 0.5) / parts.len() as f32), rank as f32 * 2.399_963);
            let r = (1.0 - z * z).max(0.0).sqrt();
            Vec3::new(r * a.cos(), z, r * a.sin())
        };
        let clear = |d: f32| placed.iter().all(|(plo, phi)| { let (l, h) = (lo + dir * d - pad, hi + dir * d + pad); l.cmpge(*phi).any() || h.cmple(*plo).any() });
        let mut d = 0.0;
        if rank > 0 {
            let step = size * 0.05;
            while !clear(d) && d < reach {
                d += step;
            }
        }
        moved[i] = dir * d;
        placed.push((lo + dir * d, hi + dir * d));
    }
    for (p, m) in parts.iter_mut().zip(&moved) {
        for v in p.low.pos.iter_mut().chain(p.high.pos.iter_mut()) {
            *v += *m;
        }
    }
    moved
}

// ---------------------------------------------------------------------------------------------
// The whole job

/// The pair as parts: highs, lows with UVs, names that match.
pub fn build(scene: &Scene, opts: &Options, ctl: &Ctl) -> Result<Built, Stop> {
    let mut notes = Vec::new();
    let mut objects = objects_of(scene, opts, ctl, &mut notes)?;
    (ctl.say)(0.4);
    let lows = lows(&mut objects, opts, ctl, &mut notes)?;
    (ctl.say)(0.7);
    let seam_lines: Vec<Vec<Vec<Vec3>>> = objects.iter().map(|o| o.seams.clone()).collect();
    let mut owners = Vec::new();
    let split = split(objects, lows, opts, &mut notes, &mut owners);
    if split.is_empty() {
        return Err(failed("no part has both a high and a low to write"));
    }
    let after = Ctl { say: &|f| (ctl.say)(0.7 + 0.2 * f), cancel: ctl.cancel };
    let Unwrapped { uvs, charts, coverage, worst_stretch, mean_stretch } = unwrap_lows(&split, &seam_lines, &owners, opts, &after)?;
    let mut parts: Vec<Part> = split.into_iter().zip(uvs).map(|((name, low, high), uv)| Part { name, low, uv, high }).collect();
    let height_of = parts.iter().filter_map(|p| p.high.bounds()).map(|(a, b)| (a.y, b.y)).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
    if let Some(gap) = opts.explode {
        explode(&mut parts, gap);
    }
    // The height is the model's own, measured before the parts move apart.
    let scale = match opts.size {
        Size::Scene => opts.from.to(opts.to, 1.0),
        Size::Unit(u) => u.to(opts.to, 1.0),
        Size::Height(h) => {
            let (lo, hi) = height_of.unwrap_or((0.0, 0.0));
            if hi - lo <= 1e-9 {
                return Err(failed("the model has no height to give a size to"));
            }
            h / (hi - lo)
        }
    };
    if scale != 1.0 {
        for p in &mut parts {
            for v in p.low.pos.iter_mut().chain(p.high.pos.iter_mut()) {
                *v *= scale;
            }
        }
    }
    if opts.to == Unit::M {
        if let Some(tall) = height_of.map(|(a, b)| (b - a) * scale) {
            if !(0.02..=200.0).contains(&tall) {
                let how = match opts.size {
                    Size::Scene => format!("the scene's unit is {}", opts.from.name().to_lowercase()),
                    Size::Unit(u) => format!("a unit was taken for {}", u.name().to_lowercase()),
                    Size::Height(_) => "a height was asked for".to_string(),
                };
                notes.insert(0, format!("the model is {} tall in the files ({how}), which a game engine will show as {}; ask for another unit or a height to change it", crate::units::length(Unit::M, tall), if tall < 1.0 { "a speck" } else { "enormous" }));
            }
        }
    }
    (ctl.say)(0.9);
    Ok(Built { parts, charts, coverage, worst_stretch, mean_stretch, notes })
}

/// Where the pair of `path` goes: `name.glb` makes `name_low.glb` and `name_high.glb`.
pub fn pair_paths(path: &Path) -> (PathBuf, PathBuf) {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "model".into());
    let stem = stem.strip_suffix("_low").or_else(|| stem.strip_suffix("_high")).map(str::to_string).unwrap_or(stem);
    (path.with_file_name(format!("{stem}_low.glb")), path.with_file_name(format!("{stem}_high.glb")))
}

/// Writes the pair for `path` and says which files it made.
pub fn write(path: &Path, built: &Built, progress: &Progress) -> Result<(PathBuf, PathBuf)> {
    let (low_path, high_path) = pair_paths(path);
    let high_names: Vec<String> = built.parts.iter().map(|p| format!("{}_high", p.name)).collect();
    let low: Vec<crate::io::baking::Node> = built.parts.iter().map(|p| crate::io::baking::Node { name: &p.name, pos: &p.low.pos, tris: &p.low.tris, uv: Some(&p.uv), colour: &p.low.colour, pair: &p.low.pair }).collect();
    let high: Vec<crate::io::baking::Node> = built.parts.iter().zip(&high_names).map(|(p, n)| crate::io::baking::Node { name: n, pos: &p.high.pos, tris: &p.high.tris, uv: None, colour: &p.high.colour, pair: &[] }).collect();
    let (a, b) = (Progress::default(), Progress::default());
    crate::io::atomic::write(&low_path, false, |w| crate::io::baking::write(w, &low, &a)).with_context(|| format!("couldn't write {}", low_path.display()))?;
    progress.set(0.95);
    crate::io::atomic::write(&high_path, false, |w| crate::io::baking::write_with(w, &high, Some(CREASE), &b)).with_context(|| format!("couldn't write {}", high_path.display()))?;
    progress.set(1.0);
    Ok((low_path, high_path))
}

/// The whole job on a worker: builds the pair from the scene and writes both files.
pub fn export(path: &Path, scene: &Scene, opts: &Options, progress: &Progress) -> Result<(PathBuf, PathBuf, Built)> {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let say = |f: f32| progress.set(f * 0.9);
    let built = build(scene, opts, &Ctl { say: &say, cancel: &cancel }).map_err(|e| match e {
        Stop::Cancelled => anyhow::anyhow!("stopped"),
        Stop::Failed(why) => anyhow::anyhow!(why),
    })?;
    let (low, high) = write(path, &built, progress)?;
    Ok((low, high, built))
}
