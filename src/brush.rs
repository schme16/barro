//! Sculpt brushes and the stroke that carries them.
//!
//! A dab finds the pages its sphere reaches, works out every vertex's new place a page per core
//! (reading only old positions, so the order never matters), then writes them. Each stroke keeps
//! the first position of every vertex it moved, which is all undo needs. What a frame changed is
//! gathered in `Dirty`, so normals, bounds and the GPU upload cover only that.

use glam::{Affine3A, Mat3A, Vec3};
use std::sync::Arc;

use rayon::prelude::*;

use crate::automask::{Auto, Curve};
use crate::geodesic::Reach;
use crate::mesh::{DAB_PAR, PAGE, SculptMesh, par_collect};
use crate::shape::{Shape, Spin, Stamp, TIP_REACH};
use crate::vdm::Vdm;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Tool {
    /// Builds up (or digs, inverted) along the surface under the brush.
    Draw,
    /// Lays a flat layer of clay that builds to a height and stops, however often dabs overlap.
    Clay,
    /// Lays strips with a square, soft-edged tip that turns with the stroke; each pass adds a layer.
    ClayBuildup,
    /// Swells along each vertex's own normal.
    Inflate,
    /// Evens out bumps.
    Smooth,
    /// Presses towards the plane under the brush.
    Flatten,
    /// Planes off what stands above the plane under the brush, and never fills a hollow (inverted, it fills hollows and leaves peaks).
    Scrape,
    /// Smooths without rounding creases or silhouette corners, and without shrinking the volume.
    Polish,
    /// Pulls towards the brush's centre, sharpening creases.
    Pinch,
    /// Cuts a channel along the stroke and lifts a lip either side of it: eyelids, lips, scars, folds.
    DamStandard,
    /// A sharp, narrow line along the stroke, cut in (or, inverted, raised out).
    Crease,
    /// A sewn seam along the stroke: a narrow groove with a puffed lip either side, as plush and felt have where two pieces are joined (cut in; inverted, a piped ridge with a dip either side).
    Seam,
    /// Drags what was under the brush when the stroke began.
    Grab,
    /// Paints the mask (inverted, rubs it out); masked clay doesn't move.
    Mask,
    /// Paints colour on the clay (inverted, rubs it off); nothing moves, and masked clay isn't painted (see `colour.rs`).
    Paint,
    /// Puts the triangles under the brush in the current face set (inverted, takes them out of any); nothing moves.
    FaceSet,
    /// Paints the points pinned earlier back, with the brush's falloff and strength; masked clay resists (see `history.rs`).
    History,
    /// Lays a vector displacement stamp whole: a horn, an ear, a boss, sideways as well as up (see `vdm.rs`). Press for one at the ring's size, or drag out from the middle to size and turn it.
    Stamp,
    /// Pulls what's under the brush along with it as the stroke goes, drawing a tendril out (best with dynamic topology on).
    SnakeHook,
    /// Drags a broad, springy area the way a lump of rubber gives: the middle follows the pointer and the clay round it follows less and less, without pinching or losing volume.
    ElasticGrab,
    /// Not a brush: a lasso, line or box drawn in the view trims, slices or splits the model along it (see `cut.rs`).
    Cut,
    /// Not a brush: draw a curve on the clay or in the air and a tube is built along it, to make as an object of its own (see `tube.rs`).
    Tube,
    /// Not a brush: draw a side outline and spin it into a vase, column or helmet, to make as an object of its own (see `lathe.rs`).
    Lathe,
    /// Not a brush: draw an outline round something (a picture laid on a view) and it is made a slab of clay with a rounded edge, to make as an object of its own (see `trace.rs`).
    Trace,
    /// Not a brush: grab a hand, a foot or the head of a rigged model and drag to pose it; Rig it in its panel puts the skeleton in (see `app/rigit.rs`).
    Rig,
    /// Not a brush: drag on the model to lay a line along its edges, a guide for the quad retopology to follow or a seam for the bake export to cut along (see `lines.rs`).
    Lines,
}

impl Tool {
    /// Builds to a height its strength sets, so a merged dab mustn't press harder (see `Stroke::merged`).
    pub fn caps_height(self) -> bool {
        matches!(self, Tool::Clay | Tool::ClayBuildup)
    }

    /// Whether the window offers it: the brush panel, the quick menu and the key editor. Paint is left out for now (colour belongs to Umber; the user asked to keep
    /// it for scripts and agents only), so it is reached by `BARRO_TOOL=paint` or a saved setting, and the rest of it (its bar, fills, saving, export) works as before.
    pub fn in_window(self) -> bool {
        self != Tool::Paint
    }

    pub const ALL: [Tool; 26] = [Tool::Draw, Tool::Clay, Tool::ClayBuildup, Tool::Inflate, Tool::Smooth, Tool::Flatten, Tool::Scrape, Tool::Polish, Tool::Pinch, Tool::DamStandard, Tool::Crease, Tool::Seam, Tool::Stamp, Tool::Grab, Tool::ElasticGrab, Tool::SnakeHook, Tool::Mask, Tool::Paint, Tool::FaceSet, Tool::History, Tool::Cut, Tool::Tube, Tool::Lathe, Tool::Trace, Tool::Rig, Tool::Lines];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Draw => "Draw",
            Tool::Clay => "Clay",
            Tool::ClayBuildup => "Clay buildup",
            Tool::Inflate => "Inflate",
            Tool::Smooth => "Smooth",
            Tool::Flatten => "Flatten",
            Tool::Scrape => "Scrape",
            Tool::Polish => "Polish",
            Tool::Pinch => "Pinch",
            Tool::DamStandard => "Dam standard",
            Tool::Crease => "Crease",
            Tool::Seam => "Seam",
            Tool::Grab => "Grab",
            Tool::Mask => "Mask",
            Tool::Paint => "Paint",
            Tool::FaceSet => "Face set",
            Tool::History => "History",
            Tool::Stamp => "Stamp",
            Tool::SnakeHook => "Snake hook",
            Tool::ElasticGrab => "Elastic grab",
            Tool::Cut => "Cut",
            Tool::Tube => "Tube",
            Tool::Lathe => "Lathe",
            Tool::Trace => "Trace",
            Tool::Rig => "Rig",
            Tool::Lines => "Lines",
        }
    }

    /// The tool a name picks, ignoring case, spaces and dashes (`clay buildup`, `ClayBuildup`).
    pub fn parse(name: &str) -> Option<Tool> {
        let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        let want = squash(name);
        Tool::ALL.into_iter().find(|t| squash(t.name()) == want)
    }

    /// The key that picks it as Barro comes (`keymap.rs` holds what is in use). The number row, 1 to 9 then 0, is for the ten brushes reached for most, in the panel's order; every other brush has a letter that says its name (the scheme is in the README, and `toolpanel` tests that no two share one). A brush with `None` has no key yet.
    pub fn key(self) -> Option<egui::Key> {
        use egui::Key::*;
        Some(match self {
            Tool::Draw => Num1,
            Tool::Clay => Num2,
            Tool::ClayBuildup => Num3,
            Tool::Inflate => Num4,
            Tool::Smooth => Num5,
            Tool::Flatten => Num6,
            Tool::Pinch => Num7,
            Tool::Grab => Num8,
            Tool::DamStandard => Num9,
            Tool::Mask => Num0,
            // Not in the window for now (see `in_window`), so no key.
            Tool::Paint => return None,
            Tool::Crease => C,
            // Letters that say its name are taken (S is Silhouette's), so it has none until you give it one in the key editor.
            Tool::Seam => return None,
            Tool::Scrape => R,
            Tool::Polish => P,
            Tool::FaceSet => G,
            Tool::History => T,
            Tool::SnakeHook => K,
            Tool::ElasticGrab => E,
            Tool::Cut => L,
            Tool::Tube => U,
            Tool::Lathe => J,
            // Every letter is taken: it is in the Curves menu and the brush panel.
            Tool::Trace => return None,
            // I, for impression (N and O are New and Open's, and Y is the Tips and stamps panel's).
            Tool::Stamp => I,
            Tool::Rig => Z,
            // Letters that say its name are taken (L is Cut's): it is in the brush panel, and a key can be given it in the key editor.
            Tool::Lines => return None,
        })
    }

    /// What its key is called on the keyboard now (yours, if you've changed it in the key editor).
    pub fn key_label(self) -> Option<String> {
        crate::keymap::hint(crate::keymap::Action::Tool(self))
    }

    /// Whether the stroke takes hold when it begins and then follows the pointer in the view's plane, instead of laying dabs on the surface under it.
    pub fn drags(self) -> bool {
        matches!(self, Tool::Grab | Tool::ElasticGrab | Tool::SnakeHook)
    }

    /// Whether a falloff curve means anything to it (the line brushes cut their own section, Clay buildup has its square, Face set takes whole triangles, Elastic grab has its own spring).
    pub fn takes_falloff(self) -> bool {
        !matches!(self, Tool::ClayBuildup | Tool::DamStandard | Tool::Crease | Tool::Seam | Tool::FaceSet | Tool::ElasticGrab | Tool::Stamp)
    }

    /// Whether it can stamp a tip: the brushes that lay or take away a dab's worth, the mask and the history brush, and Grab (the tip is the shape of what it takes hold of); not the ones that follow a line, hook or spring, or paint a set.
    pub fn takes_tip(self) -> bool {
        matches!(self, Tool::Draw | Tool::Clay | Tool::Inflate | Tool::Smooth | Tool::Flatten | Tool::Scrape | Tool::Polish | Tool::Pinch | Tool::Mask | Tool::Paint | Tool::History | Tool::Grab)
    }

    /// Whether it has two ways to work that the tool bar's Add and Dig choose between (Alt flips it for a stroke): build up or press in, swell or shrink,
    /// cut a line in or raise it. Not the mask, paint and face set, which put on and rub off, nor the ones with no other way.
    pub fn digs(self) -> bool {
        matches!(self, Tool::Draw | Tool::Clay | Tool::ClayBuildup | Tool::Inflate | Tool::DamStandard | Tool::Crease | Tool::Seam)
    }

    /// Whether the brush follows the stroke's heading, and so waits for the first bit of travel.
    fn follows_heading(self) -> bool {
        matches!(self, Tool::ClayBuildup | Tool::DamStandard | Tool::Crease | Tool::Seam)
    }
}

/// One dab of a brush.
#[derive(Clone, Copy, Debug)]
pub struct Dab {
    pub centre: Vec3,
    pub radius: f32,
    /// 0..1, already through the pressure curve.
    pub strength: f32,
    /// Dig instead of build, shrink instead of swell.
    pub invert: bool,
}

/// `n` zeros, with room kept for the pages dynamic topology adds mid-stroke, so the first of them doesn't copy the list.
fn with_spare(n: usize) -> Vec<u32> {
    let mut v = Vec::with_capacity(n + 16 * crate::mesh::PAGE);
    v.resize(n, 0);
    v
}

/// What changed this frame, for normals, bounds and upload.
#[derive(Default)]
pub struct Dirty {
    /// A stamp per vertex: equal to `stamp` when the vertex is already listed.
    seen: Vec<u32>,
    stamp: u32,
    pub moved: Vec<u32>,
    /// While a hook lays its dabs (`settling`), every point each dab moves, repeats and all, for `settle` to refit; empty otherwise.
    recent: Vec<u32>,
    settling: bool,
    pub pages: Vec<usize>,
    /// Pages whose mask changed: they need sending, but not new normals or bounds.
    mask_pages: Vec<usize>,
    /// Which triangles are hidden changed: the card's list of what to draw is made again.
    pub hide_changed: bool,
    /// An undo or redo changed the sculpt layers themselves (their strengths, their number): the points are worked out again from them
    /// (`sculptlayers::Settle`).
    pub layer_edit: bool,
    /// Which of the sculpt layers' channels (a bit each, the base first) had rows written this frame, for the save's copy of them
    /// (`io::snapshot::ChannelCaches`): a stroke on a layer writes that layer's alone, and one that moves the points only (the settling after a
    /// strength change) writes none.
    pub layer_rows: u64,
    /// Triangle slots dynamic topology wrote this frame (repeats and all): the card is sent just those.
    pub tri_slots: Vec<u32>,
    /// Undo or redo moved the object itself: the bits of its placement (12 numbers) xor what they were, for the window to carry out
    /// (the placement lives in the window, not the mesh). All zeros while nothing moved it.
    pub place: [u32; 12],
    /// Undo or redo moved a skeleton's joints: what moved, for the window to carry out (`skeleton::Skeleton::flip`).
    pub skel: Vec<std::sync::Arc<crate::skeleton::Moved>>,
    /// Undo or redo took a stroke of the weight brush back or forward: the points' words xor what they were, for the window to carry out.
    pub weights: Vec<std::sync::Arc<crate::skeleton::WeightXor>>,
    /// Rigs made or taken away that undo or redo carries out (`rig.rs`).
    pub rig: Vec<std::sync::Arc<crate::rig::Edit>>,
}

impl Dirty {
    pub fn begin(&mut self, verts: usize) {
        if self.seen.len() != verts {
            self.seen = with_spare(verts);
            self.stamp = 0;
        }
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.seen.fill(0);
            self.stamp = 1;
        }
        self.moved.clear();
        self.recent.clear();
        self.pages.clear();
        self.mask_pages.clear();
        self.hide_changed = false;
        self.layer_edit = false;
        self.layer_rows = 0;
        self.tri_slots.clear();
        self.place = [0; 12];
        self.skel.clear();
        self.rig.clear();
        self.weights.clear();
    }

    /// Room for `verts` vertices, mid-frame, when dynamic topology adds a page of them.
    pub fn grow(&mut self, verts: usize) {
        if self.seen.len() < verts {
            self.seen.resize(verts, 0);
        }
    }

    /// Triangle slot `t` was written.
    pub fn note_tri(&mut self, t: u32) {
        self.tri_slots.push(t);
    }

    /// The object's placement changed by this xor (see `place`); two in a frame come to the one that joins them.
    pub fn note_place(&mut self, xor: &[u32; 12]) {
        for (a, b) in self.place.iter_mut().zip(xor) {
            *a ^= b;
        }
    }

    /// Rows of these channels (bit `i` for channel `i`; `u64::MAX` for all of them) were written.
    pub fn note_layers(&mut self, channels: u64) {
        self.layer_rows |= channels;
    }

    /// Triangles were hidden or shown.
    pub fn note_hide(&mut self) {
        self.hide_changed = true;
    }

    /// Vertex `v` is drawn in another face set now: its page needs sending, nothing else (the same as a mask change).
    pub fn note_set(&mut self, v: u32) {
        self.note_mask(v);
    }

    /// Vertex `v`'s mask changed. Vertices of a page tend to arrive together, so a repeat of the
    /// last page isn't listed again.
    pub fn note_mask(&mut self, v: u32) {
        let page = v as usize / crate::mesh::PAGE;
        if self.mask_pages.last() != Some(&page) {
            self.mask_pages.push(page);
        }
    }

    pub fn note(&mut self, v: u32) {
        if self.settling {
            self.recent.push(v);
        }
        if self.seen[v as usize] != self.stamp {
            self.seen[v as usize] = self.stamp;
            self.moved.push(v);
        }
    }

    /// Bounds brought up to date mid-frame, for dabs that go on to search the clay the ones before them moved (a hook carries clay out of
    /// its pages' old bounds, and the next dab's search and dynamic topology missed it). What moved since `settling` went on, or since the
    /// last settle, is refitted; the normals wait for the frame's `finish`.
    pub fn settle(&mut self, mesh: &mut SculptMesh) {
        if self.recent.is_empty() {
            return;
        }
        let mut pages: Vec<usize> = self.recent.iter().map(|&v| v as usize / crate::mesh::PAGE).collect();
        pages.sort_unstable();
        pages.dedup();
        mesh.refit(&pages, &self.recent);
        self.recent.clear();
    }

    /// Notes each dab's points for `settle` from now on (on), or stops (off).
    pub fn settling(&mut self, on: bool) {
        self.settling = on;
        self.recent.clear();
    }

    /// Every page the frame has changed so far, listed or not yet: the ones `finish` will list, and the pages of the points moved since (an
    /// undo or a dynamic topology step lands before the frame's `finish`). A save copy taken in between has to know about all of them.
    pub fn pending_pages(&self) -> Vec<usize> {
        let mut pages: Vec<usize> = self.pages.iter().chain(&self.mask_pages).copied().collect();
        let mut last = usize::MAX;
        for &v in &self.moved {
            let page = v as usize / crate::mesh::PAGE;
            if page != last {
                pages.push(page);
                last = page;
            }
        }
        pages.sort_unstable();
        pages.dedup();
        pages
    }

    /// After the dabs: refresh normals of the moved vertices and their neighbours, refit the
    /// bounds, and list the pages to upload.
    pub fn finish(&mut self, mesh: &mut SculptMesh) {
        if !self.mask_pages.is_empty() {
            self.pages.append(&mut self.mask_pages);
            self.pages.sort_unstable();
            self.pages.dedup();
        }
        if self.moved.is_empty() {
            return;
        }
        let moved = self.moved.clone();
        let mut ring = moved.clone();
        for &v in &moved {
            for &n in mesh.neighbours(v) {
                if self.seen[n as usize] != self.stamp {
                    self.seen[n as usize] = self.stamp;
                    ring.push(n);
                }
            }
        }
        mesh.refresh_normals(&ring);
        self.pages.extend(ring.iter().map(|&v| v as usize / crate::mesh::PAGE));
        self.pages.sort_unstable();
        self.pages.dedup();
        mesh.refit(&self.pages, &moved);
        // Done with these; the pages stay listed for the upload.
        self.moved.clear();
    }
}

/// The before picture of a stroke, for undo.
#[derive(Default)]
pub struct Before {
    seen: Vec<u32>,
    stamp: u32,
    pub verts: Vec<u32>,
    pub pos: Vec<Vec3>,
    /// With sculpt layers (`sculptlayers.rs`): each kept point's row of every channel as it stood, a row a point of `verts`.
    pub rows: Vec<f32>,
    /// A mask stroke keeps the old mask values here instead of positions (a stroke is one or the
    /// other, so the two share `seen`).
    pub mask: Vec<f32>,
    /// A paint stroke keeps the old colours here, as a mask stroke does its values.
    pub colour: Vec<u32>,
    /// A face set stroke keeps the triangles it changed and the numbers they had (a stroke is one kind or another, so
    /// the vertices' lists above stay empty).
    pub sets_tris: Vec<u32>,
    pub sets_old: Vec<u16>,
    /// For the brushes that cap a vertex's rise against where it began: each vertex's place in
    /// `verts` and `pos`, good while `seen` says it was kept this stroke. Only sized (4 bytes a
    /// vertex) for strokes that ask for it.
    slot: Vec<u32>,
    indexed: bool,
    /// An indexed stroke's kept points' normals as they began, beside `pos`: the plane a dab builds to leans with these, not with the normals each frame
    /// brings up to date, or the strip would step at every frame (see `surface_sums`). Let go of as the stroke ends.
    nrm: Vec<Vec3>,
    /// A stroke with cavity or peaks on keeps each vertex's curvature from the first dab that reached
    /// it (NaN until then); it lives here so strokes reuse the room.
    curve: Vec<f32>,
}

impl Before {
    pub(crate) fn begin(&mut self, verts: usize, indexed: bool) {
        self.indexed = indexed;
        if indexed && self.slot.len() != verts {
            self.slot = with_spare(verts);
        }
        if self.seen.len() != verts {
            self.seen = with_spare(verts);
            self.stamp = 0;
        }
        self.stamp = self.stamp.wrapping_add(1).max(1);
        self.verts.clear();
        self.pos.clear();
        self.nrm.clear();
        self.rows.clear();
        self.mask.clear();
        self.colour.clear();
        self.sets_tris.clear();
        self.sets_old.clear();
    }

    /// Room for `verts` vertices, mid-stroke, when dynamic topology adds a page of them.
    pub fn grow(&mut self, verts: usize) {
        if self.seen.len() < verts {
            self.seen.resize(verts, 0);
        }
        if self.indexed && self.slot.len() < verts {
            self.slot.resize(verts, 0);
        }
        if !self.curve.is_empty() && self.curve.len() < verts {
            self.curve.resize(verts, f32::NAN);
        }
    }

    pub fn keep(&mut self, v: u32, p: Vec3, n: Vec3, layers: &crate::layers::Layers) {
        if self.seen[v as usize] != self.stamp {
            self.seen[v as usize] = self.stamp;
            if self.indexed {
                self.slot[v as usize] = self.verts.len() as u32;
                self.nrm.push(n);
            }
            self.verts.push(v);
            self.pos.push(p);
            if !layers.is_empty() {
                layers.read_row(v as usize, &mut self.rows);
            }
        }
    }

    /// A vertex the stroke made (dynamic topology split an edge into it) has no place from before the stroke: what is kept for it is where it stands now.
    pub(crate) fn born(&mut self, v: u32, p: Vec3, n: Vec3) {
        // (Only a stroke that looks vertices up by number keeps it; the others never take their points back.)
        if self.indexed && self.seen[v as usize] == self.stamp {
            self.pos[self.slot[v as usize] as usize] = p;
            self.nrm[self.slot[v as usize] as usize] = n;
        }
    }

    /// Where vertex `v` stood when the stroke began: its kept position, or `now` if the stroke
    /// hasn't moved it yet. Needs an indexed stroke.
    fn start(&self, v: usize, now: Vec3) -> Vec3 {
        if self.seen[v] == self.stamp { self.pos[self.slot[v] as usize] } else { now }
    }

    /// Vertex `v`'s normal when the stroke began, as `start` is its place. Needs an indexed stroke.
    fn start_normal(&self, v: usize, now: Vec3) -> Vec3 {
        if self.seen[v] == self.stamp { self.nrm[self.slot[v] as usize] } else { now }
    }

    pub(crate) fn keep_mask(&mut self, v: u32, m: f32) {
        if self.seen[v as usize] != self.stamp {
            self.seen[v as usize] = self.stamp;
            self.verts.push(v);
            self.mask.push(m);
        }
    }

    pub(crate) fn keep_colour(&mut self, v: u32, c: u32) {
        if self.seen[v as usize] != self.stamp {
            self.seen[v as usize] = self.stamp;
            self.verts.push(v);
            self.colour.push(c);
        }
    }
}

/// A stroke in progress.
pub struct Stroke {
    pub tool: Tool,
    /// How many dabs the one being laid stands for (more than one when a busy frame spread them out, see `strokepath::Walker`). Clay moves each point as
    /// far as that many would have instead of pressing harder, since its strength is the layer's height (Clay buildup takes a point all the way at once).
    merged: f32,
    pub before: Before,
    /// Grab: the vertices it holds, how a drag turns into each one's own movement, and where they started.
    grabbed: Vec<Vec<Held>>,
    pub grab_origin: Vec3,
    /// Clay buildup: which way the stroke is heading (smoothed) and where its last dab was, so the
    /// square tip can turn with it.
    heading: Vec3,
    last_centre: Option<Vec3>,
    /// Which way the pen leans over the surface, in the model's space, when tilt steers the tip.
    /// Its length is how far (0..1). It turns the square tip and tilts Flatten's plane.
    lean: Option<Vec3>,
    /// Scrape: hold the plane from the stroke's first contact (its normal and point) instead of
    /// measuring one under every dab, and the plane held so far. Each copy of a dab gets it carried
    /// through that copy's own symmetry.
    pub lock_plane: bool,
    /// Flatten and Scrape: Trim. The plane is held from the stroke's first contact (as `lock_plane` holds it, a Flatten's with the pen's lean
    /// taken in once) and the clay on its outer side goes onto it, the middle of the tip all the way and never past, so one pass leaves a
    /// crisp flat facet. Clay on the plane's inner side is left alone (inverted: the other way round).
    pub trim: bool,
    /// Face set: the set the stroke paints.
    pub set_id: u16,
    /// Paint: the colour it lays, red, green and blue (sRGB).
    pub paint: [u8; 3],
    locked: Option<(Vec3, Vec3)>,
    /// What this stroke protects for itself, and the model's size the curvature is measured against.
    auto: Auto,
    /// The face set each copy of the stroke began in, for the Face set border auto-mask (found at a copy's first dab).
    held: Vec<Option<u16>>,
    size: f32,
    /// Where each dab lands: the dab itself (the identity) and then its symmetry copies.
    copies: Vec<Affine3A>,
    /// History: the points to paint back, one for each vertex.
    pin: Option<std::sync::Arc<Vec<Vec3>>>,
    /// Dynamic topology for this stroke: what it was asked for, and its working lists.
    topo: Option<(crate::topo::Settings, Box<crate::topo::Topo>)>,
    /// How this brush fades from the middle to the rim, and the tip it stamps (see `shape.rs`).
    shape: Shape,
    /// Which way is right on the view as the stroke began, in the model's space, for a tip that stays square to it.
    view_way: Option<Vec3>,
    /// Snake hook: where the hook is, and the way it's been carried this dab (the dabs move the clay by it).
    hook: Option<Hook>,
    /// Stamp: the stamp being laid, and which way it is turned (the stamp's "along", in the model's space; none until it is told).
    vdm: Option<Arc<Vdm>>,
    turn: Option<Vec3>,
    /// Stamp, laid over several frames (`stampsweep.rs`): the lay in hand, the pages it has changed (so a lay of another size takes them back), and
    /// whether the stroke has gone over to laying that way (once it has, it stays so: the way back to the one-go lay would take back every page at once).
    sweep: Option<Box<stampsweep::Sweep>>,
    laid: Vec<usize>,
    sliced: bool,
    /// Stamp with dynamic topology: where the points were last split to the stamp's detail (the middle and the radius), so a lay inside it doesn't split again.
    refined: Vec<(Vec3, f32)>,
    /// Stamp, laid over several frames: the normal each copy stood on at the stroke's first lay, kept so a lay of another size stands as the first did (measured from
    /// the clay the stamp has already lifted it would lean further each time).
    stamp_normals: Vec<Option<Vec3>>,
    /// Symmetry: how much of each point's weight each copy of the stroke has laid so far (the weights of its dabs summed, strength and all), a number for each
    /// copy side by side for each point, made as the stroke needs it (see `Stroke::cap_copies`).
    reached: Vec<f32>,
    /// The card's rule for the copies that reach one another: each dab's copies merged on their own, with no memory of the dabs before (see `Stroke::per_dab`).
    per_dab: bool,
}

mod stampsweep;

/// Snake hook's hold on the clay: the point it drags, where it began, how big it is and how far it may go.
struct Hook {
    at: Vec3,
    origin: Vec3,
    radius: f32,
    /// How far from where it began the hook may be taken (none with dynamic topology, which makes the points a long pull needs).
    limit: Option<f32>,
    /// The move the dab being laid makes, set before each.
    step: Vec3,
    /// Where the pointer last asked it to go (within the limit), and how hard: a hook that fell behind is laid the rest of the way when the pen lifts.
    goal: Vec3,
    strength: f32,
    /// How much the hook narrows as it is pulled, 0 (not at all) to 1 (to its least, `HOOK_TIP_LEAST` of its size, by `HOOK_LIMIT` radii out).
    taper: f32,
}

/// How big a tapering hook gets at its least, as a share of its size: the point of the tendril, not nothing, so the dabs there still find clay.
pub const HOOK_TIP_LEAST: f32 = 0.12;

/// The radius a hook of `radius` has once it has been pulled `pulled` (in the same units): all of it with no taper, and with taper 1 it narrows in a straight line
/// to `HOOK_TIP_LEAST` of itself `HOOK_LIMIT` radii out, so a long pull draws a cone.
pub fn hook_radius(radius: f32, taper: f32, pulled: f32) -> f32 {
    let along = (pulled / (radius.max(1e-9) * HOOK_LIMIT)).max(0.0);
    radius * (1.0 - taper.clamp(0.0, 1.0) * along).clamp(HOOK_TIP_LEAST, 1.0)
}

/// How far, in brush radii, a hook may be taken with no new points being made for it: past that the clay is only stretched thin.
pub const HOOK_LIMIT: f32 = 3.0;

/// The longest step one hook dab takes, in brush radii. A longer one moves the clay further than dynamic topology's splits under it can follow,
/// and a fast pull came apart in needles and folds (a hook taken 8 radii in 12 dabs: 470 folded edges at 0.67 radius a step, none at 0.35). A hook
/// that can't keep up in a frame's dabs falls behind the pointer and catches up on the frames after.
const HOOK_STEP: f32 = 0.35;

/// Whether a copy is a mirror across one plane (a reflection: it turns the hand over and its three axes keep one and flip two).
fn is_reflection(t: &Affine3A) -> bool {
    let r = t.matrix3;
    r.determinant() < 0.0 && (r.x_axis.x + r.y_axis.y + r.z_axis.z - 1.0).abs() < 1e-3
}

/// An Inflate move of a point from `from` to `to` with the part that takes it towards a mirror plane (`plane`: its normal and how far it is along it) held back: all of it on the plane
/// and less the further out, to nothing a radius away. Two mounds a stroke across the plane grows towards each other (its far half is the near half's mirror
/// image) lean their slopes' normals towards the plane, and points pushed along them from both sides ran across it and folded, so the normals there turned in
/// and the ridge sank to under a third of its height at the plane (a stroke not mirrored goes on over it, its points drifting the way it goes).
fn held_off_plane(plane: [f32; 4], from: Vec3, to: Vec3, radius: f32) -> Vec3 {
    let n = Vec3::new(plane[0], plane[1], plane[2]);
    let side = from.dot(n) - plane[3];
    // A radius or more from the plane nothing is held (and most points are there, so they go no further).
    if side.abs() >= radius {
        return to;
    }
    let way = n * side.signum();
    let toward = (to - from).dot(way);
    if side == 0.0 || toward >= 0.0 {
        return to;
    }
    to - way * (toward * (1.0 - side.abs() / radius.max(1e-9)).clamp(0.0, 1.0))
}

/// One vertex a dab asks to change, kept as a change (not a place) so the copies of a dab that
/// overlap can be merged into one. A mask stroke keeps its change to the mask in `d.x`.
#[derive(Clone, Copy)]
struct Move {
    v: u32,
    d: Vec3,
    /// The brush weight(s) behind `d`: summed over the copies that reached the vertex, and the
    /// largest of them.
    w_sum: f32,
    w_max: f32,
    /// The vertex's curvature, when this dab is the first of the stroke to reach it.
    fresh: f32,
}

impl Move {
    /// What the vertex does: the copies' changes averaged by weight, at the strength of the
    /// strongest, so a vertex two copies both reach is moved once and not twice.
    fn delta(&self) -> Vec3 {
        if self.w_sum > 0.0 { self.d * (self.w_max / self.w_sum) } else { Vec3::ZERO }
    }
}

/// The pages' moves one after another, in one list (sized first, so it isn't grown as it fills).
fn joined(parts: Vec<Vec<Move>>) -> Vec<Move> {
    let mut out = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    for p in parts {
        out.extend_from_slice(&p);
    }
    out
}

/// Two lists of moves, each in vertex order, as one in vertex order with the repeats combined.
fn merge_moves(a: Vec<Move>, b: Vec<Move>) -> Vec<Move> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].v.cmp(&b[j].v) {
            std::cmp::Ordering::Less => {
                out.push(a[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(b[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                let (x, y) = (a[i], b[j]);
                out.push(Move { v: x.v, d: x.d + y.d, w_sum: x.w_sum + y.w_sum, w_max: x.w_max.max(y.w_max), fresh: if x.fresh.is_nan() { y.fresh } else { x.fresh } });
                i += 1;
                j += 1;
            }
        }
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
}

/// A vertex Grab holds: how a drag turns into its own movement (the copies' linear parts, averaged
/// by their holds), the strongest hold on it, and where it stood when the stroke began.
struct Held {
    v: u32,
    w_max: f32,
    turn: Mat3A,
    start: Vec3,
}

/// A Topological walk made before the press it's for: where it started from, how far it went, and what it found.
pub struct Prewalk {
    centre: Vec3,
    reach: f32,
    walk: Reach,
}

impl Prewalk {
    /// Whether this walk is the one a press at `centre` reaching `reach` would make.
    pub fn is_for(&self, centre: Vec3, reach: f32) -> bool {
        self.reach == reach && self.centre.distance_squared(centre) < 1e-12
    }
}

/// A hold while the copies' finds are merged: vertex, holds summed, strongest hold, where it started, and each copy's linear part times its hold, summed.
type Hold = (u32, f32, f32, Vec3, Mat3A);

/// Two lists of holds, each in vertex order, as one in vertex order with the repeats combined.
fn merge_holds(a: Vec<Hold>, b: Vec<Hold>) -> Vec<Hold> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => {
                out.push(a[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(b[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                let (x, y) = (a[i], b[j]);
                out.push((x.0, x.1 + y.1, x.2.max(y.2), x.3, x.4 + y.4));
                i += 1;
                j += 1;
            }
        }
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
}

/// Elastic grab: how many brush radii the spring reaches (it's nothing there), where its smooth end begins, and the two softnesses (in
/// radii) of the two Kelvinlets it's made of: the inner one is how wide the middle that moves as one is, the outer one is how far the pull is felt.
pub const ELASTIC_REACH: f32 = 2.0;
const ELASTIC_FADE: f32 = 1.2;
const ELASTIC_IN: f32 = 0.4;
const ELASTIC_OUT: f32 = 1.1;

/// How a point `off` from the middle of an elastic grab (`d` away along the surface) moves, as a matrix on the pointer's move.
/// It's the bi-scale regularised Kelvinlet of de Goes and James (2017): the answer to a point load on an elastic solid, with the
/// Poisson ratio at a half so the solid can't change volume. Each Kelvinlet is `(1 / 2 re + e^2 / 2 re^3) f + (1 / 2 re^3) (off . f) off`
/// (`re` the distance with the softness `e` added in quadrature, finite and smooth at the middle, so nothing pinches); the softer one
/// is taken from the sharper, which cancels the slow 1/distance tail every Kelvinlet has and leaves one that dies off as 1/distance^3.
/// It's scaled so the point at the middle goes exactly as far as the pointer. Being divergence free, the clay isn't made or lost:
/// it's pushed aside and drawn along the way rubber is. A smooth window takes the last of it to nothing at `ELASTIC_REACH`, so the pull has an end.
fn kelvin(off: Vec3, d: f32, r: f32) -> Mat3A {
    let (e1, e2) = (r * ELASTIC_IN, r * ELASTIC_OUT);
    let parts = |e: f32| {
        let re2 = d * d + e * e;
        let re = re2.sqrt();
        let re3 = re2 * re;
        (0.5 / re + 0.5 * e * e / re3, 0.5 / re3)
    };
    let ((i1, d1), (i2, d2)) = (parts(e1), parts(e2));
    let scale = 1.0 / (1.0 / e1 - 1.0 / e2);
    let x = ((d - r * ELASTIC_FADE) / (r * (ELASTIC_REACH - ELASTIC_FADE))).clamp(0.0, 1.0);
    let window = 1.0 - x * x * (3.0 - 2.0 * x);
    let off = glam::Vec3A::from(off);
    let outer = Mat3A::from_cols(off * off.x, off * off.y, off * off.z);
    (Mat3A::IDENTITY * (i1 - i2) + outer * (d1 - d2)) * (scale * window)
}

/// How far a fully leaning pen tilts Flatten's plane (the lean's flat part is added to the normal, so 0.8 is about 40 degrees).
const PLANE_LEAN: f32 = 0.8;

/// How far past its radius the square tip's corners reach, so the search takes them in.
const SQUARE_REACH: f32 = 1.25;

/// Clay buildup's tip: a square on the surface, one side along the stroke, soft at its edges.
struct Tip {
    along: Vec3,
    across: Vec3,
    half: f32,
}

impl Tip {
    fn new(normal: Vec3, heading: Vec3, r: f32) -> Tip {
        // The stroke's heading flattened onto the surface; with no heading yet, any way along it.
        let flat = heading - normal * heading.dot(normal);
        let along = flat.try_normalize().unwrap_or_else(|| normal.any_orthonormal_vector());
        Tip { along, across: normal.cross(along), half: r * 0.9 }
    }

    /// The same tip for a mirrored copy: the way across flips with it, so the copy is the tip's mirror image and not the tip turned half round
    /// (the cross product alone keeps the hand, which turned a tiled tip's rows out of line across the mirror).
    fn mirrored(self, mirrored: bool) -> Tip {
        Tip { across: if mirrored { -self.across } else { self.across }, ..self }
    }

    /// 1 across the middle, easing to 0 at the edges; 0 outside the square.
    fn weight(&self, off: Vec3) -> f32 {
        let t = off.dot(self.along).abs().max(off.dot(self.across).abs()) / self.half;
        let x = ((t - 0.65) / 0.35).clamp(0.0, 1.0);
        1.0 - x * x * (3.0 - 2.0 * x)
    }
}

/// The face set under a dab: the set most of the nearest point's triangles are in.
fn set_under(mesh: &SculptMesh, at: Vec3, radius: f32) -> u16 {
    let near = mesh.pages_near(at, radius).into_iter().flat_map(|p| mesh.page_range(p)).filter(|&v| mesh.alive(v)).min_by(|&a, &b| mesh.pos[a].distance_squared(at).total_cmp(&mesh.pos[b].distance_squared(at)));
    near.map_or(0, |v| mesh.sets.vert(v))
}

/// How many times a dab's reach a carving brush cuts at its deepest.
const CARVE_DEPTH: f32 = 1.0;

/// The two carving brushes' cross-section, for a vertex `off` from the dab's centre. The line runs
/// along the stroke's heading; how far a vertex is across it (in half widths, 0 on the line, 1 at the
/// edge) sets the profile, and how far along it (in radii) fades the dab out, so overlapping dabs
/// join into one even line. Returns how far to move along the normal (negative digs) and the pull
/// across the surface towards the line, or None where the dab doesn't reach. `lift` is how far a
/// full dab moves the surface, `pull` how hard it draws the sides in.
fn carve(tool: Tool, tip: &Tip, off: Vec3, r: f32, lift: f32, pull: f32, sign: f32) -> Option<(f32, Vec3)> {
    let (along, across) = (off.dot(tip.along), off.dot(tip.across));
    let (half, depth, rim, squeeze) = match tool {
        Tool::Crease => (r * 0.4, 1.0, 0.0, 0.08),
        // A narrow groove between two rounded lips that stand as high as the groove is deep, and bunch in towards it as stitched cloth does.
        Tool::Seam => (r * 0.8, 0.7, 0.9, 0.06),
        _ => (r * 0.65, 0.9, 0.5, 0.04),
    };
    let t = across.abs() / half;
    let fade = falloff(along.abs(), r);
    if t >= 1.0 || fade <= 0.0 {
        return None;
    }
    let ease = |x: f32| { let x = x.clamp(0.0, 1.0); x * x * (3.0 - 2.0 * x) };
    // A V that is sharp on the line (Crease) or a rounded channel (Dam), and for Dam a lip beside it.
    let cut = match tool {
        Tool::Crease => (1.0 - t) * (1.0 - t),
        Tool::Seam => 1.0 - ease(t / 0.3),
        _ => 1.0 - ease(t / 0.5),
    };
    // Where the lip starts across the half width, and how wide it is (the seam's starts close to its groove and is broad and round).
    let (lip_from, lip_wide) = if tool == Tool::Seam { (0.12, 0.88) } else { (0.35, 0.65) };
    let lip = (std::f32::consts::PI * ((t - lip_from) / lip_wide).clamp(0.0, 1.0)).sin();
    let up = (rim * lip - depth * cut) * fade * lift * sign;
    // Sides draw in towards the line (and, inverted, away), more where the wall is steep.
    let draw = -across.signum() * (4.0 * t * (1.0 - t)) * fade * pull * squeeze * half * sign;
    Some((up, tip.across * draw.clamp(-across.abs(), across.abs())))
}

/// How much a neighbour counts towards Polish's average: its normal's agreement with the vertex's,
/// to the eighth power, so a neighbour across a crease or round a silhouette corner (normals well
/// apart) barely pulls, and the edge stays where it is.
fn edge_weight(a: Vec3, b: Vec3) -> f32 {
    let d = a.dot(b).max(0.0);
    let d2 = d * d;
    let d4 = d2 * d2;
    d4 * d4
}

/// The average of `v`'s neighbours, each weighted by `edge_weight`, with `at` giving a position;
/// None when every neighbour sits across an edge.
fn edge_average(mesh: &SculptMesh, v: u32, at: impl Fn(u32) -> Vec3) -> Option<Vec3> {
    let n = mesh.nrm[v as usize];
    let (mut sum, mut total) = (Vec3::ZERO, 0.0);
    for &m in mesh.neighbours(v) {
        let w = edge_weight(n, mesh.nrm[m as usize]);
        sum += at(m) * w;
        total += w;
    }
    (total > 1e-4).then(|| sum / total)
}

/// Taubin's two steps, shrink then swell back, so a surface smoothed again and again keeps its
/// volume, each over `edge_average` so creases and corners survive. All read old positions, so the
/// order dabs visit vertices in never matters.
const POLISH_SHRINK: f32 = 0.63;
const POLISH_SWELL: f32 = -0.67;
/// The two steps are gentler than Smooth's one for the same dab, so Polish asks a half more of them.
const POLISH_GAIN: f32 = 1.5;
/// How much of the gap to the pinned point a full-strength dab closes under the middle of the brush.
const HISTORY_RATE: f32 = 0.5;

/// Where the first (shrinking) step puts a vertex.
fn shrunk(mesh: &SculptMesh, m: u32) -> Vec3 {
    let p = mesh.pos[m as usize];
    edge_average(mesh, m, |k| mesh.pos[k as usize]).map_or(p, |a| p + (a - p) * POLISH_SHRINK)
}

/// The first step for every vertex of the pages a Polish dab touches, worked out once, since the
/// second step of each vertex wants it for the vertex's whole ring and the rings overlap.
struct Shrunk {
    /// Per page: where its first-step points are in `pages`, plus one (0 when it has none).
    slot: Vec<u32>,
    pages: Vec<Vec<Vec3>>,
}

impl Shrunk {
    fn new(mesh: &SculptMesh, touched: &[usize]) -> Shrunk {
        let pages = par_collect(touched, DAB_PAR, |&p| mesh.page_range(p).map(|v| shrunk(mesh, v as u32)).collect::<Vec<Vec3>>());
        let mut slot = vec![0u32; mesh.pages.len()];
        for (i, &p) in touched.iter().enumerate() {
            slot[p] = i as u32 + 1;
        }
        Shrunk { slot, pages }
    }

    /// The first step's point for `m`: kept if its page was worked out, done on the spot if not.
    fn at(&self, mesh: &SculptMesh, m: u32) -> Vec3 {
        let page = m as usize / crate::mesh::PAGE;
        match self.slot[page] {
            0 => shrunk(mesh, m),
            i => self.pages[i as usize - 1][m as usize % crate::mesh::PAGE],
        }
    }
}

/// Where Polish moves a vertex: `amount` of the way to where the two steps put it.
fn polish_target(mesh: &SculptMesh, first: &Shrunk, v: u32, pos: Vec3, amount: f32) -> Vec3 {
    let p1 = first.at(mesh, v);
    let Some(avg) = edge_average(mesh, v, |m| first.at(mesh, m)) else { return pos };
    let done = p1 + (avg - p1) * POLISH_SWELL;
    pos.lerp(done, amount.min(1.0))
}

/// The share of the way to its goal a point goes under `n` dabs that each take it `rate` of what is left. A merged dab goes as far as the dabs it
/// stands for: were it to take only `rate`, a point's height would hang on how many dabs happened to land near it, and the strip would ripple.
/// The binomial's first two terms stand in for the power, a few products where `powf` (or roots) cost a merged frame of fast Clay at 1.3 million
/// triangles nearly a millisecond: exact at two dabs, and within 8% of it at the widest a busy frame spreads them, which the height cap keeps from
/// ever overshooting. It never goes less far than one dab would.
#[inline]
pub fn approach(rate: f32, n: f32) -> f32 {
    if n == 1.0 {
        return rate;
    }
    let r = rate.clamp(0.0, 1.0);
    (r * n * (1.0 - r * (n - 1.0) * 0.5)).clamp(r, 1.0)
}

/// Smooth falloff: 1 at the centre, 0 at the rim, flat at both.
fn falloff(d: f32, r: f32) -> f32 {
    let t = (d / r).min(1.0);
    let s = 1.0 - t * t;
    s * s
}

impl Stroke {
    pub fn begin(tool: Tool, mesh: &SculptMesh, before: Before) -> Stroke {
        let mut before = before;
        before.begin(mesh.pos.len(), matches!(tool, Tool::Clay | Tool::ClayBuildup | Tool::Scrape | Tool::Stamp));
        Stroke { tool, merged: 1.0, before, grabbed: Vec::new(), grab_origin: Vec3::ZERO, heading: Vec3::ZERO, last_centre: None, lean: None, lock_plane: false, trim: false, set_id: 0, paint: [200, 60, 50], locked: None, auto: Auto::default(), held: Vec::new(), size: 1.0, copies: vec![Affine3A::IDENTITY], pin: None, topo: None, shape: Shape::default(), view_way: None, hook: None, vdm: None, turn: None, sweep: None, laid: Vec::new(), sliced: false, refined: Vec::new(), stamp_normals: Vec::new(), reached: Vec::new(), per_dab: false }
    }

    /// Turns on dynamic topology for the stroke: under each dab (and each symmetry copy of it) edges are split or collapsed to the settings' detail. Set once, as the stroke begins.
    pub fn dyntopo(&mut self, settings: crate::topo::Settings, mut topo: Box<crate::topo::Topo>, mesh: &mut SculptMesh) {
        topo.begin(mesh);
        topo.unrelaxed = !settings.relax;
        self.topo = Some((settings, topo));
    }

    /// Gives back the topology lists when the stroke is over (they're kept for the next stroke), with the record of what it changed.
    pub fn take_topo(&mut self) -> Option<Box<crate::topo::Topo>> {
        self.topo.take().map(|(_, t)| t)
    }

    /// Sets where each dab of the stroke lands (see `Symmetry::copies`). Set once, as the stroke begins.
    pub fn symmetry(&mut self, copies: Vec<Affine3A>) {
        self.copies = if copies.is_empty() { vec![Affine3A::IDENTITY] } else { copies };
    }

    /// Where a dab at `c` lands in each copy, the dab itself first. A copy that lands on the dab
    /// (it's on the plane, or on the axis) is the same dab and is left out.
    fn landings(&self, c: Vec3, radius: f32) -> Vec<(usize, Vec3)> {
        let mut out: Vec<(usize, Vec3)> = Vec::with_capacity(self.copies.len());
        for (k, t) in self.copies.iter().enumerate() {
            let at = t.transform_point3(c);
            if !out.iter().any(|(_, o)| o.distance_squared(at) < (radius * 0.02).powi(2)) {
                out.push((k, at));
            }
        }
        out
    }

    /// How the brush fades and what it stamps. Set once, as the stroke begins, with which way is right on the view (in the model's space) for a tip that stays square to it.
    pub fn shaped(&mut self, mut shape: Shape, view_right: Vec3) {
        shape.falloff = shape.weighing();
        self.shape = shape;
        self.view_way = Some(view_right);
    }

    /// Whether this stroke stamps a tip.
    fn stamping(&self) -> bool {
        self.tool.takes_tip() && self.shape.tip.is_some()
    }

    /// How far a dab's search reaches, in radii: past the ring for a square tip's corners.
    fn reach_of(&self) -> f32 {
        if self.tool == Tool::ClayBuildup {
            SQUARE_REACH
        } else if self.tool == Tool::Stamp || self.stamping() {
            TIP_REACH
        } else {
            1.0
        }
    }

    /// The points the History brush paints back. Set once, as the stroke begins.
    pub fn pinned(&mut self, pin: std::sync::Arc<Vec<Vec3>>) {
        self.pin = Some(pin);
    }

    /// Holds the stroke to what `auto` lets through. Set once, as the stroke begins.
    pub fn auto_mask(&mut self, auto: Auto, mesh: &SculptMesh) {
        self.auto = auto;
        if auto.needs_size() {
            self.size = crate::maskops::curvature_size(mesh);
            self.before.curve.clear();
            self.before.curve.resize(mesh.pos.len(), f32::NAN);
        }
    }

    /// How far a Grab (or Elastic grab) of this radius holds, which is how far its Topological walk goes.
    pub fn grab_reach(tool: Tool, radius: f32, stamped: bool) -> f32 {
        if tool == Tool::ElasticGrab {
            radius * ELASTIC_REACH
        } else if stamped && tool.takes_tip() {
            radius * TIP_REACH
        } else {
            radius
        }
    }

    /// The walk a press at `centre` would make, done ahead (while the pointer rests over the clay, before the press), for `grab_with` to take.
    pub fn prewalk(tool: Tool, mesh: &SculptMesh, centre: Vec3, radius: f32, stamped: bool) -> Prewalk {
        let reach = Stroke::grab_reach(tool, radius, stamped);
        let pages = mesh.pages_near(centre, reach);
        Prewalk { centre, reach, walk: Reach::walk(mesh, &pages, centre, reach) }
    }

    /// Grab takes hold of what's under its first dab, and under each copy of it. A vertex two
    /// copies hold follows both drags, each by its weight, so a grab near a plane pulls the middle
    /// both ways at once instead of tearing along the line, and goes as far as the stronger hold says.
    #[cfg(test)]
    pub fn grab(&mut self, mesh: &SculptMesh, dab: Dab) {
        self.grab_with(mesh, dab, None);
    }

    /// The same, with the walk of the first dab's reach already done if it was (see `prewalk`; it is used only if it was
    /// for this very place and size, on this very clay).
    pub fn grab_with(&mut self, mesh: &SculptMesh, dab: Dab, ahead: Option<&Prewalk>) {
        self.grab_origin = dab.centre;
        let landings = self.landings(dab.centre, dab.radius);
        let r = dab.radius;
        let elastic = self.tool == Tool::ElasticGrab;
        // The spring reaches well past the ring; the ring is where it's still most of the way along.
        let stamp = self.shape.stamp().filter(|_| self.tool.takes_tip());
        let reach = Stroke::grab_reach(self.tool, r, stamp.is_some());
        let fall = &self.shape.falloff;
        let single = landings.len() == 1;
        // Each copy's find, in vertex order, a page at a time (so no page's find is copied again into one long list).
        let mut lists: Vec<Vec<Vec<Hold>>> = landings
            .iter()
            .map(|&(k, centre)| {
                let turn = self.copies[k].matrix3;
                let pages = mesh.pages_near(centre, reach);
                // Topological: each copy walks the surface from where it lands, once, as the stroke begins.
                let walked;
                let walk = if self.auto.topological {
                    match ahead.filter(|a| a.is_for(centre, reach)) {
                        Some(a) => Some(&a.walk),
                        None => {
                            walked = Reach::walk(mesh, &pages, centre, reach);
                            Some(&walked)
                        }
                    }
                } else {
                    None
                };
                // A tip is laid on the clay as it would be for any brush: square to the view or turned by the pen's lean (a press has no heading yet).
                let aim = stamp.and_then(|stamp| {
                    let (normal, _) = self.surface(mesh, &pages, Dab { centre, radius: r, ..dab }, walk)?;
                    let way = match self.shape.spin {
                        Spin::View => self.view_way,
                        Spin::Stroke => self.lean.or(self.view_way),
                    };
                    Some((stamp, Tip::new(normal, self.copies[k].transform_vector3(way.unwrap_or(Vec3::ZERO)), r).mirrored(self.copies[k].matrix3.determinant() < 0.0)))
                });
                if stamp.is_some() && aim.is_none() {
                    return Vec::new();
                }
                par_collect(&pages, DAB_PAR, |&p| {
                    let mut out = Vec::with_capacity(PAGE);
                    for v in mesh.page_range(p) {
                        let free = mesh.free(v);
                        if free <= 0.0 || !mesh.alive(v) {
                            continue;
                        }
                        let pos = mesh.pos[v];
                        let d = pos.distance(centre);
                        let d = match walk {
                            Some(walk) => match walk.reach_of(v, d) {
                                Some(d) => d,
                                None => continue,
                            },
                            None => d,
                        };
                        if d < reach {
                            if elastic {
                                let m = kelvin(pos - centre, d, r);
                                out.push((v as u32, 1.0, 1.0, pos, m * turn * free));
                                continue;
                            }
                            let w = match &aim {
                                Some((stamp, tip)) => {
                                    let off = pos - centre;
                                    stamp.sample(off.dot(tip.along) / r, -off.dot(tip.across) / r) * free
                                }
                                None => fall.at(d / r) * free,
                            };
                            if w > 0.0 {
                                out.push((v as u32, w, w, pos, turn * w));
                            }
                        }
                    }
                    out
                })
            })
            .collect();
        let held = |(v, w_sum, w_max, start, sum): Hold| Held { v, w_max, turn: if elastic { sum } else { sum * (1.0 / w_sum) }, start };
        // One copy's find is kept as it is, a page to a chunk; more are merged, two at a time, into one chunk.
        if single {
            self.grabbed = lists.pop().unwrap_or_default().into_iter().filter(|c| !c.is_empty()).map(|c| c.into_iter().map(held).collect()).collect();
            return;
        }
        let mut lists: Vec<Vec<Hold>> = lists.into_iter().map(|l| l.into_iter().flatten().collect()).collect();
        // Merge the copies' lists, which are each in vertex order, two at a time.
        while lists.len() > 1 {
            let mut next = Vec::with_capacity(lists.len().div_ceil(2));
            let mut it = lists.into_iter();
            while let Some(a) = it.next() {
                next.push(match it.next() {
                    Some(b) => merge_holds(a, b),
                    None => a,
                });
            }
            lists = next;
        }
        // The spring's copies add (each is a push, and pushes add); the grab's average, by how firmly each holds.
        self.grabbed = vec![lists.pop().unwrap_or_default().into_iter().map(held).collect()];
    }

    /// Snake hook takes hold at `at` (where the brush first touched the clay), `radius` big. With dynamic topology on the stroke
    /// makes the points a long pull needs, so it may go as far as the pointer does; without, it stops short of `HOOK_LIMIT` radii.
    pub fn hook_begin(&mut self, at: Vec3, radius: f32) {
        let limit = self.topo.is_none().then_some(radius * HOOK_LIMIT);
        self.hook = Some(Hook { at, origin: at, radius, limit, step: Vec3::ZERO, goal: at, strength: 0.0, taper: self.shape.taper });
    }

    /// Snake hook: carries the hook to `target` in dabs a quarter of its radius apart (or, to keep to `dabs`, further apart, up to `HOOK_STEP`
    /// radii, and short of the target past that), each dab moving the clay under it along the step it takes; so the clay at the middle goes
    /// with the hook, and what's round it is drawn after. Returns how many dabs it laid.
    pub fn hook_to(&mut self, mesh: &mut SculptMesh, target: Vec3, strength: f32, dirty: &mut Dirty, dabs: usize) -> usize {
        let Some(h) = &mut self.hook else { return 0 };
        let mut goal = target;
        if let Some(limit) = h.limit {
            let out = goal - h.origin;
            if out.length() > limit {
                goal = h.origin + out.normalize() * limit;
            }
        }
        h.goal = goal;
        h.strength = strength;
        let way = goal - h.at;
        let (radius, taper, origin) = (h.radius, h.taper, h.origin);
        if way.length() < radius * 0.02 {
            return 0;
        }
        // The dabs of a tapering hook get smaller as it goes out, so their spacing is kept to the smallest of them.
        let finest = hook_radius(radius, taper, goal.distance(origin));
        let n = ((way.length() / (finest * 0.25)).ceil() as usize).clamp(1, dabs.max(1));
        let step = (way / n as f32).clamp_length_max(finest * HOOK_STEP);
        dirty.settling(true);
        for _ in 0..n {
            let at = self.hook.as_ref().map_or(Vec3::ZERO, |h| h.at);
            if let Some(h) = &mut self.hook {
                h.step = step;
            }
            self.dab_with(mesh, Dab { centre: at, radius: hook_radius(radius, taper, at.distance(origin)), strength, invert: false }, dirty, Vec::new());
            // The next dab searches where this one carried the clay to.
            dirty.settle(mesh);
            if let Some(h) = &mut self.hook {
                h.at += step;
            }
        }
        dirty.settling(false);
        n
    }

    /// Whether the hook is short of where the pointer last took it (a fast pull outruns a frame's dabs).
    pub fn hook_behind(&self) -> bool {
        self.hook.as_ref().is_some_and(|h| h.goal.distance(h.at) >= h.radius * 0.02)
    }

    /// Lays the rest of the way to where the pointer last took the hook, however many dabs that is: the pen has lifted, and the pull ends where it did.
    pub fn hook_catch_up(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) -> usize {
        let Some(h) = &self.hook else { return 0 };
        let (goal, strength) = (h.goal, h.strength);
        self.hook_to(mesh, goal, strength, dirty, usize::MAX)
    }

    /// Grab: move what it holds by `offset` from where the stroke began (each copy's own way).
    pub fn drag(&mut self, mesh: &mut SculptMesh, offset: Vec3, dirty: &mut Dirty) {
        for h in self.grabbed.iter().flatten() {
            self.before.keep(h.v, mesh.pos[h.v as usize], mesh.nrm[h.v as usize], &mesh.layers);
            mesh.pos[h.v as usize] = h.start + h.turn.mul_vec3(offset) * h.w_max;
            dirty.note(h.v);
        }
    }

    /// Which way the stroke is heading over the clay, once it has gone far enough to say.
    pub fn heading(&self) -> Option<Vec3> {
        (self.heading != Vec3::ZERO).then_some(self.heading)
    }

    /// Which way the pen leans from now on (none for a pen that doesn't, or with tilt off).
    pub fn set_lean(&mut self, lean: Option<Vec3>) {
        self.lean = lean;
    }

    /// How many dabs the next stands for (see `merged`).
    pub fn set_merged(&mut self, merged: f32) {
        self.merged = merged.max(1.0);
    }

    /// Which way the stroke is going, a little smoothed so the square tip doesn't twitch.
    fn track_heading(&mut self, dab: Dab) {
        if let Some(last) = self.last_centre {
            let step = dab.centre - last;
            // Measured over a third of a radius at least, so a shaky hand doesn't turn the tip.
            if step.length() > dab.radius * 0.3 {
                self.heading = (self.heading + step.normalize() * 0.5).normalize_or(step.normalize());
                self.last_centre = Some(dab.centre);
            }
        } else {
            self.last_centre = Some(dab.centre);
        }
    }

    /// Whether a dab has to wait for the stroke to have a heading, `way` being which way the tip would point: the carving lines (which wait when they have no way to point), and a tip
    /// that is a line along the stroke (`tips::lays_along`: a seam, folds, pleats) turned to follow it, which laid square to the view for the first dabs would leave a stub across
    /// the start of the stroke. A leaning pen turns the tip without a heading.
    fn waits_for_heading(&self, way: Vec3) -> bool {
        (self.tool.follows_heading() && way == Vec3::ZERO)
            || (self.heading == Vec3::ZERO && self.lean.is_none() && self.stamping() && self.shape.spin == Spin::Stroke && self.shape.tip.as_ref().is_some_and(|t| crate::tips::lays_along(&t.id)))
    }

    /// Which way the tip of the dab about to be laid points.
    fn tip_way(&self) -> Vec3 {
        // A leaning pen turns the square tip by where it leans, where the stroke's own heading
        // would; the carving lines still cut along the stroke.
        match self.tool {
            Tool::ClayBuildup => self.lean.unwrap_or(self.heading),
            // The hook's dabs are moved along the step the hook takes.
            Tool::SnakeHook => self.hook.as_ref().map_or(Vec3::ZERO, |h| h.step),
            // A stamp is turned the way it was told, else (or on a pen that leans) by the lean, else square to the view.
            Tool::Stamp => self.turn.or(self.lean).or(self.view_way).unwrap_or(Vec3::ZERO),
            // A tip turns with the pen's lean, else the stroke, else (before there is a heading) sits square to the view.
            _ if self.stamping() => match self.shape.spin {
                Spin::View => self.view_way.unwrap_or(self.heading),
                Spin::Stroke => self.lean.or((self.heading != Vec3::ZERO).then_some(self.heading)).or(self.view_way).unwrap_or(Vec3::ZERO),
            },
            _ => self.heading,
        }
    }

    /// Whether this stroke can run on the card (`gpubrush.rs`): a brush it has a pass for, nothing that works from the points' neighbours' own
    /// notes (auto-masks, dynamic topology), a tip at most, and no more copies than a pass holds.
    pub fn gpu_ok(&self) -> bool {
        crate::gpubrush::supports(self.tool)
            && !self.trims()
            && !self.auto.is_on()
            && self.topo.is_none()
            && self.copies.len() <= crate::gpubrush::MAXC
            && self.pin.is_none()
            && (self.tool != Tool::Grab || self.shape.stamp().is_none())
    }

    /// Trim is on for a brush that takes it (Flatten and Scrape). Its plane is held on the processor: the card's Flatten measures its own.
    fn trims(&self) -> bool {
        self.trim && matches!(self.tool, Tool::Flatten | Tool::Scrape)
    }

    /// What the card is told of a copy of a dab at `c`: where it lands and which way things turn there.
    fn gpu_copies(&self, c: Vec3, radius: f32, way: Vec3) -> Vec<crate::gpubrush::CopyJob> {
        let landings = self.landings(c, radius);
        // Which of the stroke's copies each landing lays for (see `cap_copies`): its own, and any that landed on its place and were left out.
        let near = (radius * 0.02).powi(2);
        let slots = |k: usize, at: Vec3| (0..self.copies.len()).filter(|&j| j == k || (!landings.iter().any(|l| l.0 == j) && self.copies[j].transform_point3(c).distance_squared(at) < near)).fold(0u32, |b, j| b | (1u32 << j.min(31)));
        landings
            .iter()
            .map(|&(k, centre)| crate::gpubrush::CopyJob { slots: slots(k, centre), centre, turn: self.copies[k].matrix3, way: self.copies[k].transform_vector3(way), lean: self.lean.map(|l| self.copies[k].transform_vector3(l)) })
            .collect()
    }

    /// One dab for the card: the same reading of where the stroke is heading and which way a tip points that `dab_with` makes, but the points aren't touched.
    pub fn gpu_dab(&mut self, dab: Dab) -> crate::gpubrush::Job {
        let cap = self.card_caps();
        if !cap {
            self.per_dab = true;
        }
        self.track_heading(dab);
        let way = self.tip_way();
        // A dab that waits for the heading has no copies to lay (the processor's `moves` leaves it bare the same way).
        let copies = if self.waits_for_heading(way) { Vec::new() } else { self.gpu_copies(dab.centre, dab.radius, way) };
        crate::gpubrush::Job::Dab(crate::gpubrush::DabJob { tool: self.tool, dab, copies, stamped: self.stamping(), merged: self.merged, cap, planes: if cap && self.tool == Tool::Inflate { self.mirror_planes() } else { Vec::new() } })
    }

    /// Grab for the card: it takes hold of the pages under each copy of its first dab, and holds them as they stand. None when it would hold more pages than a pass lists.
    pub fn gpu_grab(&mut self, mesh: &SculptMesh, dab: Dab) -> Option<crate::gpubrush::Job> {
        self.grab_origin = dab.centre;
        let copies = self.gpu_copies(dab.centre, dab.radius, Vec3::ZERO);
        let mut pages: Vec<u32> = copies.iter().flat_map(|c| mesh.pages_near(c.centre, dab.radius)).map(|p| p as u32).collect();
        pages.sort_unstable();
        pages.dedup();
        (pages.len() <= 2048).then_some(crate::gpubrush::Job::Grab { copies, radius: dab.radius, pages })
    }

    /// One dab, and a copy of it for each symmetry the stroke has.
    pub fn dab(&mut self, mesh: &mut SculptMesh, dab: Dab, dirty: &mut Dirty) {
        self.dab_with(mesh, dab, dirty, Vec::new());
    }

    /// The reach each copy of a frame's dabs will want, walked all at once (the walks share nothing,
    /// so they go side by side on the pool: a frame of sixteen dabs costs about what its slowest walk
    /// does, not sixteen of them), from where the dabs' centres and radii are as the frame begins.
    /// One list for each, to hand to `dab_with` (empty where a dab has nothing to walk).
    pub fn walks_ahead(&self, mesh: &SculptMesh, dabs: &[Option<(Vec3, f32)>]) -> Vec<Vec<Option<Reach>>> {
        // Not for the tools that don't walk (Grab walks once, as it begins), nor a tip still waiting for its heading,
        // nor while dynamic topology is splitting and collapsing the very edges the walks run along.
        let walks = self.auto.topological && self.topo.is_none() && !matches!(self.tool, Tool::Grab | Tool::FaceSet) && !self.waits_for_heading(self.heading);
        if !walks || dabs.len() < 2 {
            return (0..dabs.len()).map(|_| Vec::new()).collect();
        }
        let jobs: Vec<(usize, usize, Vec3, f32)> = dabs
            .iter()
            .enumerate()
            .flat_map(|(i, site)| {
                let (centre, radius) = site.unwrap_or((Vec3::ZERO, 0.0));
                let search = radius * self.reach_of();
                self.landings(centre, radius).into_iter().filter(|_| site.is_some()).map(move |(k, at)| (i, k, at, search))
            })
            .collect();
        // Each copy's dabs, in the order they come, in groups that walk once (see `geodesic::groups`).
        let copies = jobs.iter().map(|j| j.1).max().map_or(0, |k| k + 1);
        let mut plan: Vec<(Vec<usize>, crate::geodesic::Group)> = Vec::new();
        for k in 0..copies {
            let mine: Vec<usize> = (0..jobs.len()).filter(|&j| jobs[j].1 == k).collect();
            let sites: Vec<(Vec3, f32)> = mine.iter().map(|&j| (jobs[j].2, jobs[j].3)).collect();
            plan.extend(crate::geodesic::groups(&sites).into_iter().map(|g| (mine.clone(), g)));
        }
        let walked: Vec<Vec<(usize, Option<Reach>)>> = plan
            .par_iter()
            .map(|(mine, group)| {
                let balls: Vec<(Vec3, f32)> = group.dabs.iter().map(|&t| (jobs[mine[t]].2, jobs[mine[t]].3)).collect();
                // The walk goes over the balls of all the dabs it serves, and so over the pages they touch.
                let mut pages: Vec<usize> = balls.iter().flat_map(|&(c, r)| mesh.pages_near(c, r)).collect();
                pages.sort_unstable();
                pages.dedup();
                if pages.is_empty() {
                    return group.dabs.iter().map(|&t| (mine[t], None)).collect();
                }
                let walk = Arc::new(Reach::walk_run(mesh, &pages, &balls));
                if let [t] = group.dabs[..] {
                    // Alone, it has the walk to itself.
                    return vec![(mine[t], Arc::try_unwrap(walk).ok())];
                }
                group.dabs.iter().map(|&t| (mine[t], Some(Reach::sharing(&walk, 0.0)))).collect()
            })
            .collect();
        let mut out: Vec<Vec<Option<Reach>>> = (0..dabs.len()).map(|_| Vec::new()).collect();
        let mut ordered: Vec<(usize, Option<Reach>)> = walked.into_iter().flatten().collect();
        ordered.sort_by_key(|(j, _)| *j);
        for (j, reach) in ordered {
            out[jobs[j].0].push(reach);
        }
        out
    }

    /// The same, with the reach of each copy walked ahead (see `walks_ahead`; none to walk as it goes).
    pub fn dab_with(&mut self, mesh: &mut SculptMesh, dab: Dab, dirty: &mut Dirty, mut ahead: Vec<Option<Reach>>) {
        self.track_heading(dab);
        if self.tool == Tool::FaceSet {
            self.set_dab(mesh, dab, dirty);
            return;
        }
        if self.tool == Tool::Mask {
            mesh.mask.ensure(mesh.pos.len());
        }
        if self.tool == Tool::Paint {
            mesh.colour.ensure(mesh.pos.len());
        }
        let landings = self.landings(dab.centre, dab.radius);
        // Detail first, so the brush works the finer clay it just made.
        if let Some((settings, topo)) = &mut self.topo
            && !matches!(self.tool, Tool::Mask | Tool::Paint | Tool::Grab | Tool::ElasticGrab | Tool::FaceSet | Tool::Stamp)
        {
            let target = settings.target(dab.radius);
            self.before.grow(mesh.pos.len());
            dirty.grow(mesh.pos.len());
            for &(_, at) in &landings {
                topo.dab(mesh, at, dab.radius, target, settings.collapse, &mut self.before, dirty);
            }
            self.before.grow(mesh.pos.len());
            dirty.grow(mesh.pos.len());
        }
        // Scrape's locked plane (and Trim's, for Flatten too) is taken at the stroke's first contact and carried through each copy's symmetry.
        if (self.tool == Tool::Scrape && self.lock_plane || self.trims()) && self.locked.is_none() {
            let pages = mesh.pages_near(dab.centre, dab.radius);
            let reach = self.auto.topological.then(|| Reach::walk(mesh, &pages, dab.centre, dab.radius));
            self.locked = self.surface(mesh, &pages, dab, reach.as_ref());
            // A Flatten's plane leans with the pen as it began, and holds that lean.
            if self.tool == Tool::Flatten && let (Some(l), Some((n, p))) = (self.lean, self.locked) {
                self.locked = Some(((n + (l - n * l.dot(n)) * PLANE_LEAN).normalize_or(n), p));
            }
        }
        // Every copy reads the mesh as the dab found it, so none of them works on another's result.
        let tip_way = self.tip_way();
        // Walked ahead only when it was walked for each of the copies there are now.
        if ahead.len() != landings.len() {
            ahead = landings.iter().map(|_| None).collect();
        }
        if self.auto.face_set {
            // The stroke holds to the set under each copy's first dab.
            for &(k, at) in &landings {
                if self.held.len() <= k {
                    self.held.resize(k + 1, None);
                }
                if self.held[k].is_none() {
                    self.held[k] = Some(set_under(mesh, at, dab.radius));
                }
            }
        }
        let mut lists: Vec<Vec<Move>> = landings.iter().zip(ahead).map(|(&(k, centre), walked)| self.moves(mesh, Dab { centre, ..dab }, self.held.get(k).copied().flatten(), self.copies[k].transform_vector3(tip_way), self.copies[k].matrix3.determinant() < 0.0, self.lean.map(|l| self.copies[k].transform_vector3(l)), self.locked.filter(|_| self.lock_plane || self.trims()).map(|(n, p)| (self.copies[k].transform_vector3(n).normalize_or(n), self.copies[k].transform_point3(p))), walked)).collect();
        // A brush that adds as it goes keeps what each copy has laid, so a stroke crossing a plane isn't laid twice over the stretch it and its mirror image share.
        if self.capped() {
            self.cap_copies(mesh.pos.len(), dab, &landings, &mut lists);
        }
        // Copies that reach one another (a dab near a plane) are merged, so the seam isn't done twice.
        let search = dab.radius * self.reach_of();
        let reaching = landings.iter().enumerate().any(|(i, a)| landings[i + 1..].iter().any(|b| a.1.distance(b.1) < search * 2.0));
        if reaching {
            while lists.len() > 1 {
                let mut next = Vec::with_capacity(lists.len().div_ceil(2));
                let mut it = lists.into_iter();
                while let Some(a) = it.next() {
                    next.push(match it.next() {
                        Some(b) => merge_moves(a, b),
                        None => a,
                    });
                }
                lists = next;
            }
        }
        // Inflate goes along each point's own normal, which on the slopes of two mounds growing towards a plane leans towards it: held back (see `held_off_plane`).
        let planes: Vec<[f32; 4]> = if self.tool == Tool::Inflate && self.capped() { self.mirror_planes() } else { Vec::new() };
        for &m in lists.iter().flatten() {
            if !m.fresh.is_nan() {
                self.before.curve[m.v as usize] = m.fresh;
            }
            if m.w_sum <= 0.0 {
                continue;
            }
            let d = m.delta();
            let v = m.v as usize;
            if self.tool == Tool::Mask {
                let old = mesh.mask.get(v);
                self.before.keep_mask(m.v, old);
                mesh.mask.set(v, (old + d.x).clamp(0.0, 1.0));
                dirty.note_mask(m.v);
            } else if self.tool == Tool::Paint {
                // `d.x` is how far towards the colour (or, inverted, back to bare clay) this dab takes the point.
                let old = mesh.colour.get(v);
                let new = if d.x < 0.0 { crate::colour::rub(old, -d.x) } else { crate::colour::paint(old, self.paint, d.x) };
                if new != old {
                    self.before.keep_colour(m.v, old);
                    mesh.colour.set(v, new);
                    dirty.note_mask(m.v);
                }
            } else {
                self.before.keep(m.v, mesh.pos[v], mesh.nrm[v], &mesh.layers);
                let mut at = mesh.pos[v] + d;
                for t in &planes {
                    at = held_off_plane(*t, mesh.pos[v], at, dab.radius);
                }
                mesh.pos[v] = at;
                dirty.note(m.v);
            }
        }
    }

    /// Whether the stroke keeps what each copy has laid (see `cap_copies`): it has copies, the card isn't doing its dabs, and its brush adds as it goes (the ones that
    /// go to a height or a plane, or hold the points as they were, already come out even).
    fn capped(&self) -> bool {
        self.copies.len() > 1 && !self.per_dab && matches!(self.tool, Tool::Draw | Tool::Inflate | Tool::Crease | Tool::DamStandard | Tool::Seam | Tool::Pinch | Tool::Smooth | Tool::Paint | Tool::Mask)
    }

    /// Whether the card keeps what each copy of this stroke has laid, as `cap_copies` does: for the brushes it has that add as they go, with up to four copies
    /// (their four sums sit in each point's slot of the start buffer, which only Clay and Grab use otherwise). With more the card merges each dab by itself.
    pub fn card_caps(&self) -> bool {
        crate::gpubrush::keeps_sums(self.tool, self.copies.len())
    }

    /// The planes the stroke's pure mirror copies reflect across, as a normal and how far the plane is along it, for the card's Inflate (see `held_off_plane`).
    fn mirror_planes(&self) -> Vec<[f32; 4]> {
        self.copies
            .iter()
            .filter(|t| is_reflection(t))
            .map(|t| {
                let half = glam::Mat3A::IDENTITY - t.matrix3;
                let col = [half.x_axis, half.y_axis, half.z_axis].into_iter().max_by(|a, b| a.length_squared().total_cmp(&b.length_squared())).unwrap_or(glam::Vec3A::X);
                let n = Vec3::from(col).normalize_or_zero();
                [n.x, n.y, n.z, n.dot(Vec3::from(t.translation)) * 0.5]
            })
            .collect()
    }

    /// Makes the card's rule the stroke's own: each dab's copies merged by themselves and no memory of the dabs before. The card keeps what each copy has laid only
    /// for up to four copies (see `card_caps`), so a stroke with more it is given (and the processor's copy of it that a test compares it with) is set so.
    pub fn per_dab(&mut self) {
        self.per_dab = true;
    }

    /// A stroke is its mirror image's stroke too, so over the stretch they share (a stroke across a plane: its far half is the mirror of its near half) a point
    /// should end up with what the more worked of the copies laid, not both: the dab's copies are merged at the seam (a point they both reach goes as far as the
    /// stronger says), and this carries that across the stroke. Each copy's own sum of the weights it has laid at each point is kept, a dab moves a point by how
    /// much it takes the largest of those sums up, and the move's `w_max` is set to that (in the weights' own units) for `Move::delta`. The same stroke laid with the
    /// mirror off then leaves the same height, across the plane and away from it. A copy that lands on another's place (a dab on the plane) laid that dab too.
    fn cap_copies(&mut self, points: usize, dab: Dab, landings: &[(usize, Vec3)], lists: &mut [Vec<Move>]) {
        let unit = dab.strength.abs();
        if unit <= 0.0 {
            return;
        }
        let n = self.copies.len();
        // Each point's sums side by side (`n` a point), so a point is one read from memory, not one for each copy.
        if self.reached.len() < points * n {
            // Made zeroed in one go when the stroke first needs it: the system hands zeroed pages out as they are first touched, so a stroke on a big model
            // doesn't pay for writing nought to every point at its first dab (30 ms at 21 million triangles), only for the pages its dabs reach.
            if self.reached.is_empty() {
                self.reached = vec![0.0; points * n];
            } else {
                self.reached.resize(points * n, 0.0);
            }
        }
        let near = (dab.radius * 0.02).powi(2);
        let same: Vec<Vec<usize>> = landings
            .iter()
            .map(|&(k, at)| (0..n).filter(|&j| j == k || (!landings.iter().any(|l| l.0 == j) && self.copies[j].transform_point3(dab.centre).distance_squared(at) < near)).collect())
            .collect();
        let most = |reached: &[f32], v: usize| reached[v * n..v * n + n].iter().fold(0.0f32, |a, &r| a.max(r));
        // Copies that don't reach one another share no point (the usual dab, away from the planes), so each point is done in one go.
        let search = dab.radius * self.reach_of();
        if !landings.iter().enumerate().any(|(i, a)| landings[i + 1..].iter().any(|b| a.1.distance(b.1) < search * 2.0)) {
            for (list, copies) in lists.iter_mut().zip(&same) {
                for m in list.iter_mut() {
                    let at = m.v as usize * n;
                    let sums = &mut self.reached[at..at + n];
                    let was = sums.iter().fold(0.0f32, |a, &r| a.max(r));
                    for &j in copies {
                        sums[j] += m.w_sum * unit;
                    }
                    let now = sums.iter().fold(0.0f32, |a, &r| a.max(r));
                    m.w_max = ((now - was) / unit).clamp(0.0, m.w_sum.max(0.0));
                }
            }
            return;
        }
        let was: Vec<Vec<f32>> = lists.iter().map(|l| l.iter().map(|m| most(&self.reached, m.v as usize)).collect()).collect();
        for (list, copies) in lists.iter().zip(&same) {
            for m in list {
                let at = m.v as usize * n;
                for &j in copies {
                    self.reached[at + j] += m.w_sum * unit;
                }
            }
        }
        for (list, was) in lists.iter_mut().zip(&was) {
            for (m, &was) in list.iter_mut().zip(was) {
                m.w_max = ((most(&self.reached, m.v as usize) - was) / unit).clamp(0.0, m.w_sum.max(0.0));
            }
        }
    }

    /// What one copy of a dab asks of the mesh as it stands, in vertex order.
    fn moves(&self, mesh: &SculptMesh, dab: Dab, held: Option<u16>, heading: Vec3, mirrored: bool, lean: Option<Vec3>, lock: Option<(Vec3, Vec3)>, walked: Option<Reach>) -> Vec<Move> {
        // The square tip and the carving lines need to know which way the stroke goes, so they wait
        // for the first bit of travel (buildup's tip reaches back past it, so nothing is left bare).
        if self.waits_for_heading(heading) {
            return Vec::new();
        }
        // The square tip reaches past the radius at its corners.
        let search = dab.radius * self.reach_of();
        let pages = mesh.pages_near(dab.centre, search);
        if pages.is_empty() {
            return Vec::new();
        }
        let r = dab.radius;
        let sign = if dab.invert { -1.0 } else { 1.0 };
        // Topological: this copy's reach along the surface, walked once for the dab. Everything below
        // measures by it, so a vertex the surface doesn't reach within the radius is left alone.
        let walk = walked.or_else(|| (self.auto.topological && self.tool != Tool::Grab).then(|| Reach::walk(mesh, &pages, dab.centre, search)));
        let walk = walk.as_ref();
        if matches!(self.tool, Tool::Mask | Tool::Paint | Tool::History) {
            // A tip lays its picture on the clay as it does for the brushes that move it, and reaches past the ring at its corners.
            let aim = match self.shape.stamp() {
                Some(stamp) => match self.surface(mesh, &pages, dab, walk) {
                    Some((normal, _)) => Some((stamp, Tip::new(normal, heading, r).mirrored(mirrored))),
                    None => return Vec::new(),
                },
                None => None,
            };
            if self.tool == Tool::Paint {
                return self.paint_moves(mesh, &pages, dab, walk, aim.as_ref());
            }
            return if self.tool == Tool::Mask { self.mask_moves(mesh, &pages, dab, walk, aim.as_ref()) } else { self.history_moves(mesh, &pages, dab, walk, aim.as_ref()) };
        }

        if self.tool == Tool::Stamp {
            return self.stamp_moves(mesh, &pages, dab, walk, heading, mirrored, held);
        }

        let Some((normal, measured)) = self.surface(mesh, &pages, dab, walk) else {
            return Vec::new();
        };
        // Scrape with its plane locked cuts to the one held from the stroke's first contact.
        let trim = self.trims();
        let (normal, plane) = if self.tool == Tool::Scrape || trim { lock.unwrap_or((normal, measured)) } else { (normal, measured) };
        // A leaning pen tilts the plane Flatten presses to, towards where the pen leans (a Trim held that lean from its first dab).
        let plane_normal = if trim { normal } else { lean.map_or(normal, |l| (normal + (l - normal * l.dot(normal)) * PLANE_LEAN).normalize_or(normal)) };
        let before = &self.before;

        // How far a full-strength dab moves the surface: a fraction of the radius, so the brush
        // feels the same at any zoom and any model size.
        let reach = r * 0.12 * dab.strength;
        let tool = self.tool;
        // Clay buildup: the square tip's two sides, across the surface.
        let tip = Tip::new(normal, heading, r).mirrored(mirrored);
        // How thick a layer is: Clay stops a vertex at this rise above where it began, and
        // buildup lays this much under the middle of its tip.
        let layer = reach * if tool == Tool::Clay { 3.0 } else { 4.0 };
        let merged = self.merged;
        let polish = (tool == Tool::Polish).then(|| Shrunk::new(mesh, &pages));
        let (auto, size, cache) = (self.auto, self.size, &self.before.curve);
        let fall = &self.shape.falloff;
        let stamp = self.shape.stamp().filter(|_| tool.takes_tip());
        let moves = par_collect(&pages, DAB_PAR, |&p| {
            let mut out: Vec<Move> = Vec::new();
            for v in mesh.page_range(p) {
                let pos = mesh.pos[v];
                let d = pos.distance(dab.centre);
                let d = match walk {
                    Some(walk) if d < search => match walk.reach_of(v, d) {
                        Some(d) => d,
                        None => continue,
                    },
                    _ => d,
                };
                if d >= search {
                    continue;
                }
                let free = mesh.free(v);
                if free <= 0.0 || !mesh.alive(v) {
                    continue;
                }
                // The auto-masks work this out per dab and never touch the painted mask. Curvature is
                // measured the first time a stroke reaches a vertex and kept, so a stroke that builds a
                // ridge doesn't then find more ridge to build on.
                let mut fresh = f32::NAN;
                let free = if auto.is_on() {
                    let mut curve = 1.0;
                    if auto.curve != Curve::Off {
                        curve = cache[v];
                        if curve.is_nan() {
                            curve = auto.curve_value(mesh, v, size);
                            fresh = curve;
                        }
                    }
                    free * auto.facing_weight(mesh, v, normal) * auto.set_weight(mesh, v, held) * curve
                } else {
                    free
                };
                if free <= 0.0 {
                    if !fresh.is_nan() {
                        out.push(Move { v: v as u32, d: Vec3::ZERO, w_sum: 0.0, w_max: 0.0, fresh });
                    }
                    continue;
                }
                let w = if tool == Tool::ClayBuildup {
                    tip.weight(pos - dab.centre)
                } else if let Some(stamp) = stamp {
                    let off = pos - dab.centre;
                    // The picture's top is the stroke's left, so a tip reads the right way up when you draw to the right.
                    stamp.sample(off.dot(tip.along) / r, -off.dot(tip.across) / r)
                } else if d < r {
                    fall.at(d / r) * fall.grain(pos, r)
                } else {
                    0.0
                } * free;
                if w <= 0.0 {
                    continue;
                }
                let new = match tool {
                    Tool::Draw => pos + normal * (reach * w * sign),
                    Tool::Inflate => pos + mesh.nrm[v] * (reach * w * sign),
                    Tool::Clay => {
                        // Build up to a plane a little above where the surface began, and no more
                        // than a layer's rise for any vertex, however many dabs pass over it.
                        let start = before.start(v, pos);
                        let target = plane + normal * (layer * sign);
                        let h = (pos - target).dot(normal);
                        if h * sign >= 0.0 {
                            continue;
                        }
                        let new = pos - normal * (h * approach(w * 0.5, merged));
                        let rise = (pos - start).dot(normal) * sign;
                        let over = (new - start).dot(normal) * sign - layer.max(rise);
                        if over > 0.0 { new - normal * (over * sign) } else { new }
                    }
                    Tool::ClayBuildup => {
                        // Each vertex goes to a rise shaped like the tip, so the stroke lays an even strip and a vertex that has reached it stays put. All
                        // the way in one dab: going part of the way left each point short by however many dabs crossed it, and the strip rippled.
                        let rise = (pos - before.start(v, pos)).dot(normal) * sign;
                        let goal = layer * w;
                        if rise >= goal { continue } else { pos + normal * (sign * (goal - rise)) }
                    }
                    Tool::Flatten | Tool::Scrape if trim => {
                        // Trim: what stands past the plane goes onto it, the middle of the tip all the way in one dab and the rim by its falloff, so a
                        // point that has reached the plane stays and nothing goes under it. Strength widens the middle that goes all the way.
                        let h = (pos - plane).dot(normal) * sign;
                        if h <= 0.0 { continue } else { pos - normal * (h * sign * (w * (dab.strength * 2.0).max(1.0)).min(1.0)) }
                    }
                    Tool::Flatten => {
                        let h = (pos - plane).dot(plane_normal);
                        pos - plane_normal * (h * w * dab.strength * 0.5)
                    }
                    Tool::Scrape => {
                        // Only what stands above the plane comes down to it (inverted: only what lies below comes up).
                        let h = (pos - plane).dot(normal) * sign;
                        if h <= 0.0 { continue } else { pos - normal * (h * sign * (w * dab.strength).min(1.0) * 0.5) }
                    }
                    Tool::Polish => polish_target(mesh, polish.as_ref().unwrap(), v as u32, pos, w * dab.strength.max(0.05) * POLISH_GAIN),
                    Tool::DamStandard | Tool::Crease | Tool::Seam => {
                        let off = pos - dab.centre;
                        carve(tool, &tip, off, r, free * reach * CARVE_DEPTH, free * dab.strength, sign).map_or(pos, |(up, side)| pos + normal * up + side)
                    }
                    Tool::Pinch => {
                        let to = dab.centre - pos;
                        let along = to - normal * to.dot(normal);
                        pos + along * (w * dab.strength * 0.25 * sign)
                    }
                    Tool::Smooth => smooth_target(mesh, v as u32, pos, w * dab.strength.max(0.05)),
                    // The hook carries what's under it along the step this dab makes, the middle all of it and the rim none.
                    Tool::SnakeHook => pos + heading * (w * dab.strength),
                    Tool::Grab | Tool::ElasticGrab | Tool::Mask | Tool::Paint | Tool::FaceSet | Tool::History | Tool::Stamp | Tool::Cut | Tool::Tube | Tool::Lathe | Tool::Trace | Tool::Rig | Tool::Lines => continue,
                };
                out.push(Move { v: v as u32, d: new - pos, w_sum: w, w_max: w, fresh });
            }
            out
        });
        joined(moves)
    }

    /// Stamp: lays the stamp for the stroke's centre (and each copy's) `dab.radius` big, turned the way `tip_way` says (see `dab_with`). It is
    /// laid from where the clay stood as the stroke began, so a dab laid again (the stamp being dragged out larger, or turned) replaces the last
    /// and doesn't add to it.
    pub fn restamp(&mut self, mesh: &mut SculptMesh, dab: Dab, dirty: &mut Dirty) {
        for (&v, &p) in self.before.verts.iter().zip(&self.before.pos) {
            mesh.pos[v as usize] = p;
            dirty.note(v);
        }
        self.dab_with(mesh, dab, dirty, Vec::new());
    }

    /// Which stamp the stroke lays (none, and it lays nothing).
    pub fn stamp_with(&mut self, vdm: Arc<Vdm>) {
        self.vdm = Some(vdm);
    }

    /// Which way the stamp's "along" runs, in the model's space (it is flattened onto the surface under each copy).
    pub fn stamp_turn(&mut self, along: Option<Vec3>) {
        self.turn = along;
    }

    /// What one copy of a stamp asks of the mesh: each vertex under it moves by the stamp's offset where it falls, taken in the surface's own frame
    /// (along the heading, across it, out of the surface), in half sides, so it is as big as the brush is. Strength is how much of it; inverted
    /// turns the outward part inwards. A mirrored copy is the stamp's mirror image.
    fn stamp_moves(&self, mesh: &SculptMesh, pages: &[usize], dab: Dab, walk: Option<&Reach>, heading: Vec3, mirrored: bool, held: Option<u16>) -> Vec<Move> {
        if self.vdm.is_none() {
            return Vec::new();
        }
        let Some((normal, _)) = self.surface(mesh, pages, dab, walk) else { return Vec::new() };
        self.stamp_moves_with(mesh, pages, DAB_PAR, dab, walk, normal, heading, mirrored, held)
    }

    /// `stamp_moves` for a surface whose normal is already known (a stamp laid over several frames finds it once, and then goes a few pages at a time), going
    /// side by side on the pool from `par_min` pages.
    fn stamp_moves_with(&self, mesh: &SculptMesh, pages: &[usize], par_min: usize, dab: Dab, walk: Option<&Reach>, normal: Vec3, heading: Vec3, mirrored: bool, held: Option<u16>) -> Vec<Move> {
        let Some(vdm) = &self.vdm else { return Vec::new() };
        let r = dab.radius;
        let tip = Tip::new(normal, heading, r);
        let (along, across) = (tip.along, if mirrored { -tip.across } else { tip.across });
        let sign = if dab.invert { -1.0 } else { 1.0 };
        let scale = r * dab.strength;
        let (auto, size, cache) = (self.auto, self.size, &self.before.curve);
        let search = r * TIP_REACH;
        let moves = par_collect(pages, par_min, |&p| {
            let mut out: Vec<Move> = Vec::new();
            for v in mesh.page_range(p) {
                let pos = mesh.pos[v];
                let off = pos - dab.centre;
                let d = off.length();
                let d = match walk {
                    Some(walk) if d < search => match walk.reach_of(v, d) {
                        Some(d) => d,
                        None => continue,
                    },
                    _ => d,
                };
                if d >= search {
                    continue;
                }
                let free = mesh.free(v);
                if free <= 0.0 || !mesh.alive(v) {
                    continue;
                }
                let mut fresh = f32::NAN;
                let free = if auto.is_on() {
                    let mut curve = 1.0;
                    if auto.curve != Curve::Off {
                        curve = cache[v];
                        if curve.is_nan() {
                            curve = auto.curve_value(mesh, v, size);
                            fresh = curve;
                        }
                    }
                    free * auto.facing_weight(mesh, v, normal) * auto.set_weight(mesh, v, held) * curve
                } else {
                    free
                };
                if free <= 0.0 {
                    if !fresh.is_nan() {
                        out.push(Move { v: v as u32, d: Vec3::ZERO, w_sum: 0.0, w_max: 0.0, fresh });
                    }
                    continue;
                }
                let o = vdm.sample(off.dot(along) / r, -off.dot(across) / r);
                if o == Vec3::ZERO {
                    if !fresh.is_nan() {
                        out.push(Move { v: v as u32, d: Vec3::ZERO, w_sum: 0.0, w_max: 0.0, fresh });
                    }
                    continue;
                }
                out.push(Move { v: v as u32, d: (along * o.x + across * o.y + normal * (o.z * sign)) * (scale * free), w_sum: free, w_max: free, fresh });
            }
            out
        });
        joined(moves)
    }

    /// The surface under the brush: its average normal and point. Clay measures the point from
    /// where its vertices began the stroke, so the plane it builds to holds still while dabs
    /// overlap (the stroke's kept positions, looked up by vertex). With backface masking only the
    /// clay that faces the way the nearest vertex does counts, so the two faces of a thin plate
    /// don't cancel each other out.
    fn surface(&self, mesh: &SculptMesh, pages: &[usize], dab: Dab, reach: Option<&Reach>) -> Option<(Vec3, Vec3)> {
        let reference = self.auto.backface.then(|| {
            let nearest = par_collect(pages, DAB_PAR, |&p| mesh.page_range(p).filter(|&v| mesh.alive(v)).map(|v| (mesh.pos[v].distance_squared(dab.centre), v)).fold((f32::MAX, 0), |a, b| if b.0 < a.0 { b } else { a }));
            mesh.nrm[nearest.into_iter().fold((f32::MAX, 0), |a, b| if b.0 < a.0 { b } else { a }).1]
        });
        let (nsum, psum, wsum) = self.surface_sums(mesh, pages, DAB_PAR, dab, reach, reference);
        (wsum > 1e-6).then(|| (nsum.normalize_or(Vec3::Y), psum / wsum))
    }

    /// What `surface` adds up over these pages: the normals, the points (as they stood as the stroke began, for a stroke that keeps them) and the weights, so
    /// a few pages at a time can be added to the same sums.
    fn surface_sums(&self, mesh: &SculptMesh, pages: &[usize], par_min: usize, dab: Dab, reach: Option<&Reach>, reference: Option<Vec3>) -> (Vec3, Vec3, f32) {
        let r = dab.radius;
        let fall = &self.shape.falloff;
        let before = &self.before;
        let from_start = before.indexed;
        par_collect(pages, par_min, |&p| {
            let mut acc = (Vec3::ZERO, Vec3::ZERO, 0.0f32);
            for v in mesh.page_range(p) {
                let d = mesh.pos[v].distance(dab.centre);
                let Some(d) = reach.map_or(Some(d), |reach| if d < r { reach.reach_of(v, d) } else { None }) else { continue };
                if d < r && mesh.alive(v) {
                    let w = fall.at(d / r) * reference.map_or(1.0, |n| crate::automask::facing(mesh.nrm[v].dot(n)));
                    // A stroke that keeps its points takes their normals as they began too, so the plane doesn't jump as each frame's normals come in.
                    acc.0 += if from_start { before.start_normal(v, mesh.nrm[v]) } else { mesh.nrm[v] } * w;
                    acc.1 += if from_start { before.start(v, mesh.pos[v]) } else { mesh.pos[v] } * w;
                    acc.2 += w;
                }
            }
            acc
        })
        .into_iter()
        .fold((Vec3::ZERO, Vec3::ZERO, 0.0), |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2))
    }

    /// Puts the triangles under the brush (and under each symmetry copy of it) in the stroke's face set, or, inverted, in none.
    /// Each change is kept with the number it had, which is all undo needs.
    fn set_dab(&mut self, mesh: &mut SculptMesh, dab: Dab, dirty: &mut Dirty) {
        let id = if dab.invert { 0 } else { self.set_id };
        mesh.sets.ensure(mesh.tris.len(), mesh.pos.len());
        let mut found: Vec<u32> = Vec::new();
        for (_, centre) in self.landings(dab.centre, dab.radius) {
            found.extend(crate::faceset::reach(mesh, centre, dab.radius, id));
        }
        let (tris, adj) = (mesh.tris.clone(), mesh.adj.clone());
        let mut corners: Vec<u32> = Vec::new();
        for t in found {
            let old = mesh.sets.id(t as usize);
            // A triangle two copies reach is changed once.
            if old == id {
                continue;
            }
            self.before.sets_tris.push(t);
            self.before.sets_old.push(old);
            mesh.sets.put(t as usize, id);
            corners.extend_from_slice(&tris[t as usize]);
        }
        corners.sort_unstable();
        corners.dedup();
        for v in corners {
            if mesh.sets.refresh(v as usize, &adj) {
                dirty.note_set(v);
            }
        }
    }

    /// Draws each point under the brush back towards where it was pinned: by the falloff and the strength, and not at all
    /// where the mask holds it. Dabs that overlap close the gap a little more each time and never overshoot it.
    fn history_moves(&self, mesh: &SculptMesh, pages: &[usize], dab: Dab, reach: Option<&Reach>, aim: Option<&(&Stamp, Tip)>) -> Vec<Move> {
        let Some(pin) = &self.pin else { return Vec::new() };
        let amount = dab.strength.max(0.05) * HISTORY_RATE;
        // How far the dab looks: the ring, or past it to a tip's corners.
        let search = if aim.is_some() { dab.radius * TIP_REACH } else { dab.radius };
        joined(par_collect(pages, DAB_PAR, |&p| {
            let mut out = Vec::new();
            for v in mesh.page_range(p) {
                let pos = mesh.pos[v];
                let d = pos.distance(dab.centre);
                if d >= search {
                    continue;
                }
                let free = mesh.free(v);
                let Some(&then) = pin.get(v) else { continue };
                if free <= 0.0 || then == pos {
                    continue;
                }
                let Some(d) = reach.map_or(Some(d), |reach| reach.reach_of(v, d)) else { continue };
                if d >= search {
                    continue;
                }
                let w = match aim {
                    Some((stamp, tip)) => {
                        let off = pos - dab.centre;
                        stamp.sample(off.dot(tip.along) / dab.radius, -off.dot(tip.across) / dab.radius)
                    }
                    None => self.shape.falloff.at(d / dab.radius),
                } * free;
                if w > 0.0 {
                    out.push(Move { v: v as u32, d: (then - pos) * (w * amount).min(1.0), w_sum: w, w_max: w, fresh: f32::NAN });
                }
            }
            out
        }))
    }

    /// Adds to the mask under the brush, or (inverted) rubs it out. Like the other brushes it
    /// works out the changes first, a page per core; each is the mask's change in `d.x`.
    fn mask_moves(&self, mesh: &SculptMesh, pages: &[usize], dab: Dab, reach: Option<&Reach>, aim: Option<&(&Stamp, Tip)>) -> Vec<Move> {
        let sign = if dab.invert { -1.0 } else { 1.0 };
        let amount = dab.strength * crate::mask::RATE * sign;
        let search = if aim.is_some() { dab.radius * TIP_REACH } else { dab.radius };
        joined(par_collect(pages, DAB_PAR, |&p| {
            let mut out = Vec::new();
            for v in mesh.page_range(p) {
                let d = mesh.pos[v].distance(dab.centre);
                if d >= search || !mesh.alive(v) {
                    continue;
                }
                if mesh.hide.vert(v) {
                    continue;
                }
                let Some(d) = reach.map_or(Some(d), |reach| reach.reach_of(v, d)) else { continue };
                if d >= search {
                    continue;
                }
                let old = mesh.mask.get(v);
                let w = match aim {
                    Some((stamp, tip)) => {
                        let off = mesh.pos[v] - dab.centre;
                        stamp.sample(off.dot(tip.along) / dab.radius, -off.dot(tip.across) / dab.radius)
                    }
                    None => self.shape.falloff.at(d / dab.radius),
                };
                let new = (old + amount * w).clamp(0.0, 1.0);
                if new != old {
                    out.push(Move { v: v as u32, d: Vec3::new(new - old, 0.0, 0.0), w_sum: w, w_max: w, fresh: f32::NAN });
                }
            }
            out
        }))
    }
}

impl Stroke {
    /// How far each point under the brush goes towards the colour (inverted, back to bare clay), in `d.x` (negative to rub off), worked out a
    /// page per core like the other brushes. Masked clay takes none, and a point already there is left out.
    fn paint_moves(&self, mesh: &SculptMesh, pages: &[usize], dab: Dab, reach: Option<&Reach>, aim: Option<&(&Stamp, Tip)>) -> Vec<Move> {
        let sign = if dab.invert { -1.0 } else { 1.0 };
        let search = if aim.is_some() { dab.radius * TIP_REACH } else { dab.radius };
        let want = crate::colour::pack([self.paint[0], self.paint[1], self.paint[2], 255]);
        joined(par_collect(pages, DAB_PAR, |&p| {
            let mut out = Vec::new();
            for v in mesh.page_range(p) {
                let d = mesh.pos[v].distance(dab.centre);
                if d >= search || !mesh.alive(v) || mesh.hide.vert(v) {
                    continue;
                }
                let Some(d) = reach.map_or(Some(d), |reach| reach.reach_of(v, d)) else { continue };
                if d >= search {
                    continue;
                }
                let old = mesh.colour.get(v);
                if (sign > 0.0 && old == want) || (sign < 0.0 && crate::colour::amount(old) == 0) {
                    continue;
                }
                let w = match aim {
                    Some((stamp, tip)) => {
                        let off = mesh.pos[v] - dab.centre;
                        stamp.sample(off.dot(tip.along) / dab.radius, -off.dot(tip.across) / dab.radius)
                    }
                    None => self.shape.falloff.at(d / dab.radius),
                } * dab.strength * crate::colour::RATE * mesh.mask.free(v);
                if w > 0.0 {
                    out.push(Move { v: v as u32, d: Vec3::new(w * sign, 0.0, 0.0), w_sum: w, w_max: w, fresh: f32::NAN });
                }
            }
            out
        }))
    }
}

/// Where Smooth moves a vertex: towards its neighbours' average, keeping off the normal a
/// little so a smoothed sphere doesn't shrink as fast.
fn smooth_target(mesh: &SculptMesh, v: u32, pos: Vec3, amount: f32) -> Vec3 {
    let ns = mesh.neighbours(v);
    if ns.is_empty() {
        return pos;
    }
    let avg = ns.iter().map(|&n| mesh.pos[n as usize]).sum::<Vec3>() / ns.len() as f32;
    pos.lerp(avg, amount.min(1.0))
}

/// One undo step: positions to put back, or for a mask stroke the mask values.
#[derive(Default)]
pub struct Step {
    pub verts: Vec<u32>,
    pub pos: Vec<Vec3>,
    pub mask: Vec<f32>,
    /// A paint stroke: the colours the points had, a point of `verts` each.
    pub colour: Vec<u32>,
    /// A face set stroke: the triangles it changed and the numbers they had.
    pub sets_tris: Vec<u32>,
    pub sets_old: Vec<u16>,
    /// A stroke with dynamic topology: the triangle slots it wrote, and what each held before.
    pub tris: Vec<u32>,
    pub tri: Vec<[u32; 3]>,
    /// The points' layers (`layers.rs`) before a stroke with dynamic topology wrote them: a row a point of `verts`, all channels side by side.
    pub layers: Vec<f32>,
}

impl Step {
    /// A stroke's before picture: its points, and (with dynamic topology) the triangles and masks it changed.
    pub fn of(before: &mut Before, topo: Option<&crate::topo::Topo>, mesh: &SculptMesh) -> Step {
        before.nrm = Vec::new();
        // A Face set stroke's triangles and what each held: without them the stroke leaves no step at all and can't be undone.
        let mut step = Step { verts: std::mem::take(&mut before.verts), pos: std::mem::take(&mut before.pos), mask: std::mem::take(&mut before.mask), colour: std::mem::take(&mut before.colour), layers: std::mem::take(&mut before.rows), sets_tris: std::mem::take(&mut before.sets_tris), sets_old: std::mem::take(&mut before.sets_old), ..Step::default() };
        if let Some(t) = topo.filter(|t| !t.journal.is_empty()) {
            (step.tris, step.tri) = t.journal.tris();
            let (slots, old) = t.journal.sets();
            step.sets_tris.extend(slots);
            step.sets_old.extend(old);
            if !mesh.mask.is_empty() && step.mask.is_empty() {
                step.mask = step.verts.iter().map(|&v| t.journal.mask_before(v).unwrap_or(mesh.mask.get(v as usize))).collect();
            }
            if !mesh.colour.is_empty() && step.colour.is_empty() {
                step.colour = step.verts.iter().map(|&v| t.journal.colour_before(v).unwrap_or(mesh.colour.get(v as usize))).collect();
            }
            if !mesh.layers.is_empty() && step.layers.is_empty() {
                for &v in &step.verts {
                    match t.journal.layers_before(v) {
                        Some(row) => step.layers.extend_from_slice(row),
                        None => mesh.layers.read_row(v as usize, &mut step.layers),
                    }
                }
            }
        }
        step
    }

    /// Swaps the kept positions with the mesh's, so the same step serves undo and redo. The changes
    /// join this frame's `dirty`, to be finished with the frame's dabs. The history packs steps
    /// differently now (`history::Delta`); this stays as the plain form the tests read.
    #[allow(dead_code)]
    pub fn swap(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) {
        for (v, p) in self.verts.iter().zip(&mut self.pos) {
            std::mem::swap(&mut mesh.pos[*v as usize], p);
            dirty.note(*v);
        }
        if !self.mask.is_empty() {
            mesh.mask.ensure(mesh.pos.len());
            for (v, m) in self.verts.iter().zip(&mut self.mask) {
                let was = mesh.mask.get(*v as usize);
                mesh.mask.set(*v as usize, *m);
                *m = was;
                dirty.note_mask(*v);
            }
        }
        if !self.colour.is_empty() {
            mesh.colour.ensure(mesh.pos.len());
            for (v, c) in self.verts.iter().zip(&mut self.colour) {
                let was = mesh.colour.get(*v as usize);
                mesh.colour.set(*v as usize, *c);
                *c = was;
                dirty.note_mask(*v);
            }
        }
    }

    #[allow(dead_code)]
    pub fn bytes(&self) -> usize {
        self.verts.len() * 4 + self.pos.len() * 12 + self.mask.len() * 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(tool: Tool, mesh: &mut SculptMesh, invert: bool) -> (Step, Dirty) {
        let mut s = Stroke::begin(tool, mesh, Before::default());
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        s.dab(mesh, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert }, &mut dirty);
        dirty.finish(mesh);
        (Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask, colour: s.before.colour, ..Step::default() }, dirty)
    }

    #[test]
    fn draw_builds_out_and_undo_puts_it_back() {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let start = m.pos.clone();
        let (mut step, dirty) = stroke(Tool::Draw, &mut m, false);
        assert!(!dirty.pages.is_empty() && dirty.pages.len() < m.pages.len() / 4, "only nearby pages: {}", dirty.pages.len());
        let top = m.pos.iter().map(|p| p.z).fold(f32::MIN, f32::max);
        assert!(top > 1.02, "{top}");
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        step.swap(&mut m, &mut d);
        d.finish(&mut m);
        assert_eq!(m.pos, start);
    }

    #[test]
    fn the_pages_a_stroke_and_its_undo_list_are_all_a_save_needs_to_copy() {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let mut cache = crate::io::snapshot::PageCache::build(&m.pos);
        let (mut step, dirty) = stroke(Tool::Draw, &mut m, false);
        cache.note(&dirty.pages);
        assert_eq!(cache.snapshot(&m.pos).flatten(), m.pos, "after the stroke");
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        step.swap(&mut m, &mut d);
        d.finish(&mut m);
        cache.note(&d.pages);
        assert_eq!(cache.snapshot(&m.pos).flatten(), m.pos, "after the undo");
    }

    #[test]
    fn inverted_draw_digs() {
        let mut m = SculptMesh::icosphere(5, 1.0);
        stroke(Tool::Draw, &mut m, true);
        let (t, _) = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).unwrap();
        assert!(t > 4.02, "{t}");
    }

    #[test]
    fn smooth_takes_out_a_spike() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let v = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).map(|(_, t)| m.tris[t as usize][0]).unwrap();
        m.pos[v as usize] *= 1.15;
        let spike = m.pos[v as usize].length();
        for _ in 0..5 {
            stroke(Tool::Smooth, &mut m, false);
        }
        assert!(m.pos[v as usize].length() < spike - 0.1);
    }

    #[test]
    fn mask_paints_under_the_brush_and_undo_clears_it() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        let (mut step, dirty) = stroke(Tool::Mask, &mut m, false);
        assert!(!dirty.pages.is_empty() && dirty.pages.len() < m.pages.len() / 2);
        let near = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).map(|(_, t)| m.tris[t as usize][0]).unwrap();
        assert!(m.mask.get(near as usize) > 0.5, "{}", m.mask.get(near as usize));
        let far = (0..m.pos.len()).find(|&v| m.pos[v].z < -0.9).unwrap();
        assert_eq!(m.mask.get(far), 0.0);
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        step.swap(&mut m, &mut d);
        d.finish(&mut m);
        assert!(m.mask.values().iter().all(|&x| x == 0.0));
        assert!(!d.pages.is_empty(), "undo sends the pages again");
        step.swap(&mut m, &mut d);
        assert!(m.mask.get(near as usize) > 0.5, "redo paints it back");
    }

    #[test]
    fn paint_colours_under_the_brush_rubs_off_inverted_and_undo_takes_it_back() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        assert!(m.colour.is_empty());
        let (mut step, dirty) = stroke(Tool::Paint, &mut m, false);
        assert!(!dirty.pages.is_empty() && dirty.pages.len() < m.pages.len() / 2);
        assert!(m.pos.iter().zip(&SculptMesh::icosphere(6, 1.0).pos).all(|(a, b)| a == b), "paint never moves the clay");
        let near = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).map(|(_, t)| m.tris[t as usize][0]).unwrap() as usize;
        let c = crate::colour::unpack(m.colour.get(near));
        assert!(c[3] > 100 && c[0] == 200 && c[1] == 60, "{c:?}");
        let far = (0..m.pos.len()).find(|&v| m.pos[v].z < -0.9).unwrap();
        assert_eq!(m.colour.get(far), crate::colour::BARE);
        let painted = m.colour.values().to_vec();
        // Inverted, it thins the paint back towards bare clay.
        let (mut rub, _) = stroke(Tool::Paint, &mut m, true);
        assert!(crate::colour::amount(m.colour.get(near)) < c[3]);
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        rub.swap(&mut m, &mut d);
        assert_eq!(m.colour.values(), &painted[..]);
        step.swap(&mut m, &mut d);
        assert!(m.colour.values().iter().all(|&x| x == crate::colour::BARE));
        step.swap(&mut m, &mut d);
        assert_eq!(m.colour.values(), &painted[..], "redo paints it back");
        // A mask keeps its clay from the paint, and Fill paints the rest at once; Clear takes it all off, as one step each.
        let mut m = SculptMesh::icosphere(4, 1.0);
        m.mask.install(m.pos.iter().map(|p| if p.x > 0.0 { 1.0 } else { 0.0 }).collect());
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        let mut fill = crate::colour::fill(&mut m, &mut d, Some([10, 20, 30])).unwrap();
        for (v, p) in m.pos.iter().enumerate() {
            assert_eq!(m.colour.get(v), if p.x > 0.0 { crate::colour::BARE } else { crate::colour::pack([10, 20, 30, 255]) });
        }
        let mut clear = crate::colour::fill(&mut m, &mut d, None).unwrap();
        clear.swap(&mut m, &mut d);
        fill.swap(&mut m, &mut d);
        assert!(m.colour.values().iter().all(|&x| x == crate::colour::BARE));
    }

    #[test]
    fn face_set_paints_the_triangles_under_the_brush_and_inverted_takes_them_out() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        let start = m.pos.clone();
        let mut s = Stroke::begin(Tool::FaceSet, &m, Before::default());
        s.set_id = 4;
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        s.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: false }, &mut dirty);
        dirty.finish(&mut m);
        assert_eq!(m.pos, start, "nothing moves");
        let painted: Vec<usize> = (0..m.tris.len()).filter(|&t| m.sets.id(t) == 4).collect();
        assert!(painted.len() > 100, "{}", painted.len());
        assert_eq!(painted.len(), s.before.sets_tris.len());
        assert!(painted.iter().all(|&t| m.tris[t].iter().map(|&v| m.pos[v as usize]).sum::<Vec3>().z / 3.0 > 0.9), "only the cap");
        assert!(!dirty.pages.is_empty() && dirty.pages.len() < m.pages.len() / 2, "only the pages the patch is on are sent");
        // A second dab over the same place changes nothing more, so undo has each triangle once.
        s.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: false }, &mut dirty);
        assert_eq!(painted.len(), s.before.sets_tris.len());
        // The eraser end, Alt: out of every set.
        let mut e = Stroke::begin(Tool::FaceSet, &m, Before::default());
        e.set_id = 4;
        e.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: true }, &mut dirty);
        assert!(!m.sets.any());
        assert!(e.before.sets_old.iter().all(|&i| i == 4));
        // The finished stroke's undo step keeps them (it once came out empty, so the stroke couldn't be undone).
        let n = e.before.sets_tris.len();
        let step = Step::of(&mut e.before, None, &m);
        assert_eq!((step.sets_tris.len(), step.sets_old.len()), (n, n));
        assert!(n > 100 && step.verts.is_empty());
    }

    #[test]
    fn face_set_follows_symmetry_and_stays_out_of_hidden_clay() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        let mut s = Stroke::begin(Tool::FaceSet, &m, Before::default());
        s.set_id = 2;
        s.symmetry(vec![Affine3A::IDENTITY, Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0))]);
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        s.dab(&mut m, Dab { centre: Vec3::new(0.8, 0.0, 0.6), radius: 0.2, strength: 1.0, invert: false }, &mut dirty);
        let mid = |m: &SculptMesh, t: usize| m.tris[t].iter().map(|&v| m.pos[v as usize]).sum::<Vec3>() / 3.0;
        let (left, right) = ((0..m.tris.len()).filter(|&t| m.sets.id(t) == 2 && mid(&m, t).x < 0.0).count(), (0..m.tris.len()).filter(|&t| m.sets.id(t) == 2 && mid(&m, t).x > 0.0).count());
        assert!(left > 50 && left.abs_diff(right) <= 2, "{left} and {right}");
        // Hidden triangles aren't painted.
        let mut m = SculptMesh::icosphere(6, 1.0);
        let bits: Vec<u64> = (0..crate::hide::words_for(m.tris.len())).map(|_| u64::MAX).collect();
        m.set_hidden(bits);
        let mut s = Stroke::begin(Tool::FaceSet, &m, Before::default());
        s.set_id = 2;
        s.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: false }, &mut dirty);
        assert!(!m.sets.any());
    }

    #[test]
    fn inverted_mask_rubs_it_out() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        stroke(Tool::Mask, &mut m, false);
        stroke(Tool::Mask, &mut m, true);
        stroke(Tool::Mask, &mut m, true);
        assert!(m.mask.values().iter().all(|&x| x == 0.0));
    }

    #[test]
    fn masked_clay_stays_put_under_every_brush() {
        for tool in [Tool::Draw, Tool::Clay, Tool::ClayBuildup, Tool::Inflate, Tool::Smooth, Tool::Flatten, Tool::Pinch] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            for _ in 0..3 {
                stroke(Tool::Mask, &mut m, false);
            }
            let start = m.pos.clone();
            let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
            assert!(!masked.is_empty());
            stroke(tool, &mut m, false);
            assert!(masked.iter().all(|&v| m.pos[v] == start[v]), "{:?} moved masked clay", tool);
            if tool == Tool::Draw {
                assert!((0..m.pos.len()).any(|v| m.pos[v] != start[v]), "the soft rim of the mask still moves");
            }
        }
    }

    #[test]
    fn a_half_mask_moves_half_as_far() {
        let mut free = SculptMesh::icosphere(6, 1.0);
        let mut half = SculptMesh::icosphere(6, 1.0);
        half.mask.ensure(half.pos.len());
        for v in 0..half.pos.len() {
            half.mask.set(v, 0.5);
        }
        stroke(Tool::Draw, &mut free, false);
        stroke(Tool::Draw, &mut half, false);
        let rise = |m: &SculptMesh| m.pos.iter().map(|p| p.length()).fold(0.0f32, f32::max) - 1.0;
        assert!((rise(&half) / rise(&free) - 0.5).abs() < 0.05, "{} {}", rise(&half), rise(&free));
    }

    /// A stroke of `n` dabs along a line across the front of a sphere (x from -0.3 to 0.3, on the surface).
    fn long_stroke(tool: Tool, mesh: &mut SculptMesh, n: usize, passes: usize) -> Step {
        let mut s = Stroke::begin(tool, mesh, Before::default());
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        for _ in 0..passes {
            for i in 0..n {
                let x = -0.3 + 0.6 * i as f32 / (n - 1) as f32;
                let centre = Vec3::new(x, 0.0, (1.0 - x * x).sqrt());
                s.dab(mesh, Dab { centre, radius: 0.25, strength: 1.0, invert: false }, &mut dirty);
                dirty.finish(mesh);
                dirty.begin(mesh.pos.len());
            }
        }
        Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask, ..Step::default() }
    }

    fn highest_rise(m: &SculptMesh, step: &Step) -> f32 {
        step.verts.iter().zip(&step.pos).map(|(&v, p)| (m.pos[v as usize] - *p).dot(p.normalize())).fold(0.0, f32::max)
    }

    #[test]
    fn clay_builds_to_a_height_and_stops() {
        // Draw keeps mounding as dabs overlap; Clay stops at a layer however many dabs pass.
        let (mut few, mut many, mut draw) = (SculptMesh::icosphere(6, 1.0), SculptMesh::icosphere(6, 1.0), SculptMesh::icosphere(6, 1.0));
        let a = long_stroke(Tool::Clay, &mut few, 8, 1);
        let b = long_stroke(Tool::Clay, &mut many, 8, 6);
        let c = long_stroke(Tool::Draw, &mut draw, 8, 6);
        let layer = 0.25 * 0.12 * 3.0;
        assert!(highest_rise(&many, &b) <= layer * 1.1, "{} over {layer}", highest_rise(&many, &b));
        assert!(highest_rise(&few, &a) > layer * 0.2);
        assert!(highest_rise(&draw, &c) > layer * 2.0, "Draw {}", highest_rise(&draw, &c));
    }

    #[test]
    fn clay_buildup_lays_a_strip_with_a_cap_and_a_next_pass_adds() {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let a = long_stroke(Tool::ClayBuildup, &mut m, 10, 4);
        let cap = 0.25 * 0.12 * 4.0;
        let top = highest_rise(&m, &a);
        assert!(top > cap * 0.6 && top <= cap * 1.05, "{top} of {cap}");
        // Square and soft: the strip is wide and doesn't reach far past its tip's half width.
        let wide = a.verts.iter().map(|&v| m.pos[v as usize].y.abs()).fold(0.0, f32::max);
        assert!(wide < 0.25 * 1.3, "{wide}");
        // Another stroke starts from the new surface, so it adds a layer.
        let b = long_stroke(Tool::ClayBuildup, &mut m, 10, 4);
        let total = m.pos.iter().map(|p| p.length()).fold(0.0f32, f32::max) - 1.0;
        assert!(total > top * 1.5 && highest_rise(&m, &b) > cap * 0.5, "{total}");
    }

    #[test]
    fn the_height_cap_undoes_cleanly() {
        for tool in [Tool::Clay, Tool::ClayBuildup] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            let start = m.pos.clone();
            let mut step = long_stroke(tool, &mut m, 8, 3);
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            step.swap(&mut m, &mut d);
            d.finish(&mut m);
            assert_eq!(m.pos, start, "{tool:?}");
        }
    }

    #[test]
    fn buildup_waits_to_know_which_way_the_stroke_goes() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        let start = m.pos.clone();
        let (step, _) = stroke(Tool::ClayBuildup, &mut m, false);
        assert!(step.verts.is_empty() && m.pos == start);
    }

    fn grabbed_sphere(centre: Vec3, offset: Vec3, mirror: bool, mask_first: bool) -> (SculptMesh, Vec<Vec3>) {
        let mut m = SculptMesh::icosphere(7, 1.0);
        if mask_first {
            for _ in 0..3 {
                let mut s = Stroke::begin(Tool::Mask, &m, Before::default());
                let mut d = Dirty::default();
                d.begin(m.pos.len());
                s.dab(&mut m, Dab { centre, radius: 0.15, strength: 1.0, invert: false }, &mut d);
            }
        }
        let start = m.pos.clone();
        let mut s = Stroke::begin(Tool::Grab, &m, Before::default());
        s.symmetry(Symmetry { mirror: [mirror, false, false], ..Symmetry::default() }.copies(Affine3A::IDENTITY));
        s.grab(&m, Dab { centre, radius: 0.3, strength: 1.0, invert: false });
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        s.drag(&mut m, offset, &mut d);
        (m, start)
    }

    #[test]
    fn grab_beside_the_mirror_line_doesnt_tear_along_it() {
        // A grab whose reach crosses x = 0: the vertices either side of the line must move together.
        let (m, start) = grabbed_sphere(Vec3::new(0.1, 0.0, 0.995).normalize(), Vec3::new(0.2, 0.5, 0.3), true, false);
        let mut worst = 0.0f32;
        let mut pairs = 0;
        for v in 0..m.pos.len() {
            for &n in m.neighbours(v as u32) {
                let (a, b) = (m.pos[v] - start[v], m.pos[n as usize] - start[n as usize]);
                // The steepest honest slope of the pull is about 1.5 times offset over radius (3.2 here); a tear is ten times that.
                worst = worst.max((a - b).length() / start[v].distance(start[n as usize]).max(1e-6));
                pairs += 1;
            }
        }
        assert!(pairs > 1000);
        assert!(worst < 5.0, "neighbouring vertices pulled apart by {worst} times their spacing");
    }

    #[test]
    fn grab_with_mirror_pulls_the_two_sides_as_mirror_images() {
        let (m, start) = grabbed_sphere(Vec3::new(0.7, 0.3, 0.6).normalize(), Vec3::new(0.2, 0.5, 0.3), true, false);
        let moved = |x: f32| m.pos.iter().zip(&start).filter(|(p, s)| (**p - **s).length() > 1e-4 && s.x * x > 0.0).count();
        let (right, left) = (moved(1.0), moved(-1.0));
        assert!(right > 500 && (right as f32 - left as f32).abs() < right as f32 * 0.1, "{right} {left}");
        let top = |sign: f32| m.pos.iter().filter(|p| p.x * sign > 0.0).map(|p| p.y).fold(f32::MIN, f32::max);
        assert!((top(1.0) - top(-1.0)).abs() < 0.02, "{} {}", top(1.0), top(-1.0));
    }

    #[test]
    fn grab_leaves_masked_clay_where_it_is() {
        let c = Vec3::new(0.0, 0.0, 1.0);
        let (m, start) = grabbed_sphere(c, Vec3::new(0.0, 0.4, 0.2), false, true);
        let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
        assert!(!masked.is_empty());
        assert!(masked.iter().all(|&v| m.pos[v] == start[v]));
        assert!((0..m.pos.len()).any(|v| m.pos[v] != start[v]));
    }

    /// The radial distance (from the middle of the sphere) of every vertex after a stroke, against before.
    fn change(m: &SculptMesh, start: &[Vec3]) -> Vec<f32> {
        m.pos.iter().zip(start).map(|(p, s)| p.length() - s.length()).collect()
    }

    #[test]
    fn dam_standard_cuts_a_channel_with_a_lip_beside_it() {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let start = m.pos.clone();
        long_stroke(Tool::DamStandard, &mut m, 10, 1);
        let d = change(&m, &start);
        let (deepest, highest) = (d.iter().cloned().fold(0.0f32, f32::min), d.iter().cloned().fold(0.0f32, f32::max));
        assert!(deepest < -0.02, "the middle goes in: {deepest}");
        assert!(highest > 0.004, "and a lip stands up beside it: {highest}");
        // The lip is off the line: the vertices that went up all sit further from it than the ones that went deepest.
        let across = |v: usize| m.pos[v].y.abs();
        let dig_side = (0..d.len()).filter(|&v| d[v] < deepest * 0.5).map(across).fold(0.0f32, f32::max);
        let lip_side = (0..d.len()).filter(|&v| d[v] > highest * 0.5).map(across).fold(f32::MAX, f32::min);
        assert!(lip_side > dig_side * 0.9, "{lip_side} beside {dig_side}");
        // Inverted, it raises a ridge where it would have cut.
        let mut inv = SculptMesh::icosphere(7, 1.0);
        let mut s = Stroke::begin(Tool::DamStandard, &inv, Before::default());
        let mut dirty = Dirty::default();
        dirty.begin(inv.pos.len());
        for i in 0..10 {
            let x = -0.3 + 0.6 * i as f32 / 9.0;
            s.dab(&mut inv, Dab { centre: Vec3::new(x, 0.0, (1.0 - x * x).sqrt()), radius: 0.25, strength: 1.0, invert: true }, &mut dirty);
            dirty.finish(&mut inv);
            dirty.begin(inv.pos.len());
        }
        assert!(change(&inv, &start).iter().cloned().fold(0.0f32, f32::max) > 0.02);
    }

    #[test]
    fn crease_is_a_narrower_sharper_line_than_dam_standard() {
        let (mut dam, mut crease) = (SculptMesh::icosphere(7, 1.0), SculptMesh::icosphere(7, 1.0));
        let start = dam.pos.clone();
        long_stroke(Tool::DamStandard, &mut dam, 10, 1);
        long_stroke(Tool::Crease, &mut crease, 10, 1);
        // How wide each is where it has cut half as deep as it goes.
        let width = |m: &SculptMesh| {
            let d = change(m, &start);
            let deepest = d.iter().cloned().fold(0.0f32, f32::min);
            (0..m.pos.len()).filter(|&v| d[v] < deepest * 0.5 && m.pos[v].x.abs() < 0.1).map(|v| m.pos[v].y.abs()).fold(0.0f32, f32::max)
        };
        let (wd, wc) = (width(&dam), width(&crease));
        assert!(wc > 0.0 && wc < wd * 0.8, "crease {wc}, dam {wd}");
        assert!(change(&crease, &start).iter().cloned().fold(0.0f32, f32::min) < -0.02);
    }

    #[test]
    fn carving_brushes_wait_for_the_stroke_to_have_a_heading_and_undo_cleanly() {
        for tool in [Tool::DamStandard, Tool::Crease] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            let (step, _) = stroke(tool, &mut m, false);
            assert!(step.verts.is_empty(), "{tool:?} needs a heading first");
            let start = m.pos.clone();
            let mut step = long_stroke(tool, &mut m, 8, 2);
            assert!(!step.verts.is_empty());
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            step.swap(&mut m, &mut d);
            d.finish(&mut m);
            assert_eq!(m.pos, start, "{tool:?}");
        }
    }

    /// One full-strength dab at the sphere's front with the pen leaning as given.
    fn leaning_dab(tool: Tool, lean: Option<Vec3>) -> (SculptMesh, Step) {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let mut s = Stroke::begin(tool, &m, Before::default());
        s.set_lean(lean);
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        s.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: false }, &mut dirty);
        dirty.finish(&mut m);
        (m, Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask, ..Step::default() })
    }

    #[test]
    fn a_leaning_pen_turns_the_square_tip_and_needs_no_travel() {
        // Without a lean the square tip waits for the stroke to have a heading; with one it lays at once.
        assert!(leaning_dab(Tool::ClayBuildup, None).1.verts.is_empty());
        let (along_x, a) = leaning_dab(Tool::ClayBuildup, Some(Vec3::X));
        let (along_diag, _) = leaning_dab(Tool::ClayBuildup, Some(Vec3::new(1.0, 1.0, 0.0).normalize()));
        assert!(!a.verts.is_empty());
        // Turned half a quarter, the square's corners reach other vertices.
        assert!(along_x.pos != along_diag.pos);
        // The carving lines still go by the stroke, not the pen.
        assert!(leaning_dab(Tool::Crease, Some(Vec3::X)).1.verts.is_empty());
    }

    #[test]
    fn a_leaning_pen_tilts_the_plane_flatten_presses_to() {
        let (upright, _) = leaning_dab(Tool::Flatten, None);
        let (tilted, _) = leaning_dab(Tool::Flatten, Some(Vec3::X * 0.9));
        assert!(upright.pos != tilted.pos);
        // Tilted towards +x, the plane takes more off the +x side than the -x side, compared with upright.
        let drop = |a: &SculptMesh, side: f32| -> f32 { (0..a.pos.len()).filter(|&v| a.pos[v].x * side > 0.05 && a.pos[v].z > 0.9).map(|v| a.pos[v].length()).sum::<f32>() };
        let tilt_balance = drop(&tilted, 1.0) - drop(&tilted, -1.0);
        let flat_balance = drop(&upright, 1.0) - drop(&upright, -1.0);
        assert!(tilt_balance != flat_balance);
    }

    #[test]
    fn masked_clay_resists_the_carving_brushes() {
        for tool in [Tool::DamStandard, Tool::Crease] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            for _ in 0..4 {
                stroke(Tool::Mask, &mut m, false);
            }
            let start = m.pos.clone();
            let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
            assert!(!masked.is_empty());
            long_stroke(tool, &mut m, 10, 2);
            assert!(masked.iter().all(|&v| m.pos[v] == start[v]), "{tool:?} moved masked clay");
            assert!((0..m.pos.len()).any(|v| m.pos[v] != start[v]), "{tool:?} did nothing off the mask");
        }
    }

    /// Lets a mesh's normals, page bounds and so on catch up after its points were moved by hand.
    fn settle(m: &mut SculptMesh) {
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
    }

    /// A sphere with a bump pattern of about 0.03 on it, so there are peaks and hollows to work.
    fn bumpy_sphere() -> SculptMesh {
        fine_bumps(12.0)
    }

    /// The same, with bumps `freq` across a unit: a larger number is a finer grain.
    fn fine_bumps(freq: f32) -> SculptMesh {
        let mut m = SculptMesh::icosphere(6, 1.0);
        for p in m.pos.iter_mut() {
            *p *= 1.0 + 0.03 * (freq * p.x).cos() * (freq * p.y).sin();
        }
        settle(&mut m);
        m
    }

    /// A flat square, `n` quads a side, from -1 to 1, with its height set by `height(x, y)`.
    fn sheet(n: usize, height: impl Fn(f32, f32) -> f32) -> SculptMesh {
        let at = |i: usize, j: usize| Vec3::new(-1.0 + 2.0 * i as f32 / n as f32, -1.0 + 2.0 * j as f32 / n as f32, 0.0);
        let pos: Vec<Vec3> = (0..=n).flat_map(|j| (0..=n).map(move |i| (i, j))).map(|(i, j)| at(i, j)).collect();
        let id = |i: usize, j: usize| (j * (n + 1) + i) as u32;
        let tris = (0..n).flat_map(|j| (0..n).map(move |i| (i, j))).flat_map(|(i, j)| [[id(i, j), id(i + 1, j), id(i + 1, j + 1)], [id(i, j), id(i + 1, j + 1), id(i, j + 1)]]).collect();
        let mut m = SculptMesh::new(pos, tris);
        for p in m.pos.iter_mut() {
            p.z = height(p.x, p.y);
        }
        settle(&mut m);
        m
    }

    fn dabs(tool: Tool, m: &mut SculptMesh, centres: &[Vec3], radius: f32, invert: bool, lock: bool, mirror: bool) -> Step {
        let mut s = Stroke::begin(tool, m, Before::default());
        s.lock_plane = lock;
        s.symmetry(Symmetry { mirror: [mirror, false, false], ..Symmetry::default() }.copies(Affine3A::IDENTITY));
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        for &centre in centres {
            s.dab(m, Dab { centre, radius, strength: 1.0, invert }, &mut dirty);
            dirty.finish(m);
            dirty.begin(m.pos.len());
        }
        Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask, ..Step::default() }
    }

    fn top() -> Vec<Vec3> {
        vec![Vec3::new(0.0, 0.0, 1.0); 6]
    }

    #[test]
    fn scrape_lowers_peaks_and_never_fills_a_hollow_where_flatten_does() {
        let (mut sc, mut fl) = (bumpy_sphere(), bumpy_sphere());
        let start = sc.pos.clone();
        dabs(Tool::Scrape, &mut sc, &top(), 0.4, false, false, false);
        dabs(Tool::Flatten, &mut fl, &top(), 0.4, false, false, false);
        let dz = |m: &SculptMesh| m.pos.iter().zip(&start).map(|(p, s)| p.z - s.z).collect::<Vec<f32>>();
        let (s, f) = (dz(&sc), dz(&fl));
        assert!(s.iter().all(|&d| d <= 1e-4), "Scrape raised something by {}", s.iter().cloned().fold(0.0, f32::max));
        assert!(s.iter().cloned().fold(0.0, f32::min) < -0.01, "Scrape took nothing off the peaks");
        assert!(f.iter().cloned().fold(0.0, f32::max) > 0.01, "Flatten fills hollows");
    }

    #[test]
    fn inverted_scrape_fills_hollows_and_leaves_peaks() {
        let mut m = bumpy_sphere();
        let start = m.pos.clone();
        dabs(Tool::Scrape, &mut m, &top(), 0.4, true, false, false);
        let dz: Vec<f32> = m.pos.iter().zip(&start).map(|(p, s)| p.z - s.z).collect();
        assert!(dz.iter().all(|&d| d >= -1e-4), "inverted Scrape lowered something");
        assert!(dz.iter().cloned().fold(0.0, f32::max) > 0.01);
    }

    #[test]
    fn a_locked_plane_stays_where_the_stroke_began() {
        // Along a curve, the plane at the start passes above the surface further on: a lock cuts
        // there only what pokes through it, where a plane that follows the brush trims the bumps.
        let path: Vec<Vec3> = (0..10).map(|i| { let x = 0.05 * i as f32; Vec3::new(x, 0.0, (1.0 - x * x).sqrt()) }).collect();
        let (mut free, mut locked) = (bumpy_sphere(), bumpy_sphere());
        let start = free.pos.clone();
        dabs(Tool::Scrape, &mut free, &path, 0.25, false, false, false);
        dabs(Tool::Scrape, &mut locked, &path, 0.25, false, true, false);
        let lowered = |m: &SculptMesh| m.pos.iter().zip(&start).map(|(p, s)| (s.z - p.z).max(0.0)).sum::<f32>();
        assert!(lowered(&locked) > 0.0 && lowered(&locked) < lowered(&free) * 0.6, "locked {} against following {}", lowered(&locked), lowered(&free));
    }

    /// A stroke with Trim on over `path`, walked `laps` times by the one stroke: the stroke, to read its plane from.
    fn trimmed(tool: Tool, m: &mut SculptMesh, path: &[Vec3], radius: f32, invert: bool, laps: usize) -> Stroke {
        let mut s = Stroke::begin(tool, m, Before::default());
        s.trim = true;
        s.symmetry(Symmetry::default().copies(Affine3A::IDENTITY));
        walk_path(&mut s, m, path, radius, invert, laps);
        s
    }

    /// Dabs of `s` along `path`, `laps` times over.
    fn walk_path(s: &mut Stroke, m: &mut SculptMesh, path: &[Vec3], radius: f32, invert: bool, laps: usize) {
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        for _ in 0..laps {
            for &centre in path {
                s.dab(m, Dab { centre, radius, strength: 1.0, invert }, &mut dirty);
                dirty.finish(m);
                dirty.begin(m.pos.len());
            }
        }
    }

    /// Dabs along the top of the unit sphere, the first held a few times as a press does.
    fn trim_path() -> Vec<Vec3> {
        let along = (0..8).map(|i| { let x = 0.04 * i as f32; Vec3::new(x, 0.0, (1.0 - x * x).sqrt()) });
        std::iter::repeat_n(Vec3::new(0.0, 0.0, 1.0), 4).chain(along).collect()
    }

    #[test]
    fn trim_takes_what_stands_above_the_plane_onto_it_and_never_past() {
        let radius = 0.4;
        for tool in [Tool::Scrape, Tool::Flatten] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            let start = m.pos.clone();
            let path = trim_path();
            let mut s = trimmed(tool, &mut m, &path, radius, false, 1);
            let (n, p) = s.locked.expect("the plane was held");
            let height = |v: Vec3| (v - p).dot(n);
            let near = |v: Vec3, within: f32| path.iter().any(|c| v.distance(*c) < within);
            let mut cut = 0;
            for (i, (&was, &now)) in start.iter().zip(&m.pos).enumerate() {
                if height(was) <= 0.0 {
                    assert_eq!(was, now, "{tool:?}: a point below the plane moved (vertex {i})");
                    continue;
                }
                // Reached by the tip's middle: on the plane. Anything the stroke reached: not above it.
                if near(was, radius * 0.25) {
                    assert!(height(now).abs() <= 1e-4 * radius, "{tool:?}: a point in the middle is {} off the plane", height(now));
                    cut += 1;
                }
                if near(was, radius * 0.6) {
                    assert!(height(now) <= 1e-4 * radius, "{tool:?}: a point the stroke reached stands {} above the plane", height(now));
                }
                assert!(height(now) >= -1e-4 * radius, "{tool:?}: a point went {} past the plane", height(now));
            }
            assert!(cut > 10, "{tool:?}: the plane cut only {cut} points");
            // The same stroke over the same path again has nothing left to take.
            let again = m.pos.clone();
            walk_path(&mut s, &mut m, &path, radius, false, 1);
            let moved = again.iter().zip(&m.pos).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max);
            assert!(moved <= 1e-4 * radius, "{tool:?}: a second pass moved a point {moved}");
        }
    }

    #[test]
    fn a_second_trim_stroke_barely_changes_a_facet_the_first_cut() {
        let radius = 0.4;
        let mut m = SculptMesh::icosphere(6, 1.0);
        let start = m.pos.clone();
        trimmed(Tool::Scrape, &mut m, &trim_path(), radius, false, 1);
        let first = m.pos.clone();
        trimmed(Tool::Scrape, &mut m, &trim_path(), radius, false, 1);
        let depth = |a: &[Vec3], b: &[Vec3]| a.iter().zip(b).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max);
        let (cut, again) = (depth(&start, &first), depth(&first, &m.pos));
        // The new stroke measures its plane afresh under the flat facet and the clay round it, so it lies a little lower: a trim of a trim, not a second cut.
        assert!(again < cut * 0.5, "the first cut took {cut}, a second stroke {again} more");
    }

    #[test]
    fn inverted_trim_fills_up_to_the_plane_and_never_past() {
        let radius = 0.4;
        let mut m = fine_bumps(12.0);
        let start = m.pos.clone();
        let path = trim_path();
        let s = trimmed(Tool::Scrape, &mut m, &path, radius, true, 2);
        let (n, p) = s.locked.expect("the plane was held");
        let height = |v: Vec3| (v - p).dot(n);
        let mut raised = 0;
        for (&was, &now) in start.iter().zip(&m.pos) {
            if height(was) >= 0.0 {
                assert_eq!(was, now, "a point above the plane moved");
            } else {
                assert!(height(now) <= 1e-4 * radius, "a point went {} past the plane", height(now));
                if was != now {
                    raised += 1;
                }
            }
        }
        assert!(raised > 0, "nothing was filled");
    }

    #[test]
    fn trim_off_leaves_scrape_and_flatten_as_they_were() {
        for tool in [Tool::Scrape, Tool::Flatten] {
            let (mut a, mut b) = (bumpy_sphere(), bumpy_sphere());
            dabs(tool, &mut a, &top(), 0.4, false, false, false);
            let mut s = Stroke::begin(tool, &b, Before::default());
            s.trim = false;
            walk_path(&mut s, &mut b, &top(), 0.4, false, 1);
            assert_eq!(a.pos, b.pos, "{tool:?}");
            assert!(s.locked.is_none(), "{tool:?}");
            assert_eq!(s.gpu_ok(), tool == Tool::Flatten, "{tool:?}");
        }
        // With Trim on, neither goes to the card, which has no plane to hold.
        for tool in [Tool::Scrape, Tool::Flatten] {
            let m = bumpy_sphere();
            let mut s = Stroke::begin(tool, &m, Before::default());
            s.trim = true;
            assert!(!s.gpu_ok(), "{tool:?}");
        }
    }

    #[test]
    fn a_locked_plane_is_mirrored_with_the_stroke() {
        let path: Vec<Vec3> = (0..8).map(|i| { let x = 0.1 + 0.04 * i as f32; Vec3::new(x, 0.0, (1.0 - x * x).sqrt()) }).collect();
        let mut m = SculptMesh::icosphere(6, 1.0);
        for p in m.pos.iter_mut() {
            *p *= 1.0 + 0.03 * (12.0 * p.x).cos() * (12.0 * p.y).sin().abs();
        }
        settle(&mut m);
        let start = m.pos.clone();
        dabs(Tool::Scrape, &mut m, &path, 0.25, false, true, true);
        let lowered = |side: f32| m.pos.iter().zip(&start).filter(|(_, s)| s.x * side > 0.0).map(|(p, s)| (s.length() - p.length()).max(0.0)).sum::<f32>();
        let (right, left) = (lowered(1.0), lowered(-1.0));
        assert!(right > 0.0 && (right - left).abs() < right * 0.2, "right {right}, left {left}");
    }

    /// The highest point along a sheet's middle row (a ridge at x = 0).
    fn ridge(m: &SculptMesh) -> f32 {
        m.pos.iter().filter(|p| p.x.abs() < 0.03 && p.y.abs() < 0.3).map(|p| p.z).fold(f32::MIN, f32::max)
    }

    #[test]
    fn polish_keeps_a_crease_that_smooth_rounds_off() {
        let roof = |x: f32, _y: f32| 0.5 - 0.5 * x.abs();
        let (mut po, mut sm) = (sheet(60, roof), sheet(60, roof));
        let before = ridge(&po);
        let along: Vec<Vec3> = (0..5).map(|i| Vec3::new(0.0, -0.2 + 0.1 * i as f32, before)).collect();
        for _ in 0..4 {
            dabs(Tool::Polish, &mut po, &along, 0.3, false, false, false);
            dabs(Tool::Smooth, &mut sm, &along, 0.3, false, false, false);
        }
        let (lost_polish, lost_smooth) = (before - ridge(&po), before - ridge(&sm));
        assert!(lost_smooth > 0.02, "Smooth should round the ridge ({lost_smooth})");
        assert!(lost_polish < lost_smooth * 0.3, "Polish lost {lost_polish} of the ridge, Smooth {lost_smooth}");
    }

    #[test]
    fn polish_evens_bumps_without_shrinking_the_ball() {
        let (mut po, mut sm) = (fine_bumps(40.0), fine_bumps(40.0));
        let spread = |m: &SculptMesh| { let r: Vec<f32> = m.pos.iter().filter(|p| p.z > 0.8).map(|p| p.length()).collect(); let mean = r.iter().sum::<f32>() / r.len() as f32; (mean, (r.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / r.len() as f32).sqrt()) };
        let (mean0, dev0) = spread(&po);
        for _ in 0..8 {
            dabs(Tool::Polish, &mut po, &top(), 0.6, false, false, false);
            dabs(Tool::Smooth, &mut sm, &top(), 0.6, false, false, false);
        }
        let ((mp, dp), (ms, ds)) = (spread(&po), spread(&sm));
        assert!((dev0 - dp) > (dev0 - ds) * 0.6, "Polish took the bumps from {dev0} to {dp}, Smooth to {ds}");
        assert!((mean0 - mp) < (mean0 - ms) * 0.7 && (mean0 - mp) < 0.02, "Polish shrank the ball by {}, Smooth by {}", mean0 - mp, mean0 - ms);
    }

    #[test]
    fn masked_clay_resists_scrape_and_polish_and_both_undo() {
        for tool in [Tool::Scrape, Tool::Polish] {
            let mut m = bumpy_sphere();
            for _ in 0..4 {
                stroke(Tool::Mask, &mut m, false);
            }
            let start = m.pos.clone();
            let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
            assert!(!masked.is_empty());
            let mut step = dabs(tool, &mut m, &top(), 0.5, false, false, false);
            assert!(masked.iter().all(|&v| m.pos[v] == start[v]), "{tool:?} moved masked clay");
            assert!((0..m.pos.len()).any(|v| m.pos[v] != start[v]), "{tool:?} did nothing off the mask");
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            step.swap(&mut m, &mut d);
            assert_eq!(m.pos, start, "{tool:?} undoes cleanly");
        }
    }

    #[test]
    fn tools_are_found_by_name() {
        assert_eq!(Tool::parse("clay buildup"), Some(Tool::ClayBuildup));
        assert_eq!(Tool::parse("Clay"), Some(Tool::Clay));
        assert_eq!(Tool::parse("scrape"), Some(Tool::Scrape));
        assert_eq!(Tool::parse("Polish"), Some(Tool::Polish));
        assert_eq!(Tool::parse("dam-standard"), Some(Tool::DamStandard));
        assert_eq!(Tool::parse("crease"), Some(Tool::Crease));
        assert_eq!(Tool::parse("nope"), None);
    }

    /// A stroke with `auto` on, at the top of the sphere.
    fn auto_stroke(m: &mut SculptMesh, auto: Auto, centre: Vec3, radius: f32) {
        let mut s = Stroke::begin(Tool::Draw, m, Before::default());
        s.auto_mask(auto, m);
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        s.dab(m, Dab { centre, radius, strength: 1.0, invert: false }, &mut dirty);
        dirty.finish(m);
    }

    /// Two layers of sphere back to back, like an ear: a plate with a front and a back face.
    fn plate() -> SculptMesh {
        let mut m = SculptMesh::icosphere(6, 1.0);
        // Squash the ball flat so its two faces sit 0.1 apart.
        for p in m.pos.iter_mut() {
            p.z *= 0.05;
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        m
    }

    #[test]
    fn the_face_set_border_holds_a_stroke_to_the_set_it_began_in() {
        // The ball's right half is set 1, and a wide dab on the seam begins in set 1 (just inside it).
        let ball = || {
            let mut m = SculptMesh::icosphere(6, 1.0);
            let ids: Vec<u16> = m.tris.iter().map(|t| if (m.pos[t[0] as usize] + m.pos[t[1] as usize] + m.pos[t[2] as usize]).x > 0.0 { 1 } else { 0 }).collect();
            m.set_face_sets(ids);
            m
        };
        let at = Vec3::new(0.05, 0.0, 1.0).normalize();
        let (mut free, mut held) = (ball(), ball());
        let start = held.pos.clone();
        auto_stroke(&mut free, Auto::default(), at, 0.5);
        auto_stroke(&mut held, Auto { face_set: true, ..Auto::default() }, at, 0.5);
        let moved = |m: &SculptMesh, side: f32| (0..m.pos.len()).filter(|&v| m.pos[v] != start[v] && start[v].x * side > 0.0).count();
        // Free, the brush works both halves; held, nothing of the other half moves (but for the points on the seam, which are partly in).
        assert!(moved(&free, -1.0) > 20, "{}", moved(&free, -1.0));
        assert!(moved(&held, 1.0) > 20);
        let far = (0..held.pos.len()).filter(|&v| held.pos[v] != start[v] && start[v].x < -0.05).count();
        assert_eq!(far, 0, "the other set was worked");
        // The other way round: begun in set 0, it stays out of set 1.
        let mut other = ball();
        auto_stroke(&mut other, Auto { face_set: true, ..Auto::default() }, Vec3::new(-0.05, 0.0, 1.0).normalize(), 0.5);
        assert_eq!((0..other.pos.len()).filter(|&v| other.pos[v] != start[v] && start[v].x > 0.05).count(), 0);
    }

    #[test]
    fn backface_leaves_the_far_face_of_a_thin_plate_alone() {
        let mut free = plate();
        let mut held = plate();
        let start = held.pos.clone();
        let top = Vec3::new(0.0, 0.0, 0.05);
        auto_stroke(&mut free, Auto::default(), top, 0.4);
        auto_stroke(&mut held, Auto { backface: true, ..Auto::default() }, top, 0.4);
        let low = |m: &SculptMesh, s: &[Vec3]| (0..m.pos.len()).filter(|&v| s[v].z < -0.02).any(|v| m.pos[v] != s[v]);
        assert!(low(&free, &start), "without it the stroke pulls the underside too");
        assert!(!low(&held, &start), "with it the underside stays put");
        assert!((0..held.pos.len()).any(|v| held.pos[v] != start[v]), "the top still builds");
    }

    #[test]
    fn auto_masks_never_touch_the_painted_mask() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        stroke(Tool::Mask, &mut m, false);
        let painted = m.mask.values().to_vec();
        auto_stroke(&mut m, Auto { backface: true, curve: Curve::Cavity, ..Auto::default() }, Vec3::Z, 0.3);
        assert_eq!(m.mask.values(), painted.as_slice());
    }

    #[test]
    fn cavity_works_only_a_hollow_and_peaks_only_a_ridge() {
        // A bump built on the sphere has a ridge round its top and a hollow where it meets the ball.
        let mut build = SculptMesh::icosphere(7, 1.0);
        for _ in 0..4 {
            stroke(Tool::Draw, &mut build, false);
        }
        let moved = |auto: Auto| {
            let mut m = SculptMesh::icosphere(7, 1.0);
            m.pos.clone_from(&build.pos);
            let all: Vec<u32> = (0..m.pos.len() as u32).collect();
            m.refresh_normals(&all);
            m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
            let before = m.pos.clone();
            auto_stroke(&mut m, auto, Vec3::new(0.0, 0.0, 1.0), 0.6);
            (0..m.pos.len()).filter(|&v| m.pos[v] != before[v]).count()
        };
        let all = moved(Auto::default());
        let hollows = moved(Auto { curve: Curve::Cavity, ..Auto::default() });
        let ridges = moved(Auto { curve: Curve::Peaks, ..Auto::default() });
        assert!(all > 0 && hollows < all && ridges < all, "{all} {hollows} {ridges}");
        assert!(hollows + ridges <= all, "no vertex is both: {all} {hollows} {ridges}");
    }

    /// `cargo test --release auto_mask_timing -- --ignored --nocapture`: what a dab costs with each
    /// auto-mask on, on a mesh bumpy enough that hollows and ridges are everywhere (a plain ball
    /// has none, so there the measure runs but nothing passes it). Level from `BARRO_BENCH`, default 9.
    #[test]
    #[ignore]
    fn auto_mask_timing() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let mut m = SculptMesh::icosphere(level, 1.0);
        for p in m.pos.iter_mut() {
            let q = *p * 9.0;
            *p *= 1.0 + 0.03 * (q.x.sin() * q.y.cos() + q.z.sin());
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        for (name, auto) in [
            ("off", Auto::default()),
            ("backface", Auto { backface: true, ..Auto::default() }),
            ("cavity", Auto { curve: Curve::Cavity, ..Auto::default() }),
            ("peaks", Auto { curve: Curve::Peaks, ..Auto::default() }),
            ("backface+cavity", Auto { backface: true, curve: Curve::Cavity, ..Auto::default() }),
            ("topological", Auto { topological: true, ..Auto::default() }),
        ] {
            let mut times = Vec::new();
            let mut moved = 0;
            for _ in 0..15 {
                let mut s = Stroke::begin(Tool::Inflate, &m, Before::default());
                s.auto_mask(auto, &m);
                let mut d = Dirty::default();
                d.begin(m.pos.len());
                let at = Vec3::new(0.0, 0.0, 1.0);
                let started = std::time::Instant::now();
                s.dab(&mut m, Dab { centre: at, radius: 0.25, strength: 0.0, invert: false }, &mut d);
                times.push(started.elapsed().as_secs_f32() * 1000.0);
                moved = d.moved.len();
            }
            times.sort_by(f32::total_cmp);
            eprintln!("{name:>16}: dab median {:.2} ms, {moved} vertices passed", times[times.len() / 2]);
        }
    }

    /// `cargo test --release frame_timing -- --ignored --nocapture`: what a frame of sixteen Draw dabs costs
    /// on a bumpy mesh (the fast zigzags' worst case), with Topological off, walking as it goes, and walked
    /// ahead. Level from `BARRO_BENCH`, default 9; the radius from `FRAME_RADIUS`, default 0.1.
    #[test]
    #[ignore]
    fn frame_timing() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let radius: f32 = std::env::var("FRAME_RADIUS").ok().and_then(|v| v.parse().ok()).unwrap_or(0.1);
        let (amp, freq): (f32, f32) = (std::env::var("FRAME_AMP").ok().and_then(|v| v.parse().ok()).unwrap_or(0.03), std::env::var("FRAME_FREQ").ok().and_then(|v| v.parse().ok()).unwrap_or(9.0));
        let mut m = SculptMesh::icosphere(level, 1.0);
        for p in m.pos.iter_mut() {
            let q = *p * freq;
            *p *= 1.0 + amp * (q.x.sin() * q.y.cos() + q.z.sin());
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        let centres: Vec<Vec3> = (0..16).map(|i| Vec3::new(i as f32 * radius * 0.15, 0.0, 1.0).normalize() * 1.0).collect();
        for (name, topological, ahead) in [("off", false, false), ("on, as it goes", true, false), ("on, ahead", true, true)] {
            let (mut times, mut walks) = (Vec::new(), Vec::new());
            for _ in 0..15 {
                let mut s = Stroke::begin(Tool::Draw, &m, Before::default());
                s.auto_mask(Auto { topological, ..Auto::default() }, &m);
                let mut d = Dirty::default();
                d.begin(m.pos.len());
                let started = std::time::Instant::now();
                let sites: Vec<Option<(Vec3, f32)>> = centres.iter().map(|&c| Some((c, radius))).collect();
                let mut walked = if ahead { s.walks_ahead(&m, &sites) } else { Vec::new() };
                walked.resize_with(centres.len(), Vec::new);
                walks.push(started.elapsed().as_secs_f32() * 1000.0);
                for (i, &centre) in centres.iter().enumerate() {
                    s.dab_with(&mut m, Dab { centre, radius, strength: 0.0, invert: false }, &mut d, std::mem::take(&mut walked[i]));
                }
                times.push(started.elapsed().as_secs_f32() * 1000.0);
            }
            times.sort_by(f32::total_cmp);
            walks.sort_by(f32::total_cmp);
            eprintln!("{name:>16}: frame median {:.2} ms (walking ahead {:.2})", times[times.len() / 2], walks[walks.len() / 2]);
        }
    }

    /// `cargo test --release grab_timing -- --ignored --nocapture`: what Grab's press costs on the same rough mesh
    /// (`FRAME_AMP`, `FRAME_FREQ`, `FRAME_RADIUS`, default radius 0.3), with Topological off and on.
    #[test]
    #[ignore]
    fn grab_timing() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let radius: f32 = std::env::var("FRAME_RADIUS").ok().and_then(|v| v.parse().ok()).unwrap_or(0.3);
        let (amp, freq): (f32, f32) = (std::env::var("FRAME_AMP").ok().and_then(|v| v.parse().ok()).unwrap_or(0.05), std::env::var("FRAME_FREQ").ok().and_then(|v| v.parse().ok()).unwrap_or(25.0));
        let mut m = SculptMesh::icosphere(level, 1.0);
        for p in m.pos.iter_mut() {
            let q = *p * freq;
            *p *= 1.0 + amp * (q.x.sin() * q.y.cos() + q.z.sin());
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        let centre = Vec3::new(0.0, 0.0, 1.0);
        for (tool, topological, ahead) in [(Tool::Grab, false, false), (Tool::Grab, true, false), (Tool::Grab, true, true), (Tool::ElasticGrab, false, false), (Tool::ElasticGrab, true, false), (Tool::ElasticGrab, true, true)] {
            let mut times = Vec::new();
            for _ in 0..15 {
                let mut s = Stroke::begin(tool, &m, Before::default());
                s.auto_mask(Auto { topological, ..Auto::default() }, &m);
                // Walked ahead, while the pointer rested: not part of the press.
                let walked = ahead.then(|| Stroke::prewalk(tool, &m, centre, radius, false));
                let started = std::time::Instant::now();
                s.grab_with(&m, Dab { centre, radius, strength: 1.0, invert: false }, walked.as_ref());
                times.push(started.elapsed().as_secs_f32() * 1000.0);
            }
            times.sort_by(f32::total_cmp);
            eprintln!("{tool:?} topological {topological}{}: press median {:.2} ms", if ahead { " walked ahead" } else { "" }, times[times.len() / 2]);
        }
    }

    // Symmetry: every brush lands the same in each copy, and copies that overlap at a plane aren't done twice.

    use crate::symmetry::{Axis, Symmetry};
    use std::collections::HashMap;

    fn key(p: Vec3) -> [i32; 3] {
        [(p.x * 1000.0).round() as i32, (p.y * 1000.0).round() as i32, (p.z * 1000.0).round() as i32]
    }

    /// Checks that the mesh is carried onto itself by `t`: where a vertex began is `t` of where its partner began, and where it ended is `t` of where its partner ended.
    fn assert_carried(start: &[Vec3], m: &SculptMesh, t: Affine3A, what: &str) {
        let at: HashMap<[i32; 3], usize> = start.iter().enumerate().map(|(i, p)| (key(*p), i)).collect();
        let mut worst = 0.0f32;
        for (i, p) in start.iter().enumerate() {
            let want = t.transform_point3(*p);
            // A neighbouring cell counts too, for a point that sits on a rounding edge.
            let k = key(want);
            let j = (-1..=1).flat_map(|a| (-1..=1).flat_map(move |b| (-1..=1).map(move |c| [k[0] + a, k[1] + b, k[2] + c]))).filter_map(|c| at.get(&c).copied()).find(|&j| start[j].distance(want) < 1e-3).unwrap_or_else(|| panic!("{what}: no partner for {p}"));
            worst = worst.max(m.pos[j].distance(t.transform_point3(m.pos[i])));
            let (a, b) = (m.mask.get(i), m.mask.get(j));
            worst = worst.max((a - b).abs());
        }
        assert!(worst < 2e-4, "{what}: {worst} out of step");
    }

    /// A stroke of dabs along a line across the sphere, from `from` to `to` on its surface, with the copies `sym` gives.
    fn sym_stroke(tool: Tool, m: &mut SculptMesh, sym: &Symmetry, from: Vec3, to: Vec3, n: usize) -> Step {
        let mut s = Stroke::begin(tool, m, Before::default());
        s.symmetry(sym.copies(Affine3A::IDENTITY));
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        for i in 0..n {
            let centre = from.lerp(to, i as f32 / (n - 1) as f32).normalize();
            s.dab(m, Dab { centre, radius: 0.3, strength: 1.0, invert: false }, &mut dirty);
            dirty.finish(m);
            dirty.begin(m.pos.len());
        }
        Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask, ..Step::default() }
    }

    fn mirror_x() -> Affine3A {
        Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0))
    }

    #[test]
    fn every_brush_comes_out_the_same_on_both_sides_of_a_plane() {
        let sym = Symmetry { mirror: [true, false, false], ..Symmetry::default() };
        // Down the right side and across the plane's edge, so dabs near it overlap their mirrors.
        let (from, to) = (Vec3::new(0.08, 0.5, 1.0), Vec3::new(0.4, -0.5, 1.0));
        for tool in [Tool::Draw, Tool::Inflate, Tool::Clay, Tool::ClayBuildup, Tool::Flatten, Tool::Pinch, Tool::Smooth, Tool::Mask] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            let start = m.pos.clone();
            let step = sym_stroke(tool, &mut m, &sym, from, to, 9);
            assert!(!step.verts.is_empty(), "{tool:?} did nothing");
            assert_carried(&start, &m, mirror_x(), tool.name());
            // Both sides were worked, not just the one the stroke is on.
            let left = if tool == Tool::Mask { step.verts.iter().filter(|&&v| start[v as usize].x < -0.01).count() } else { step.verts.iter().filter(|&&v| start[v as usize].x < -0.01 && m.pos[v as usize] != start[v as usize]).count() };
            assert!(left > 0 || tool == Tool::Smooth, "{tool:?} left the far side alone");
        }
    }

    #[test]
    fn a_dab_at_the_plane_is_not_done_twice() {
        let at = Vec3::new(0.06, 0.0, 1.0).normalize();
        let run = |sym: Symmetry| {
            let mut m = SculptMesh::icosphere(6, 1.0);
            let start = m.pos.clone();
            let mut s = Stroke::begin(Tool::Draw, &m, Before::default());
            s.symmetry(sym.copies(Affine3A::IDENTITY));
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            s.dab(&mut m, Dab { centre: at, radius: 0.3, strength: 1.0, invert: false }, &mut d);
            m.pos.iter().zip(&start).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max)
        };
        let (plain, mirrored) = (run(Symmetry::default()), run(Symmetry { mirror: [true, false, false], ..Symmetry::default() }));
        assert!(plain > 0.01);
        // Two stamps added would be twice the height; merged, the seam is as high as one.
        assert!(mirrored < plain * 1.15, "{mirrored} against {plain}");
        assert!(mirrored > plain * 0.9, "{mirrored} against {plain}");
    }

    #[test]
    fn three_planes_and_radial_carry_the_model_onto_itself() {
        let from = Vec3::new(0.2, 0.3, 1.0);
        let to = Vec3::new(0.6, 0.5, 0.8);
        let all = Symmetry { mirror: [true, true, true], ..Symmetry::default() };
        let mut m = SculptMesh::icosphere(6, 1.0);
        let start = m.pos.clone();
        sym_stroke(Tool::Clay, &mut m, &all, from, to, 7);
        for (name, t) in [("x", Vec3::new(-1.0, 1.0, 1.0)), ("y", Vec3::new(1.0, -1.0, 1.0)), ("z", Vec3::new(1.0, 1.0, -1.0))] {
            assert_carried(&start, &m, Affine3A::from_scale(t), name);
        }
        let half = Symmetry { radial: true, count: 2, axis: Axis::Y, ..Symmetry::default() };
        let mut m = SculptMesh::icosphere(6, 1.0);
        sym_stroke(Tool::ClayBuildup, &mut m, &half, from, to, 7);
        assert_carried(&start, &m, Affine3A::from_rotation_y(std::f32::consts::PI), "a half turn");
    }

    #[test]
    fn radial_lands_a_dab_at_each_turn() {
        // A sphere of this make isn't the same after a quarter turn, so look at the bumps instead: one Draw dab, four copies.
        let radial = Symmetry { radial: true, count: 4, axis: Axis::Y, ..Symmetry::default() };
        let mut m = SculptMesh::icosphere(7, 1.0);
        let start = m.pos.clone();
        sym_stroke(Tool::Draw, &mut m, &radial, Vec3::new(0.0, 0.3, 1.0), Vec3::new(0.0, 0.3, 1.0), 2);
        let bump = |centre: Vec3| m.pos.iter().zip(&start).filter(|(_, s)| s.distance(centre) < 0.04).map(|(p, s)| p.distance(*s)).fold(0.0, f32::max);
        let first = bump(Vec3::new(0.0, 0.3, 1.0).normalize());
        assert!(first > 0.01);
        for k in 1..4 {
            let turned = Affine3A::from_rotation_y(std::f32::consts::FRAC_PI_2 * k as f32).transform_point3(Vec3::new(0.0, 0.3, 1.0).normalize());
            let b = bump(turned);
            assert!((b - first).abs() < first * 0.1, "copy {k}: {b} against {first}");
        }
        // Nowhere else: the opposite pole is untouched.
        assert!(bump(Vec3::new(0.0, -1.0, 0.0)) < 1e-6);
    }

    #[test]
    fn grab_drags_each_copy_its_own_way() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        let start = m.pos.clone();
        let sym = Symmetry { mirror: [true, false, false], ..Symmetry::default() };
        let mut s = Stroke::begin(Tool::Grab, &m, Before::default());
        s.symmetry(sym.copies(Affine3A::IDENTITY));
        s.grab(&m, Dab { centre: Vec3::new(0.5, 0.2, 0.8).normalize(), radius: 0.4, strength: 1.0, invert: false });
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        s.drag(&mut m, Vec3::new(0.12, 0.05, -0.03), &mut d);
        assert_carried(&start, &m, mirror_x(), "grab");
        // The right side moved right and the left moved left.
        let (right, left) = (start.iter().zip(&m.pos).filter(|(a, b)| a.x > 0.3 && b.x - a.x > 0.01).count(), start.iter().zip(&m.pos).filter(|(a, b)| a.x < -0.3 && b.x - a.x < -0.01).count());
        assert!(right > 0 && left == right, "{right} and {left}");
    }

    /// Topological reach, on two sheets 0.15 apart that join a long way off: the lower one is 0.15 below
    /// the upper through the air and about 4 round. Returns which vertices moved.
    fn folded_stroke(tool: Tool, topological: bool, mirror: bool, masked: bool) -> (SculptMesh, Vec<Vec3>) {
        let mut m = crate::geodesic::fixtures::folded_at(20, 0.1, 0.15, -1.0);
        if masked {
            m.mask.ensure(m.pos.len());
            for v in 0..m.pos.len() {
                if m.pos[v].z > 0.1 && m.pos[v].x > 0.3 && m.pos[v].y > 0.5 {
                    m.mask.set(v, 1.0);
                }
            }
        }
        let start = m.pos.clone();
        let centre = Vec3::new(0.4, 0.8, 0.15);
        let mut s = Stroke::begin(tool, &m, Before::default());
        s.auto_mask(Auto { topological, ..Auto::default() }, &m);
        s.symmetry(Symmetry { mirror: [mirror, false, false], ..Symmetry::default() }.copies(Affine3A::IDENTITY));
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        if tool == Tool::Grab {
            s.grab(&m, Dab { centre, radius: 0.4, strength: 1.0, invert: false });
            s.drag(&mut m, Vec3::new(0.0, 0.0, 0.3), &mut d);
        } else {
            s.dab(&mut m, Dab { centre, radius: 0.4, strength: 1.0, invert: false }, &mut d);
        }
        (m, start)
    }

    fn moved_on(m: &SculptMesh, start: &[Vec3], upper: bool) -> usize {
        (0..m.pos.len()).filter(|&v| (m.pos[v].z > 0.1) == upper || (start[v].z > 0.1) == upper).filter(|&v| (start[v].z > 0.1) == upper && m.pos[v] != start[v]).count()
    }

    #[test]
    fn grab_on_one_sheet_doesnt_pull_the_one_beside_it_when_topological() {
        let (air, start) = folded_stroke(Tool::Grab, false, false, false);
        assert!(moved_on(&air, &start, true) > 0 && moved_on(&air, &start, false) > 0, "through the air it takes both sheets");
        let (surface, start) = folded_stroke(Tool::Grab, true, false, false);
        assert!(moved_on(&surface, &start, true) > 0);
        assert_eq!(moved_on(&surface, &start, false), 0, "the sheet below stayed");
        // The sheet it holds goes just as far as it did.
        let top = (0..start.len()).filter(|&v| start[v].z > 0.1 && start[v].distance(Vec3::new(0.4, 0.8, 0.15)) < 0.05).collect::<Vec<_>>();
        assert!(top.iter().all(|&v| (surface.pos[v] - air.pos[v]).length() < 0.02), "held clay at the centre goes as far");
    }

    #[test]
    fn every_brush_keeps_to_its_sheet_when_topological() {
        for tool in [Tool::Draw, Tool::Clay, Tool::ClayBuildup, Tool::Inflate, Tool::Smooth, Tool::Flatten, Tool::Scrape, Tool::Polish, Tool::Pinch, Tool::Mask] {
            let (m, start) = folded_stroke(tool, true, false, false);
            let (upper, lower) = if tool == Tool::Mask {
                let on = |upper: bool| (0..m.pos.len()).filter(|&v| (start[v].z > 0.1) == upper && m.mask.get(v) > 0.0).count();
                (on(true), on(false))
            } else {
                (moved_on(&m, &start, true), moved_on(&m, &start, false))
            };
            // Clay buildup waits for a heading, and the others may have nothing to move on a flat sheet.
            if !matches!(tool, Tool::ClayBuildup | Tool::Flatten | Tool::Scrape | Tool::Polish | Tool::Smooth | Tool::Pinch) {
                assert!(upper > 0, "{tool:?} did nothing to its own sheet");
            }
            assert_eq!(lower, 0, "{tool:?} reached across the gap");
        }
        // And what each brush does without it is the same on the one sheet it reaches.
        let (air, start) = folded_stroke(Tool::Draw, false, false, false);
        assert!(moved_on(&air, &start, false) > 0, "a plain Draw reaches across the gap");
    }

    #[test]
    fn each_symmetry_copy_gets_its_own_reach() {
        for tool in [Tool::Draw, Tool::Grab] {
            let (m, start) = folded_stroke(tool, true, true, false);
            let side = |left: bool, upper: bool| (0..m.pos.len()).filter(|&v| (start[v].x < 0.0) == left && (start[v].z > 0.1) == upper && m.pos[v] != start[v]).count();
            assert!(side(false, true) > 0 && side(true, true) == side(false, true), "{tool:?}: both copies move their own sheet ({} and {})", side(false, true), side(true, true));
            assert_eq!(side(false, false) + side(true, false), 0, "{tool:?}: neither copy reaches the sheet below");
        }
    }

    #[test]
    fn a_frame_walked_ahead_lays_what_walking_as_it_goes_does() {
        let centres = [Vec3::new(0.4, 0.8, 0.15), Vec3::new(0.5, 0.82, 0.15), Vec3::new(0.6, 0.84, 0.15)];
        let run = |ahead: bool| {
            let mut m = crate::geodesic::fixtures::folded_at(20, 0.1, 0.15, -1.0);
            let mut s = Stroke::begin(Tool::Draw, &m, Before::default());
            s.auto_mask(Auto { topological: true, ..Auto::default() }, &m);
            s.symmetry(Symmetry { mirror: [true, false, false], ..Symmetry::default() }.copies(Affine3A::IDENTITY));
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            let sites: Vec<Option<(Vec3, f32)>> = centres.iter().map(|&c| Some((c, 0.4))).collect();
            let mut walked = if ahead { s.walks_ahead(&m, &sites) } else { Vec::new() };
            walked.resize_with(centres.len(), Vec::new);
            for (i, &centre) in centres.iter().enumerate() {
                s.dab_with(&mut m, Dab { centre, radius: 0.4, strength: 0.1, invert: false }, &mut d, std::mem::take(&mut walked[i]));
            }
            m
        };
        let (live, ahead) = (run(false), run(true));
        // The walks were made on the clay as the frame began, so the dabs after the first see it a touch differently, and the three dabs
        // share a walk that measures each point from the nearest of them (a few per cent of the radius different from each dab's own).
        let worst = (0..live.pos.len()).map(|v| live.pos[v].distance(ahead.pos[v])).fold(0.0, f32::max);
        assert!(worst < 0.002, "a frame walked at once moved the clay differently, by {worst}");
        // Both copies and both dabs did something, and the sheet below stayed.
        assert!((0..live.pos.len()).any(|v| live.pos[v].x < 0.0 && live.pos[v].z > 0.1 && live.pos[v].z != 0.15));
        assert!((0..live.pos.len()).all(|v| live.pos[v].z != 0.0 || ahead.pos[v].z == 0.0));
    }

    #[test]
    fn masked_clay_resists_topological_reach() {
        for tool in [Tool::Draw, Tool::Grab] {
            let (m, start) = folded_stroke(tool, true, false, true);
            let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
            assert!(!masked.is_empty());
            assert!(masked.iter().all(|&v| m.pos[v] == start[v]), "{tool:?} moved masked clay");
            assert!(moved_on(&m, &start, true) > 0, "{tool:?} still moves the free clay");
        }
    }

    /// On a sphere nothing is round a fold, so reaching along the surface moves what reaching through the air does.
    #[test]
    fn topological_reach_on_a_ball_is_the_same_brush() {
        let moved = |auto: Auto| {
            let mut m = SculptMesh::icosphere(7, 1.0);
            let before = m.pos.clone();
            auto_stroke(&mut m, auto, Vec3::new(0.0, 0.0, 1.0), 0.4);
            let n = (0..m.pos.len()).filter(|&v| m.pos[v] != before[v]).count();
            let sum: f32 = (0..m.pos.len()).map(|v| (m.pos[v] - before[v]).length()).sum();
            (n, sum)
        };
        let (air_n, air_sum) = moved(Auto::default());
        let (top_n, top_sum) = moved(Auto { topological: true, ..Auto::default() });
        assert!(top_n as f32 > air_n as f32 * 0.9 && top_n <= air_n, "{top_n} of {air_n}");
        assert!((top_sum / air_sum - 1.0).abs() < 0.08, "{top_sum} against {air_sum}");
    }

    /// Times one dab of each planar brush and its neighbours on a bumpy sphere, to see what Scrape and Polish
    /// cost against Flatten and Smooth with no GPU in the way. Level from `BARRO_BENCH`, default 9.
    #[test]
    #[ignore]
    fn planar_timing() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let mut m = SculptMesh::icosphere(level, 1.0);
        for p in m.pos.iter_mut() {
            let q = *p * 9.0;
            *p *= 1.0 + 0.03 * (q.x.sin() * q.y.cos() + q.z.sin());
        }
        settle(&mut m);
        for tool in [Tool::Flatten, Tool::Smooth, Tool::Scrape, Tool::Polish] {
            let mut times = Vec::new();
            let mut moved = 0;
            for _ in 0..15 {
                let mut s = Stroke::begin(tool, &m, Before::default());
                let mut d = Dirty::default();
                d.begin(m.pos.len());
                let started = std::time::Instant::now();
                s.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.15, strength: 0.0001, invert: false }, &mut d);
                times.push(started.elapsed().as_secs_f32() * 1000.0);
                moved = d.moved.len();
            }
            times.sort_by(f32::total_cmp);
            eprintln!("{:>8}: dab median {:.2} ms, worst {:.2} ms, {moved} vertices moved", tool.name(), times[times.len() / 2], times[times.len() - 1]);
        }
    }

    /// One stamp on a flat sheet: where the dab goes, how big it is, which way it is turned, and what it lays.
    fn stamped(m: &mut SculptMesh, kind: crate::vdm::MadeStamp, centre: Vec3, radius: f32, along: Vec3, invert: bool, mirror: bool, strength: f32) -> Step {
        let mut s = Stroke::begin(Tool::Stamp, m, Before::default());
        s.symmetry(Symmetry { mirror: [mirror, false, false], ..Symmetry::default() }.copies(Affine3A::IDENTITY));
        s.stamp_with(Arc::new(Vdm::made(kind)));
        s.stamp_turn(Some(along));
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        s.dab(m, Dab { centre, radius, strength, invert }, &mut dirty);
        dirty.finish(m);
        Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask, ..Step::default() }
    }

    fn highest(m: &SculptMesh) -> f32 {
        m.pos.iter().map(|p| p.z).fold(f32::MIN, f32::max)
    }

    #[test]
    fn a_stamp_lifts_the_clay_under_it_by_its_height_in_the_brushs_size_and_leaves_the_rest() {
        use crate::vdm::MadeStamp;
        let mut m = sheet(80, |_, _| 0.0);
        let before = m.pos.clone();
        let step = stamped(&mut m, MadeStamp::Dome, Vec3::ZERO, 0.5, Vec3::X, false, false, 1.0);
        // The dome is 0.7 half sides high at its middle, and half a side is the radius.
        let top = highest(&m);
        assert!((top - 0.7 * 0.5).abs() < 0.02, "the dome stands {top}");
        for (p, b) in m.pos.iter().zip(&before) {
            if b.truncate().length() > 0.5 * 1.45 {
                assert_eq!(p, b, "clay outside the stamp's square moved");
            }
        }
        // Half the strength, half the height; smaller brush, smaller stamp.
        let mut half = sheet(80, |_, _| 0.0);
        stamped(&mut half, MadeStamp::Dome, Vec3::ZERO, 0.5, Vec3::X, false, false, 0.5);
        assert!((highest(&half) - 0.7 * 0.25).abs() < 0.02);
        let mut small = sheet(80, |_, _| 0.0);
        stamped(&mut small, MadeStamp::Dome, Vec3::ZERO, 0.25, Vec3::X, false, false, 1.0);
        assert!((highest(&small) - 0.7 * 0.25).abs() < 0.02);
        // And it undoes.
        let mut undo = step;
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        undo.swap(&mut m, &mut d);
        assert_eq!(m.pos, before);
    }

    #[test]
    fn inverted_a_stamp_presses_in() {
        use crate::vdm::MadeStamp;
        let mut m = sheet(80, |_, _| 0.0);
        stamped(&mut m, MadeStamp::Dome, Vec3::ZERO, 0.5, Vec3::X, true, false, 1.0);
        let low = m.pos.iter().map(|p| p.z).fold(f32::MAX, f32::min);
        assert!((low + 0.35).abs() < 0.02 && highest(&m) < 0.01, "{low} {}", highest(&m));
    }

    #[test]
    fn a_horn_leans_the_way_the_stamp_is_turned_and_goes_sideways_as_well_as_up() {
        use crate::vdm::MadeStamp;
        let lean = |along: Vec3| {
            let mut m = sheet(80, |_, _| 0.0);
            stamped(&mut m, MadeStamp::Horn, Vec3::ZERO, 0.5, along, false, false, 1.0);
            let tip = (0..m.pos.len()).max_by(|&a, &b| m.pos[a].z.total_cmp(&m.pos[b].z)).unwrap();
            m.pos[tip]
        };
        let (east, north) = (lean(Vec3::X), lean(Vec3::Y));
        assert!(east.x > 0.1 && east.y.abs() < 0.05, "the horn's tip is at {east}");
        assert!(north.y > 0.1 && north.x.abs() < 0.05, "turned to the north it is at {north}");
        assert!(east.z > 0.3 && north.z > 0.3);
    }

    #[test]
    fn a_mirrored_copy_of_a_stamp_is_its_mirror_image() {
        use crate::vdm::MadeStamp;
        let mut m = sheet(120, |_, _| 0.0);
        stamped(&mut m, MadeStamp::Horn, Vec3::new(0.5, 0.0, 0.0), 0.3, Vec3::Y.lerp(Vec3::X, 0.5).normalize(), false, true, 1.0);
        let near = |sign: f32| {
            let top = (0..m.pos.len()).filter(|&v| (m.pos[v].x * sign) > 0.0).max_by(|&a, &b| m.pos[a].z.total_cmp(&m.pos[b].z)).unwrap();
            m.pos[top]
        };
        let (right, left) = (near(1.0), near(-1.0));
        assert!((right.x + left.x).abs() < 0.02 && (right.y - left.y).abs() < 0.02 && (right.z - left.z).abs() < 0.02, "{right} against {left}");
        assert!(right.x > 0.5 + 0.02, "the right horn leans away from the middle, to {right}");
    }

    #[test]
    fn masked_clay_stays_under_a_stamp_and_half_masked_moves_half() {
        use crate::vdm::MadeStamp;
        let mut m = sheet(80, |_, _| 0.0);
        m.mask.ensure(m.pos.len());
        for v in 0..m.pos.len() {
            if m.pos[v].x < 0.0 {
                m.mask.set(v, 1.0);
            } else if m.pos[v].y < 0.0 {
                m.mask.set(v, 0.5);
            }
        }
        let before = m.pos.clone();
        stamped(&mut m, MadeStamp::Dome, Vec3::ZERO, 0.5, Vec3::X, false, false, 1.0);
        for v in 0..m.pos.len() {
            if before[v].x < 0.0 {
                assert_eq!(m.pos[v], before[v], "masked clay moved");
            }
        }
        let rise = |x: f32, y: f32| m.pos.iter().filter(|p| (p.x - x).abs() < 0.03 && (p.y - y).abs() < 0.03).map(|p| p.z).fold(0.0, f32::max);
        let (whole, half) = (rise(0.0, 0.1), rise(0.0, -0.1));
        assert!((half / whole - 0.5).abs() < 0.12, "{half} against {whole}");
    }

    #[test]
    fn a_stamp_laid_again_replaces_the_last_and_doesnt_stack_on_it() {
        use crate::vdm::MadeStamp;
        let mut m = sheet(80, |_, _| 0.0);
        let before = m.pos.clone();
        let mut s = Stroke::begin(Tool::Stamp, &m, Before::default());
        s.stamp_with(Arc::new(Vdm::made(MadeStamp::Dome)));
        s.stamp_turn(Some(Vec3::X));
        let mut dirty = Dirty::default();
        for radius in [0.6, 0.3, 0.45] {
            dirty.begin(m.pos.len());
            s.restamp(&mut m, Dab { centre: Vec3::ZERO, radius, strength: 1.0, invert: false }, &mut dirty);
            dirty.finish(&mut m);
        }
        assert!((highest(&m) - 0.7 * 0.45).abs() < 0.02, "the stamp is {} high", highest(&m));
        // Nothing the bigger stamps reached is left moved where the last one doesn't reach.
        let reach = 0.45 * TIP_REACH;
        for (p, b) in m.pos.iter().zip(&before) {
            if b.truncate().length() > reach {
                assert_eq!(p, b);
            }
        }
        // One undo takes it all back.
        let mut step = Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask, ..Step::default() };
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        step.swap(&mut m, &mut d);
        assert_eq!(m.pos, before);
    }

    #[test]
    fn a_stroke_with_no_stamp_lays_nothing() {
        let mut m = sheet(40, |_, _| 0.0);
        let before = m.pos.clone();
        let mut s = Stroke::begin(Tool::Stamp, &m, Before::default());
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        s.dab(&mut m, Dab { centre: Vec3::ZERO, radius: 0.5, strength: 1.0, invert: false }, &mut dirty);
        assert_eq!(m.pos, before);
    }

    #[test]
    fn a_horn_cut_from_the_model_stamps_back_the_same_shape_elsewhere() {
        use crate::vdm::{Gathered, Patch};
        // A leaning bump on a sheet: its tip is carried along x by its height, as a horn's is.
        let mut sculpted = sheet(160, |_, _| 0.0);
        for p in sculpted.pos.iter_mut() {
            let (dx, dy) = (p.x - 0.3, p.y + 0.2);
            let d = (dx * dx + dy * dy).sqrt();
            let z = 0.3 * (1.0 - (d / 0.25).min(1.0)).powf(1.4);
            p.z = z;
            p.x += 0.5 * z;
        }
        let patch = Patch::new(Vec3::new(0.3, -0.2, 0.0), Vec3::Z, Vec3::X, 0.4);
        // No time limit on the smoothing: with one (the app's, three seconds) a machine busy with other tests stopped it half done and the stamp came out flat.
        let cut = Gathered::of(&sculpted, &patch).and_then(|g| g.cut(96)).expect("a horn is something");
        let mut fresh = sheet(160, |_, _| 0.0);
        let mut s = Stroke::begin(Tool::Stamp, &fresh, Before::default());
        s.stamp_with(Arc::new(cut));
        s.stamp_turn(Some(Vec3::X));
        let mut dirty = Dirty::default();
        dirty.begin(fresh.pos.len());
        s.dab(&mut fresh, Dab { centre: Vec3::new(-0.4, 0.3, 0.0), radius: 0.4, strength: 1.0, invert: false }, &mut dirty);
        let tip = |m: &SculptMesh, c: Vec3| m.pos.iter().filter(|p| (p.truncate() - c.truncate()).length() < 0.8).copied().max_by(|a, b| a.z.total_cmp(&b.z)).unwrap();
        let (was, now) = (tip(&sculpted, Vec3::new(0.3, -0.2, 0.0)), tip(&fresh, Vec3::new(-0.4, 0.3, 0.0)));
        // About as tall, and leaning by about as much (the tip is past its foot by the same amount).
        assert!((was.z - now.z).abs() < 0.04, "was {} tall, now {}", was.z, now.z);
        assert!(((was.x - 0.3) - (now.x + 0.4)).abs() < 0.04, "leaned {} then {}", was.x - 0.3, now.x + 0.4);
    }
}

#[cfg(test)]
#[path = "brush_shape_tests.rs"]
mod shape_tests;

#[cfg(test)]
mod even_strips {
    use super::*;
    use crate::mesh::SculptMesh;

    /// A straight stroke over a sphere, dabs `gap` radii apart (0.15 is the walker's own; a busy frame spreads them to 0.4 and says each stands for
    /// several), the mesh brought up to date every `every` dabs as a frame would. Gives the rise along the middle of the strip and how far its worst
    /// point is off that, as a share of it.
    fn strip(tool: Tool, gap: f32, every: usize) -> (f32, f32) {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let start = m.pos.clone();
        let mut s = Stroke::begin(tool, &m, Before::default());
        s.set_merged(gap / 0.15);
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        let (r, mut x, mut k) = (0.2, -0.5, 0);
        while x <= 0.5 {
            s.dab(&mut m, Dab { centre: Vec3::new(x, 0.0, (1.0 - x * x).sqrt()), radius: r, strength: 0.5, invert: false }, &mut dirty);
            k += 1;
            if k % every == 0 {
                dirty.finish(&mut m);
                dirty.begin(m.pos.len());
            }
            x += r * gap;
        }
        dirty.finish(&mut m);
        let rises: Vec<f32> = (0..m.pos.len()).filter(|&i| start[i].y.abs() < 0.006 && start[i].z > 0.0 && start[i].x.abs() < 0.25).map(|i| m.pos[i].length() - 1.0).collect();
        let mean = rises.iter().sum::<f32>() / rises.len() as f32;
        (mean, rises.iter().map(|h| (h - mean).abs()).fold(0.0, f32::max) / mean)
    }

    #[test]
    fn clay_strips_stay_even_when_a_busy_frame_spreads_the_dabs() {
        // Merged dabs pressing harder rippled these strips 6 to 7% at the dabs' spacing, and the plane leaning with each frame's new normals stepped
        // them at every frame; the merged strip also stood 60% taller than the same stroke laid at the usual spacing.
        for tool in [Tool::Clay, Tool::ClayBuildup] {
            let (usual, _) = strip(tool, 0.15, 1);
            for (gap, every) in [(0.15, 8), (0.4, 1), (0.4, 8)] {
                let (mean, off) = strip(tool, gap, every);
                assert!(off < 0.02, "{tool:?} {gap} {every}: worst point {:.1}% off the strip's height", off * 100.0);
                assert!((mean / usual - 1.0).abs() < 0.03, "{tool:?} {gap} {every}: {mean} against {usual}");
            }
        }
    }
}


#[cfg(test)]
#[path = "brush_mirror_tests.rs"]
mod mirror_tests;
