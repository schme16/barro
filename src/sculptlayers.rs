//! Sculpt layers: displacement you can turn up, down, past full or off.
//!
//! **What is kept.** The model holds a *base* (the clay under every layer) and, for each layer, how far every point sits from where
//! the layers below put it, in the point's own frame (along the surface, across it, along the normal: `multires::frame`, taken from the
//! base only, so a layer turns and stretches with the base under it and survives a change there, as multires detail does). All of it
//! is channels of `layers.rs` (channel 0 the base, then one for each layer, bottom to top), so a stroke's undo step carries the rows it
//! changed without anything new, and the numbers and names live in a [`Stack`] beside them.
//!
//! **What is shown.** `mesh.pos` stays what is drawn: base + the sum, over the layers, of strength * offset, so every brush, the
//! picking, the normals and the card are what they always were. A layer at 0 or hidden adds nothing; one at 200 per cent adds double.
//!
//! **Strokes** work on `pos` as ever. When the frame's dabs are done, [`sync`] turns what they moved into the active layer's offsets (the
//! layer is whatever number makes the shown point where the brush put it), so a stroke at 150 per cent still lands under the brush. A
//! stroke on the base moves the base, and the layers follow it: the base is moved by what the brush did less what the layers added, then
//! the points are shown again in the frames the new base has.
//!
//! **Sliders.** Changing a layer's strength changes every point that layer reaches, which at level 9 is far more than a frame holds.
//! The numbers change at once; the points follow a few pages a frame, off the layer's own reach (the pages it has anything in), in the
//! order they are walked, and each frame's pages are worked out on every core ([`Settle`]). A change made while it is going on starts
//! it again from where it is, so a drag is never behind by more than the pages in reach.
//!
//! Everything here is GPU-free.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use glam::Vec3;
use rayon::prelude::*;

use crate::brush::{Before, Dirty};
use crate::layers::Channel;
use crate::mesh::{PAGE, SculptMesh};
use crate::multires::frame;

/// The most a layer can be turned up: twice what it holds.
pub const MAX_STRENGTH: f32 = 2.0;
/// The most layers a model holds (each is 12 bytes a point).
pub const MAX_LAYERS: usize = 64;

/// What the window shows of one layer, and how far it is turned up.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub id: u32,
    pub name: String,
    /// 0 to [`MAX_STRENGTH`]; 1 is the layer as it was sculpted.
    pub strength: f32,
    pub visible: bool,
}

impl Layer {
    /// What the layer adds: its strength, or nothing while it's hidden.
    pub fn eff(&self) -> f32 {
        if self.visible { self.strength } else { 0.0 }
    }
}

/// The layers from the bottom up, and which one the strokes land on (`None` is the base).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stack {
    pub list: Vec<Layer>,
    pub active: Option<usize>,
    pub next_id: u32,
}

impl Stack {
    pub fn effs(&self) -> Vec<f32> {
        self.list.iter().map(Layer::eff).collect()
    }

    /// The next name nobody has: "Layer 1", "Layer 2".
    fn fresh_name(&self) -> String {
        (1..).map(|n| format!("Layer {n}")).find(|n| self.list.iter().all(|l| &l.name != n)).unwrap_or_default()
    }
}

pub fn stack(mesh: &SculptMesh) -> Option<&Stack> {
    mesh.layers.stack.as_ref()
}

/// Whether the model has any sculpt layers (a base kept, even with none left).
pub fn has(mesh: &SculptMesh) -> bool {
    mesh.layers.stack.as_ref().is_some_and(|s| !s.list.is_empty())
}

/// The base: the clay under every layer, a point a place.
pub fn base(mesh: &SculptMesh) -> &[Vec3] {
    bytemuck::cast_slice(&mesh.layers.channel(0).values)
}

fn offsets(mesh: &SculptMesh, layer: usize) -> &[Vec3] {
    bytemuck::cast_slice(&mesh.layers.channel(layer + 1).values)
}

/// A point's layers added up in its own frame: the sum of strength * offset.
#[inline]
fn local_sum(mesh: &SculptMesh, effs: &[f32], v: usize) -> Vec3 {
    let mut s = Vec3::ZERO;
    for (k, &e) in effs.iter().enumerate() {
        if e != 0.0 {
            s += offsets(mesh, k)[v] * e;
        }
    }
    s
}

#[inline]
pub fn to_world(f: &[Vec3; 3], l: Vec3) -> Vec3 {
    f[0] * l.x + f[1] * l.y + f[2] * l.z
}

#[inline]
pub fn to_local(f: &[Vec3; 3], d: Vec3) -> Vec3 {
    Vec3::new(f[0].dot(d), f[1].dot(d), f[2].dot(d))
}

/// Where point `v` is shown, from the base and the layers as they stand.
pub fn shown(mesh: &SculptMesh, effs: &[f32], v: usize) -> Vec3 {
    let l = local_sum(mesh, effs, v);
    let b = base(mesh)[v];
    if l == Vec3::ZERO { b } else { b + to_world(&frame(base(mesh), &mesh.tris, &mesh.adj, v as u32), l) }
}

/// How long the longest offset of layer `layer` is (what the card's packed offsets are measured against).
pub fn longest(mesh: &SculptMesh, layer: usize) -> f32 {
    offsets(mesh, layer).par_iter().map(|o| o.length()).reduce(|| 0.0, f32::max)
}

/// One offset as a word: its direction as an octahedral pair of 10 bits, its length in 12 bits out of `longest`.
fn pack_offset(w: Vec3, longest: f32) -> u32 {
    let len = w.length();
    if len <= 0.0 || longest <= 0.0 {
        return 0;
    }
    let d = w / len;
    let mut e = Vec3::new(d.x, d.y, 0.0).truncate() / (d.x.abs() + d.y.abs() + d.z.abs());
    if d.z < 0.0 {
        e = glam::Vec2::new((1.0 - e.y.abs()) * if e.x >= 0.0 { 1.0 } else { -1.0 }, (1.0 - e.x.abs()) * if e.y >= 0.0 { 1.0 } else { -1.0 });
    }
    let q = |x: f32| (((x * 0.5 + 0.5) * 1023.0).round() as u32).min(1023);
    q(e.x) | q(e.y) << 10 | (((len / longest) * 4095.0).round() as u32).min(4095) << 20
}

/// Layer `layer`'s offsets for these pages as the object has them, a word a point (see `pack_offset`), a page after another, for the card
/// to add to the points while the layer's strength is dragged.
pub fn world_offsets(mesh: &SculptMesh, layer: usize, pages: &[u32], longest: f32) -> Vec<Vec<u32>> {
    let n = mesh.pos.len();
    let (o, b) = (offsets(mesh, layer), base(mesh));
    pages
        .par_iter()
        .map(|&p| {
            (p as usize * PAGE..((p as usize + 1) * PAGE).min(n))
                .map(|v| if o[v] == Vec3::ZERO { 0 } else { pack_offset(to_world(&frame(b, &mesh.tris, &mesh.adj, v as u32), o[v]), longest) })
                .collect()
        })
        .collect()
}

/// The pages that hold anything of layer `layer`, in order.
pub fn reach(mesh: &SculptMesh, layer: usize) -> Vec<u32> {
    let o = offsets(mesh, layer);
    (0..o.len().div_ceil(PAGE) as u32).into_par_iter().filter(|&p| o[p as usize * PAGE..((p as usize + 1) * PAGE).min(o.len())].iter().any(|d| *d != Vec3::ZERO)).collect()
}

/// The pages any layer reaches.
pub fn reach_all(mesh: &SculptMesh) -> Vec<u32> {
    let Some(s) = stack(mesh) else { return Vec::new() };
    let n = mesh.pos.len();
    (0..n.div_ceil(PAGE) as u32)
        .into_par_iter()
        .filter(|&p| {
            let r = p as usize * PAGE..((p as usize + 1) * PAGE).min(n);
            (0..s.list.len()).any(|k| offsets(mesh, k)[r.clone()].iter().any(|d| *d != Vec3::ZERO))
        })
        .collect()
}

/// Every point of these pages as the layers show it, a page at a time on every core.
fn evaluate(mesh: &SculptMesh, effs: &[f32], pages: &[u32]) -> Vec<Vec<Vec3>> {
    let n = mesh.pos.len();
    pages.par_iter().map(|&p| (p as usize * PAGE..((p as usize + 1) * PAGE).min(n)).map(|v| shown(mesh, effs, v)).collect()).collect()
}

/// A job that puts the points where the layers now show them, a few pages a frame.
#[derive(Default)]
pub struct Settle {
    pages: Vec<u32>,
    at: usize,
    left: usize,
    /// How many pages a millisecond the last slice managed, so the next fits the time it is given.
    rate: f32,
    /// What it has cost in all, for the bench.
    pub spent_ms: f32,
    pub frames: u32,
}

impl Settle {
    pub fn new(pages: Vec<u32>) -> Settle {
        let left = pages.len();
        Settle { pages, left, rate: 4.0, ..Settle::default() }
    }

    /// A number changed again: every page is to be worked out once more, from where the job is.
    pub fn restart(&mut self) {
        self.left = self.pages.len();
    }

    /// The pages to work on from now on (the union with what was left), and everything once more.
    pub fn widen(&mut self, pages: &[u32]) {
        if pages.iter().all(|p| self.pages.binary_search(p).is_ok()) {
            self.restart();
            return;
        }
        self.pages.extend_from_slice(pages);
        self.pages.sort_unstable();
        self.pages.dedup();
        self.at = 0;
        self.restart();
    }

    pub fn done(&self) -> bool {
        self.left == 0
    }

    /// For a job that went through its pages in order from the first: how many points from the first are done (all of them when it is).
    pub fn through(&self) -> u32 {
        if self.left == 0 {
            u32::MAX
        } else if self.at == 0 {
            0
        } else {
            ((self.pages[self.at - 1] as usize + 1) * PAGE) as u32
        }
    }

    pub fn pages_left(&self) -> usize {
        self.left
    }

    /// Works on the next pages for about `budget`, never more than `cap`, and notes each point moved for the frame's normals and upload.
    pub fn step(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty, budget: Duration, cap: usize) -> usize {
        let Some(s) = stack(mesh) else {
            self.left = 0;
            return 0;
        };
        let effs = s.effs();
        let t0 = Instant::now();
        let mut done = 0;
        while self.left > 0 && done < cap {
            let take = ((self.rate * budget.as_secs_f32() * 1000.0 * 0.5).ceil() as usize).clamp(1, cap - done).min(self.left);
            let batch: Vec<u32> = (0..take).map(|i| self.pages[(self.at + i) % self.pages.len()]).collect();
            let t1 = Instant::now();
            let out = evaluate(mesh, &effs, &batch);
            for (&p, ps) in batch.iter().zip(out) {
                let start = p as usize * PAGE;
                for (i, q) in ps.into_iter().enumerate() {
                    if mesh.pos[start + i] != q {
                        mesh.pos[start + i] = q;
                        dirty.note((start + i) as u32);
                    }
                }
            }
            let ms = t1.elapsed().as_secs_f32() * 1000.0;
            self.rate = (take as f32 / ms.max(0.02)).clamp(0.5, 400.0);
            self.at = (self.at + take) % self.pages.len();
            self.left -= take;
            done += take;
            if t0.elapsed() >= budget {
                break;
            }
        }
        self.spent_ms += t0.elapsed().as_secs_f32() * 1000.0;
        self.frames += 1;
        done
    }
}

/// Which of the model's layers a frame's changes belong to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// The brush worked on the layer the stroke lands on.
    Active,
    /// Something else moved the clay (a pose, the base's own stroke): the base moves and the layers follow.
    Base,
}

/// After a frame's dabs: makes what moved (`moved`, whose points `mesh.pos` already holds where they were put) the layers' own, so the
/// model is still base + layers. In [`Mode::Base`] the ring of points round the moved ones are shown again too (their frames turned), and
/// are kept in `before`, so undo puts them back. Notes anything it moves in `dirty`.
pub fn sync(mesh: &mut SculptMesh, moved: &[u32], mode: Mode, mut before: Option<&mut Before>, dirty: &mut Dirty) {
    let Some(s) = stack(mesh) else { return };
    if moved.is_empty() {
        return;
    }
    let effs = s.effs();
    match (mode, s.active) {
        (Mode::Active, Some(k)) if effs[k] > 0.0 => {
            let ek = effs[k];
            let new: Vec<(u32, Vec3)> = moved
                .par_iter()
                .map(|&v| {
                    let v = v as usize;
                    let f = frame(base(mesh), &mesh.tris, &mesh.adj, v as u32);
                    let want = to_local(&f, mesh.pos[v] - base(mesh)[v]);
                    let mut others = Vec3::ZERO;
                    for (i, &e) in effs.iter().enumerate() {
                        if i != k && e != 0.0 {
                            others += offsets(mesh, i)[v] * e;
                        }
                    }
                    (v as u32, (want - others) / ek)
                })
                .collect();
            dirty.note_layers(1 << (k + 1).min(63));
            let c = &mut mesh.layers.channel_mut(k + 1).values;
            for (v, o) in new {
                c[v as usize * 3..v as usize * 3 + 3].copy_from_slice(&o.to_array());
            }
        }
        (Mode::Active, Some(_)) => {}
        _ => {
            // The base moves by what the brush did, less what the layers had added at the old frames.
            let nb: Vec<(u32, Vec3)> = moved
                .par_iter()
                .map(|&v| {
                    let l = local_sum(mesh, &effs, v as usize);
                    let at = mesh.pos[v as usize];
                    (v, if l == Vec3::ZERO { at } else { at - to_world(&frame(base(mesh), &mesh.tris, &mesh.adj, v), l) })
                })
                .collect();
            dirty.note_layers(1);
            let c = &mut mesh.layers.channel_mut(0).values;
            for (v, b) in nb {
                c[v as usize * 3..v as usize * 3 + 3].copy_from_slice(&b.to_array());
            }
            // Then the points that have layers on them, and their neighbours' (the frames turned), are shown from the new base.
            let mut ring: Vec<u32> = moved.to_vec();
            for &v in moved {
                ring.extend_from_slice(mesh.neighbours(v));
            }
            ring.sort_unstable();
            ring.dedup();
            let ring: Vec<u32> = ring.into_iter().filter(|&v| local_sum(mesh, &effs, v as usize) != Vec3::ZERO).collect();
            let again: Vec<(u32, Vec3)> = ring.par_iter().map(|&v| (v, shown(mesh, &effs, v as usize))).collect();
            for (v, p) in again {
                if mesh.pos[v as usize] != p {
                    if let Some(b) = before.as_deref_mut() {
                        b.keep(v, mesh.pos[v as usize], mesh.nrm[v as usize], &mesh.layers);
                    }
                    mesh.pos[v as usize] = p;
                    dirty.note(v);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Edits: the layers' own undo steps

/// One thing a layer edit did to the channels, which it can undo and do again.
enum Op {
    /// A channel put in at the place (when done), or taken out to the slot (when undone).
    Insert(usize, Mutex<Option<Channel>>),
    /// The same, the other way round.
    Remove(usize, Mutex<Option<Channel>>),
    /// A channel changed for the one in the slot, which then holds what was there.
    Replace(usize, Mutex<Option<Channel>>),
    /// A channel moved from one place to another.
    Move(usize, usize),
}

/// An edit of the layers as one undo step. It is made after the change is on the model; applying it takes the model to the other side,
/// and applying it again brings it back. The points are not moved by it: the window works them out again from the numbers (`Settle`).
pub struct Edit {
    /// Whether the model is on the `after` side now.
    after_now: AtomicBool,
    before: Stack,
    after: Stack,
    ops: Vec<Op>,
}

impl Edit {
    /// Takes the model to the other side.
    pub fn apply(&self, mesh: &mut SculptMesh) {
        let forward = !self.after_now.fetch_xor(true, Ordering::SeqCst);
        let swap = |slot: &Mutex<Option<Channel>>, mesh: &mut SculptMesh, at: usize, put: bool| {
            let mut s = slot.lock().unwrap();
            if put {
                if let Some(c) = s.take() {
                    mesh.layers.insert(at, c);
                }
            } else {
                *s = Some(mesh.layers.remove(at));
            }
        };
        let run = |op: &Op, forward: bool, mesh: &mut SculptMesh| match op {
            Op::Insert(at, slot) => swap(slot, mesh, *at, forward),
            Op::Remove(at, slot) => swap(slot, mesh, *at, !forward),
            Op::Replace(at, slot) => {
                let mut s = slot.lock().unwrap();
                if let Some(c) = s.take() {
                    let old = mesh.layers.replace(*at, c);
                    *s = Some(old);
                }
            }
            Op::Move(a, b) => {
                let (from, to) = if forward { (*a, *b) } else { (*b, *a) };
                let c = mesh.layers.remove(from);
                mesh.layers.insert(to, c);
            }
        };
        if forward {
            self.ops.iter().for_each(|op| run(op, true, mesh));
        } else {
            self.ops.iter().rev().for_each(|op| run(op, false, mesh));
        }
        let to = if forward { &self.after } else { &self.before };
        // Which layer the strokes land on is the window's own business, not a step's: it stays, if there is still such a layer.
        let mut s = to.clone();
        s.active = match mesh.layers.stack.as_ref() {
            Some(now) => now.active.filter(|&a| a < s.list.len()),
            None => to.active,
        };
        mesh.layers.stack = Some(s);
    }

    /// What it holds apart from the numbers (a layer taken out, the one a merge replaced).
    pub fn bytes(&self) -> usize {
        64 + self.ops.iter().map(|op| match op {
            Op::Insert(_, s) | Op::Remove(_, s) | Op::Replace(_, s) => s.lock().unwrap().as_ref().map_or(0, |c| c.values.len() * 4),
            Op::Move(..) => 0,
        }).sum::<usize>()
    }
}

fn done_edit(before: Stack, after: Stack, ops: Vec<Op>) -> Edit {
    Edit { after_now: AtomicBool::new(true), before, after, ops }
}

/// A new layer on top, active, at full strength and empty. The first one also keeps the base. Returns the step.
pub fn add_layer(mesh: &mut SculptMesh) -> Option<Edit> {
    if stack(mesh).is_some_and(|s| s.list.len() >= MAX_LAYERS) || !(mesh.layers.is_empty() || stack(mesh).is_some()) {
        return None;
    }
    let before = stack(mesh).cloned().unwrap_or_default();
    let n = mesh.pos.len();
    let mut ops = Vec::new();
    if stack(mesh).is_none() {
        let b: Vec<f32> = mesh.pos.iter().flat_map(|p| p.to_array()).collect();
        mesh.layers.insert(0, Channel { name: "base".into(), stride: 3, values: b });
        ops.push(Op::Insert(0, Mutex::new(None)));
    }
    let mut after = before.clone();
    let id = after.next_id;
    after.next_id += 1;
    let name = after.fresh_name();
    after.list.push(Layer { id, name, strength: 1.0, visible: true });
    let at = after.list.len();
    mesh.layers.insert(at, Channel { name: "layer".into(), stride: 3, values: vec![0.0; n * 3] });
    ops.push(Op::Insert(at, Mutex::new(None)));
    after.active = Some(at - 1);
    mesh.layers.stack = Some(after.clone());
    Some(done_edit(before, after, ops))
}

/// Changes the numbers and names (not the data): the step that undoes it.
pub fn set_stack(mesh: &mut SculptMesh, new: Stack) -> Option<Edit> {
    let before = stack(mesh)?.clone();
    if before.list == new.list {
        mesh.layers.stack = Some(new);
        return None;
    }
    mesh.layers.stack = Some(new.clone());
    Some(done_edit(before, new, Vec::new()))
}

/// Takes layer `at` out. The points still need working out again (`Settle`).
pub fn delete_layer(mesh: &mut SculptMesh, at: usize) -> Option<Edit> {
    let before = stack(mesh)?.clone();
    if at >= before.list.len() {
        return None;
    }
    let c = mesh.layers.remove(at + 1);
    let mut after = before.clone();
    after.list.remove(at);
    after.active = if after.list.is_empty() { None } else { Some(at.min(after.list.len() - 1)) };
    mesh.layers.stack = Some(after.clone());
    Some(done_edit(before, after, vec![Op::Remove(at + 1, Mutex::new(Some(c)))]))
}

/// Layer `at` joins the one below it, as they are shown now (strengths and all), at full strength. Not the bottom one.
pub fn merge_down(mesh: &mut SculptMesh, at: usize) -> Option<Edit> {
    let before = stack(mesh)?.clone();
    if at == 0 || at >= before.list.len() {
        return None;
    }
    let (el, eu) = (before.list[at - 1].eff(), before.list[at].eff());
    let (lo, up) = (&mesh.layers.channel(at).values, &mesh.layers.channel(at + 1).values);
    let merged: Vec<f32> = lo.iter().zip(up).map(|(a, b)| a * el + b * eu).collect();
    let old = mesh.layers.replace(at, Channel { name: "layer".into(), stride: 3, values: merged });
    let gone = mesh.layers.remove(at + 1);
    let mut after = before.clone();
    after.list.remove(at);
    after.list[at - 1].strength = 1.0;
    after.list[at - 1].visible = true;
    after.active = Some(at - 1);
    mesh.layers.stack = Some(after.clone());
    Some(done_edit(before, after, vec![Op::Replace(at, Mutex::new(Some(old))), Op::Remove(at + 1, Mutex::new(Some(gone)))]))
}

/// Layer `at` swaps places with the one above (`up`) or below it.
pub fn move_layer(mesh: &mut SculptMesh, at: usize, up: bool) -> Option<Edit> {
    let before = stack(mesh)?.clone();
    let to = if up { at + 1 } else { at.checked_sub(1)? };
    if at >= before.list.len() || to >= before.list.len() {
        return None;
    }
    let c = mesh.layers.remove(at + 1);
    mesh.layers.insert(to + 1, c);
    let mut after = before.clone();
    let l = after.list.remove(at);
    after.list.insert(to, l);
    after.active = Some(to);
    mesh.layers.stack = Some(after.clone());
    Some(done_edit(before, after, vec![Op::Move(at + 1, to + 1)]))
}

/// Bakes every layer into the clay: the points stay as shown, the layers and the base go. The step undoes it.
pub fn bake(mesh: &mut SculptMesh) -> Option<Edit> {
    let before = stack(mesh)?.clone();
    let mut ops = Vec::new();
    let all = mesh.layers.len();
    // Taken from the top, so each place is still what it was when the step is undone from the bottom.
    for at in (0..all).rev() {
        let c = mesh.layers.remove(at);
        ops.push(Op::Remove(at, Mutex::new(Some(c))));
    }
    // Forward order is top to bottom; undoing runs it backwards, putting the base back first.
    mesh.layers.stack = None;
    let after = Stack::default();
    let mut e = done_edit(before, after, ops);
    e.after.next_id = e.before.next_id;
    Some(e)
}


// ---------------------------------------------------------------------------------------------
// The saved file

/// What a saved file calls the per-point numbers of the layers: `sl.b.0` to `sl.b.2` for the base's three coordinates, `sl.<k>.0` to
/// `sl.<k>.2` for layer `k`'s offsets. The first of them also carries the layers' own numbers (names, strengths, which is on top) as
/// JSON after a `|`, so nothing but the per-point layers of `io::Scene` is needed.
const PREFIX: &str = "sl.";

/// Whether a saved layer is one of these (the writer then says the file is version 7).
pub fn is_saved(name: &str) -> bool {
    name.starts_with(PREFIX)
}

/// The layers as a file holds them: three scalar layers for the base and for each layer (a copy; empty when there are none).
pub fn export(mesh: &SculptMesh) -> Vec<crate::io::Layer> {
    let Some(meta) = meta(mesh) else { return Vec::new() };
    let all: Vec<&[f32]> = (0..mesh.layers.len()).map(|c| mesh.layers.channel(c).values.as_slice()).collect();
    files_of(&meta, &all, mesh.pos.len())
}

/// What the file says about the layers (their names, strengths and which is on), or `None` with no layers.
pub fn meta(mesh: &SculptMesh) -> Option<serde_json::Value> {
    stack(mesh).filter(|s| !s.list.is_empty()).map(meta_of)
}

/// What the file says about a stack of layers (see [`meta`]).
pub fn meta_of(s: &Stack) -> serde_json::Value {
    serde_json::json!({
        "next": s.next_id,
        "active": s.active,
        "list": s.list.iter().map(|l| serde_json::json!({ "id": l.id, "name": l.name, "strength": l.strength, "visible": l.visible })).collect::<Vec<_>>(),
    })
}

/// The file's per-point layers for these channels (three numbers a point each, base first), a number a point apiece, as `export` makes them.
/// The window hands the worker the channels in pages (`io::snapshot`) and the worker calls this, so the window copies none of it.
pub fn files_of(meta: &serde_json::Value, channels: &[&[f32]], n: usize) -> Vec<crate::io::Layer> {
    use rayon::prelude::*;
    let mut jobs = Vec::new();
    for (c, v) in channels.iter().enumerate() {
        for k in 0..3 {
            jobs.push((c, k, *v));
        }
    }
    jobs.into_par_iter()
        .map(|(c, k, v)| {
            let tag = if c == 0 { "b".to_string() } else { (c - 1).to_string() };
            let mut name = format!("{PREFIX}{tag}.{k}");
            if c == 0 && k == 0 {
                name = format!("{name}|{meta}");
            }
            crate::io::Layer { name, values: (0..n).map(|i| v[i * 3 + k]).collect() }
        })
        .collect()
}

/// The layers a file's per-point layers hold, for `n` points: the channels (the base, then each layer) and their numbers. `None` when the
/// file has none, or they don't fit.
pub fn layers_from_files(saved: &[crate::io::Layer], n: usize) -> Option<crate::layers::Layers> {
    let first = saved.iter().find(|l| l.name.starts_with("sl.b.0|"))?;
    let meta = serde_json::from_str::<serde_json::Value>(&first.name["sl.b.0|".len()..]).ok()?;
    let mut stack = Stack { next_id: meta["next"].as_u64().unwrap_or(0) as u32, ..Stack::default() };
    for l in meta["list"].as_array().into_iter().flatten() {
        stack.list.push(Layer {
            id: l["id"].as_u64().unwrap_or(0) as u32,
            name: l["name"].as_str().unwrap_or("Layer").to_string(),
            strength: (l["strength"].as_f64().unwrap_or(1.0) as f32).clamp(0.0, MAX_STRENGTH),
            visible: l["visible"].as_bool().unwrap_or(true),
        });
    }
    stack.active = meta["active"].as_u64().map(|a| a as usize).filter(|&a| a < stack.list.len());
    let find = |tag: &str, k: usize| saved.iter().find(|l| l.name.split('|').next() == Some(&format!("{PREFIX}{tag}.{k}"))).filter(|l| l.values.len() == n);
    let mut out = crate::layers::Layers::default();
    for c in 0..=stack.list.len() {
        let tag = if c == 0 { "b".to_string() } else { (c - 1).to_string() };
        let (Some(x), Some(y), Some(z)) = (find(&tag, 0), find(&tag, 1), find(&tag, 2)) else { return None };
        let values: Vec<f32> = (0..n).flat_map(|i| [x.values[i], y.values[i], z.values[i]]).collect();
        out.insert(c, Channel { name: if c == 0 { "base".into() } else { "layer".into() }, stride: 3, values });
    }
    if stack.list.is_empty() {
        return None;
    }
    out.stack = Some(stack);
    Some(out)
}

/// Puts the layers of a loaded file on a mesh. Anything that doesn't fit the mesh is left out, and the layers with it.
pub fn import(mesh: &mut SculptMesh, saved: &[crate::io::Layer]) {
    if !mesh.layers.is_empty() {
        return;
    }
    if let Some(l) = layers_from_files(saved, mesh.pos.len()) {
        mesh.layers = l;
    }
}

/// Gives a mesh whose points are a new level's base these layers: `offsets` (three numbers a point, a layer each, in the stack's order) go
/// on top of the base the mesh's own points are, and the points are shown again, so the mesh is base plus layers as ever.
pub fn attach(mesh: &mut SculptMesh, stack: Stack, offsets: Vec<Vec<f32>>) {
    let n = mesh.pos.len();
    let flat: Vec<f32> = mesh.pos.iter().flat_map(|p| p.to_array()).collect();
    mesh.layers = crate::layers::Layers::default();
    mesh.layers.insert(0, Channel { name: "base".into(), stride: 3, values: flat });
    for (k, o) in offsets.into_iter().enumerate() {
        debug_assert_eq!(o.len(), n * 3);
        mesh.layers.insert(k + 1, Channel { name: "layer".into(), stride: 3, values: o });
    }
    let effs = stack.effs();
    mesh.layers.stack = Some(stack);
    let pos: Vec<Vec3> = (0..n).into_par_iter().map(|v| shown(mesh, &effs, v)).collect();
    mesh.set_positions(pos);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::{Dab, Stroke, Tool};

    fn sphere() -> SculptMesh {
        SculptMesh::icosphere(4, 1.0)
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-4
    }

    fn sculpt(m: &mut SculptMesh, dirty: &mut Dirty, centre: Vec3, mode: Mode) -> Vec<u32> {
        dirty.begin(m.pos.len());
        let mut s = Stroke::begin(Tool::Inflate, m, Before::default());
        s.dab(m, Dab { centre, radius: 0.5, strength: 0.6, invert: false }, dirty);
        let moved = dirty.moved.clone();
        sync(m, &moved, mode, Some(&mut s.before), dirty);
        dirty.finish(m);
        moved
    }

    /// The History brush paints the points back to where they were pinned. With a layer in hand that is the layer's work undone there: the bump
    /// goes out of the layer's offsets and the base is left as it was, at any strength.
    #[test]
    fn the_history_brush_paints_a_layer_back_to_the_pinned_shape() {
        for strength in [1.0, 0.5, 2.0] {
            let mut m = sphere();
            add_layer(&mut m).unwrap();
            let mut st = stack(&m).unwrap().clone();
            st.list[0].strength = strength;
            set_stack(&mut m, st);
            let (plain, bases) = (m.pos.clone(), base(&m).to_vec());
            let mut dirty = Dirty::default();
            let moved = sculpt(&mut m, &mut dirty, Vec3::Y, Mode::Active);
            assert!(!moved.is_empty());
            let push = |m: &SculptMesh| moved.iter().map(|&v| (m.pos[v as usize] - plain[v as usize]).length()).fold(0.0f32, f32::max);
            assert!(push(&m) > 0.02, "the stroke bumped the layer ({})", push(&m));
            let bumped: f32 = m.layers.channel(1).values.iter().map(|x| x.abs()).sum();
            // History, over the same place, back to the plain sphere.
            let pin = std::sync::Arc::new(plain.clone());
            for _ in 0..30 {
                dirty.begin(m.pos.len());
                let mut s = Stroke::begin(Tool::History, &m, Before::default());
                s.pinned(pin.clone());
                s.dab(&mut m, Dab { centre: Vec3::Y, radius: 0.9, strength: 1.0, invert: false }, &mut dirty);
                let moved = dirty.moved.clone();
                sync(&mut m, &moved, Mode::Active, Some(&mut s.before), &mut dirty);
                dirty.finish(&mut m);
            }
            assert!(push(&m) < 0.005, "at {strength} the points are back where they were pinned ({})", push(&m));
            let left: f32 = m.layers.channel(1).values.iter().map(|x| x.abs()).sum();
            assert!(left < bumped * 0.2, "and the layer's offsets went with them: {left} of {bumped}");
            assert!(base(&m).iter().zip(&bases).all(|(a, b)| close(*a, *b)), "the base is as it was");
            // The shown points are still base plus layers.
            let effs = stack(&m).unwrap().effs();
            assert!(moved.iter().all(|&v| close(shown(&m, &effs, v as usize), m.pos[v as usize])));
        }
    }

    #[test]
    fn a_stroke_lands_on_the_active_layer_and_the_strength_scales_it() {
        let mut m = sphere();
        let plain = m.pos.clone();
        add_layer(&mut m).unwrap();
        let mut dirty = Dirty::default();
        let moved = sculpt(&mut m, &mut dirty, Vec3::Y, Mode::Active);
        assert!(!moved.is_empty());
        let bumped = m.pos.clone();
        // The base is what it was: the stroke is in the layer.
        assert!(base(&m).iter().zip(&plain).all(|(a, b)| close(*a, *b)));
        assert!(moved.iter().any(|&v| !close(bumped[v as usize], plain[v as usize])));
        // The strength scales the bump, 0 to nothing, 2 to double.
        for (s, f) in [(0.0, 0.0), (0.5, 0.5), (2.0, 2.0), (1.0, 1.0)] {
            let mut st = stack(&m).unwrap().clone();
            st.list[0].strength = s;
            set_stack(&mut m, st);
            let effs = stack(&m).unwrap().effs();
            for &v in &moved {
                let want = plain[v as usize] + (bumped[v as usize] - plain[v as usize]) * f;
                // The frames are the base's, so the bump scales along its own frame, which it kept.
                assert!(close(shown(&m, &effs, v as usize), want), "strength {s} point {v}");
            }
        }
    }

    #[test]
    fn a_stroke_at_150_per_cent_lands_under_the_brush() {
        let mut m = sphere();
        add_layer(&mut m).unwrap();
        let mut st = stack(&m).unwrap().clone();
        st.list[0].strength = 1.5;
        set_stack(&mut m, st);
        let mut dirty = Dirty::default();
        sculpt(&mut m, &mut dirty, Vec3::X, Mode::Active);
        let effs = stack(&m).unwrap().effs();
        for v in 0..m.pos.len() {
            assert!(close(shown(&m, &effs, v), m.pos[v]), "point {v} is shown where the model has it");
        }
    }

    #[test]
    fn settle_works_the_points_out_again_a_few_pages_at_a_time() {
        let mut m = sphere();
        add_layer(&mut m).unwrap();
        let mut dirty = Dirty::default();
        sculpt(&mut m, &mut dirty, Vec3::Z, Mode::Active);
        let full = m.pos.clone();
        let mut st = stack(&m).unwrap().clone();
        st.list[0].strength = 0.0;
        set_stack(&mut m, st);
        let mut job = Settle::new(reach_all(&m));
        assert!(!job.done());
        dirty.begin(m.pos.len());
        let mut rounds = 0;
        while !job.done() {
            job.step(&mut m, &mut dirty, Duration::from_millis(2), 1);
            rounds += 1;
        }
        assert!(rounds >= 1);
        assert!(m.pos.iter().zip(base(&m)).all(|(a, b)| close(*a, *b)), "turned off, the clay is the base");
        assert!(full.iter().zip(&m.pos).any(|(a, b)| !close(*a, *b)));
    }

    #[test]
    fn the_base_stroke_carries_the_layers_with_it() {
        let mut m = sphere();
        add_layer(&mut m).unwrap();
        let mut dirty = Dirty::default();
        sculpt(&mut m, &mut dirty, Vec3::Y, Mode::Active);
        let mut st = stack(&m).unwrap().clone();
        st.active = None;
        set_stack(&mut m, st);
        m.layers.stack.as_mut().unwrap().active = None;
        sculpt(&mut m, &mut dirty, Vec3::Y, Mode::Active);
        let effs = stack(&m).unwrap().effs();
        for v in 0..m.pos.len() {
            assert!(close(shown(&m, &effs, v), m.pos[v]), "point {v} is still base + layers after a stroke on the base");
        }
        // The layer's offsets did not change by the stroke (it is in the frame), only the base moved.
        assert!(base(&m).iter().zip(&m.pos).any(|(b, p)| !close(*b, *p)));
    }

    #[test]
    fn edits_undo_and_redo_and_merge_keeps_the_look() {
        let mut m = sphere();
        let mut dirty = Dirty::default();
        let e1 = add_layer(&mut m).unwrap();
        sculpt(&mut m, &mut dirty, Vec3::Y, Mode::Active);
        let e2 = add_layer(&mut m).unwrap();
        sculpt(&mut m, &mut dirty, Vec3::X, Mode::Active);
        let look = m.pos.clone();
        let e3 = merge_down(&mut m, 1).unwrap();
        assert_eq!(stack(&m).unwrap().list.len(), 1);
        let effs = stack(&m).unwrap().effs();
        for v in 0..m.pos.len() {
            assert!(close(shown(&m, &effs, v), look[v]), "merging keeps point {v}");
        }
        e3.apply(&mut m);
        assert_eq!(stack(&m).unwrap().list.len(), 2);
        assert_eq!(m.layers.len(), 3);
        e3.apply(&mut m);
        assert_eq!(stack(&m).unwrap().list.len(), 1);
        e3.apply(&mut m);
        let e4 = move_layer(&mut m, 0, true).unwrap();
        assert_eq!(stack(&m).unwrap().list[1].name, "Layer 1");
        let effs = stack(&m).unwrap().effs();
        assert!((0..m.pos.len()).all(|v| close(shown(&m, &effs, v), look[v])), "the order doesn't change the sum");
        e4.apply(&mut m);
        assert_eq!(stack(&m).unwrap().list[0].name, "Layer 1");
        let e5 = delete_layer(&mut m, 1).unwrap();
        assert_eq!(m.layers.len(), 2);
        e5.apply(&mut m);
        assert_eq!(m.layers.len(), 3);
        let e6 = bake(&mut m).unwrap();
        assert!(stack(&m).is_none() && m.layers.is_empty());
        e6.apply(&mut m);
        assert_eq!(m.layers.len(), 3);
        assert_eq!(stack(&m).unwrap().list.len(), 2);
        e2.apply(&mut m);
        assert_eq!(m.layers.len(), 2);
        e1.apply(&mut m);
        assert!(m.layers.is_empty());
    }

    #[test]
    fn undoing_a_stroke_on_a_layer_puts_the_points_and_the_layer_back() {
        use crate::history::Delta;
        let mut m = sphere();
        add_layer(&mut m).unwrap();
        let mut dirty = Dirty::default();
        let (pos0, rows0) = (m.pos.clone(), m.layers.channel(1).values.clone());
        dirty.begin(m.pos.len());
        let mut s = Stroke::begin(Tool::Inflate, &m, Before::default());
        s.dab(&mut m, Dab { centre: Vec3::Y, radius: 0.5, strength: 0.6, invert: false }, &mut dirty);
        let moved = dirty.moved.clone();
        sync(&mut m, &moved, Mode::Active, Some(&mut s.before), &mut dirty);
        let mut before = s.before;
        let step = crate::brush::Step::of(&mut before, None, &m);
        let (pos1, rows1) = (m.pos.clone(), m.layers.channel(1).values.clone());
        assert_ne!(rows0, rows1);
        let delta = Delta::from_step(step, &m);
        delta.apply(&mut m, &mut dirty);
        assert_eq!(m.pos, pos0);
        assert_eq!(m.layers.channel(1).values, rows0);
        delta.apply(&mut m, &mut dirty);
        assert_eq!(m.pos, pos1);
        assert_eq!(m.layers.channel(1).values, rows1);
    }

    #[test]
    fn layers_survive_a_save_and_come_back_with_their_numbers() {
        let mut m = sphere();
        add_layer(&mut m).unwrap();
        let mut dirty = Dirty::default();
        sculpt(&mut m, &mut dirty, Vec3::Y, Mode::Active);
        add_layer(&mut m).unwrap();
        let mut st = stack(&m).unwrap().clone();
        st.list[1].strength = 1.75;
        st.list[1].name = "Pores".into();
        st.list[0].visible = false;
        set_stack(&mut m, st.clone());
        let saved = export(&m);
        assert!(saved.iter().all(|l| is_saved(&l.name) && l.values.len() == m.pos.len()));
        let mut back = SculptMesh::icosphere(4, 1.0);
        import(&mut back, &saved);
        assert_eq!(stack(&back).unwrap().list, st.list);
        assert_eq!(back.layers.len(), m.layers.len());
        for c in 0..m.layers.len() {
            assert_eq!(back.layers.channel(c).values, m.layers.channel(c).values);
        }
        // A mesh with a different number of points takes none of it.
        let mut other = SculptMesh::icosphere(3, 1.0);
        import(&mut other, &saved);
        assert!(stack(&other).is_none());
    }

    #[test]
    fn the_cards_packed_offsets_read_back_close() {
        let unpack = |w: u32, longest: f32| {
            let e = glam::Vec2::new((w & 1023) as f32, ((w >> 10) & 1023) as f32) / 511.5 - glam::Vec2::ONE;
            let mut d = Vec3::new(e.x, e.y, 1.0 - e.x.abs() - e.y.abs());
            if d.z < 0.0 {
                d = Vec3::new((1.0 - d.y.abs()) * if d.x >= 0.0 { 1.0 } else { -1.0 }, (1.0 - d.x.abs()) * if d.y >= 0.0 { 1.0 } else { -1.0 }, d.z);
            }
            d.normalize() * ((w >> 20) as f32 / 4095.0 * longest)
        };
        for w in [Vec3::new(0.01, -0.02, 0.03), Vec3::new(0.0, 0.0, -0.05), Vec3::new(-0.04, 0.001, 0.0), Vec3::new(0.0, 0.03, 0.0)] {
            let back = unpack(pack_offset(w, 0.06), 0.06);
            assert!((back - w).length() < 0.0006, "{w:?} came back as {back:?}");
        }
        assert_eq!(pack_offset(Vec3::ZERO, 0.06), 0);
    }
}
