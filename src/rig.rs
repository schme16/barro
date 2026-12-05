//! Rig it: what a model is (a person, a four-legged animal, a bird, something else), where its joints go, and the plain names for them. GPU-free.
//!
//! The skeleton underneath is `skeleton.rs`'s. This is what sits on top so nobody has to know what a rig is: one call looks at the clay
//! (`Probe`: a sample of the surface, the feet, the head, the hands), says what it is (`classify`), and puts every joint where it belongs
//! with no clicks (`place`). Each joint is given a **role** (which part of the body, and which step along it) so that grabbing a hand
//! (`rigik.rs`), the pose library (`rigpose.rs`) and the glTF export know an elbow from a knee without reading names.
//!
//! Models face +Z and stand on Y, as the starters do, and are the same on both sides of X. The left side (the one at +X) is placed and the
//! skeleton's mirror makes the right.

use glam::Vec3;

use crate::mesh::SculptMesh;
use crate::skeleton::{Skeleton, middle_under};

/// What Rig it took a model for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    /// Joints put in by hand, or none yet.
    #[default]
    None,
    Human,
    FourLegged,
    Bird,
    /// Something Rig it can't read the shape of: a bendy spine along its longest way.
    Other,
    /// A long body with no legs, a snake, a worm, an eel or a tentacle: a chain of joints along the middle of it, however it curls.
    Long,
}

impl Kind {
    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(c: u8) -> Kind {
        match c {
            1 => Kind::Human,
            2 => Kind::FourLegged,
            3 => Kind::Bird,
            4 => Kind::Other,
            5 => Kind::Long,
            _ => Kind::None,
        }
    }

    /// What it is called in a sentence: "Rigged as a person".
    pub fn label(self) -> &'static str {
        match self {
            Kind::None => "joints you placed",
            Kind::Human => "a person",
            Kind::FourLegged => "a four-legged animal",
            Kind::Bird => "a bird",
            Kind::Other => "a bendy shape",
            Kind::Long => "a long body (a snake or a worm)",
        }
    }
}

/// Which part of the body a joint belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Part {
    #[default]
    None,
    /// The middle line: hips, spine, chest, neck, head.
    Body,
    Arm,
    Leg,
    /// A four-legged animal's legs (a person's are `Leg`).
    FrontLeg,
    HindLeg,
    Wing,
    Tail,
    /// The ends of a bendy shape's spine.
    Bend,
}

impl Part {
    fn from_code(c: u16) -> Part {
        match c {
            1 => Part::Body,
            2 => Part::Arm,
            3 => Part::Leg,
            4 => Part::FrontLeg,
            5 => Part::HindLeg,
            6 => Part::Wing,
            7 => Part::Tail,
            8 => Part::Bend,
            _ => Part::None,
        }
    }

    /// The plain word for it.
    pub fn word(self) -> &'static str {
        match self {
            Part::None => "Joint",
            Part::Body => "Spine",
            Part::Arm => "Arm",
            Part::Leg => "Leg",
            Part::FrontLeg => "Front leg",
            Part::HindLeg => "Hind leg",
            Part::Wing => "Wing",
            Part::Tail => "Tail",
            Part::Bend => "Spine",
        }
    }

    /// Whether it is a limb with a root, a middle and an end (two bones that bend).
    pub fn is_limb(self) -> bool {
        matches!(self, Part::Arm | Part::Leg | Part::FrontLeg | Part::HindLeg | Part::Wing)
    }

    /// Whether the end of it is a foot that stays on the floor unless you grab it.
    pub fn is_leg(self) -> bool {
        matches!(self, Part::Leg | Part::FrontLeg | Part::HindLeg)
    }
}

/// Steps along the middle line.
pub const HIPS: u8 = 0;
pub const SPINE: u8 = 1;
pub const CHEST: u8 = 2;
pub const NECK: u8 = 3;
pub const HEAD: u8 = 4;
/// The side of the ribs and of the belly: bones held out sideways from the chest and the spine so that the flank of the body is skinned to the body, not to the arm that hangs close by.
pub const RIBS: u8 = 5;
pub const BELLY: u8 = 6;

/// What a joint is: its part, and its step along it (a limb's root, middle, end and tip are 0 to 3; the middle line goes `HIPS` to `HEAD`; a tail's joints are 0 up).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct Role {
    pub part: Part,
    pub step: u8,
}

impl Role {
    pub const NONE: Role = Role { part: Part::None, step: 0 };

    pub fn new(part: Part, step: u8) -> Role {
        Role { part, step }
    }

    pub fn code(self) -> u16 {
        if self.part == Part::None { 0 } else { self.part as u16 * 16 + self.step as u16 }
    }

    pub fn from_code(c: u16) -> Role {
        Role { part: Part::from_code(c / 16), step: (c % 16) as u8 }
    }

    /// What the joint is called in a file (and in Blender): `Arm.L`, `Elbow.R`, `Head`, `Tail 2`.
    pub fn name(self, side: i8) -> String {
        let suffix = match side {
            1 => ".L",
            -1 => ".R",
            _ => "",
        };
        let word = match (self.part, self.step) {
            (Part::Body, HIPS) => "Hips",
            (Part::Body, SPINE) => "Spine",
            (Part::Body, CHEST) => "Chest",
            (Part::Body, NECK) => "Neck",
            (Part::Body, HEAD) => "Head",
            (Part::Body, RIBS) => "Ribs",
            (Part::Body, BELLY) => "Belly",
            (Part::Arm, 0) => "Arm",
            (Part::Arm, 1) => "Elbow",
            (Part::Arm, 2) => "Hand",
            (Part::Arm, _) => "Fingers",
            (Part::Leg, 0) => "Leg",
            (Part::Leg, 1) => "Knee",
            (Part::Leg, 2) => "Foot",
            (Part::Leg, _) => "Toes",
            (Part::FrontLeg, 0) => "Front leg",
            (Part::FrontLeg, 1) => "Front elbow",
            (Part::FrontLeg, 2) => "Front paw",
            (Part::FrontLeg, _) => "Front toes",
            (Part::HindLeg, 0) => "Hind leg",
            (Part::HindLeg, 1) => "Hind knee",
            (Part::HindLeg, 2) => "Hind paw",
            (Part::HindLeg, _) => "Hind toes",
            (Part::Wing, 0) => "Wing",
            (Part::Wing, 1) => "Wing elbow",
            (Part::Wing, _) => "Wing tip",
            (Part::Tail, 0) => return "Tail".to_string(),
            (Part::Tail, n) => return format!("Tail {}", n + 1),
            (Part::Bend, 0) => return "Spine".to_string(),
            (Part::Bend, n) => return format!("Spine {}", n + 1),
            _ => return "Joint".to_string(),
        };
        format!("{word}{suffix}")
    }

    /// What the bone that ends at this joint is called in a file: the joint's own name is for the joint, and the bone between two of them is "Forearm".
    pub fn bone_name(self, side: i8) -> String {
        let suffix = match side {
            1 => ".L",
            -1 => ".R",
            _ => "",
        };
        let words: &[&str] = match self.part {
            Part::Arm => &["Shoulder", "Upper arm", "Forearm", "Hand"],
            Part::Leg => &["Hip", "Thigh", "Shin", "Foot"],
            Part::FrontLeg => &["Front shoulder", "Front upper leg", "Front lower leg", "Front paw"],
            Part::HindLeg => &["Hind hip", "Hind thigh", "Hind shin", "Hind paw"],
            Part::Wing => &["Wing shoulder", "Wing upper", "Wing tip"],
            _ => return self.name(side),
        };
        format!("{}{suffix}", words.get(self.step as usize).unwrap_or(&"Bone"))
    }

    /// The plain words a person would say for the part this joint is on: "Left arm", "Head", "Tail".
    pub fn plain(self, side: i8) -> String {
        let side = match side {
            1 => "Left ",
            -1 => "Right ",
            _ => "",
        };
        match (self.part, self.step) {
            (Part::Body, NECK) => "Neck".to_string(),
            (Part::Body, HEAD) => "Head".to_string(),
            (p, _) => {
                let w = p.word();
                if side.is_empty() { w.to_string() } else { format!("{side}{}", w.to_lowercase()) }
            }
        }
    }
}

// -- undoing a rig ---------------------------------------------------------------------------------------------------------------

/// What Rig it changes: the skeleton, the object it belongs to and the skin with the shape it fits. A step of the history holds the other side of it.
pub struct Snap {
    pub skel: Skeleton,
    pub owner: Option<u64>,
    pub skin: Option<(std::sync::Arc<crate::pose::Skin>, std::sync::Arc<Vec<Vec3>>)>,
}

/// A rig that was made or taken away, as a history step keeps it: the skeleton on the far side. Undo and redo swap it with the one in the window,
/// so one object serves both ways, as the xor of a stroke does.
pub struct Edit(pub std::sync::Mutex<Option<Snap>>);

impl Edit {
    pub fn new(other: Snap) -> Edit {
        Edit(std::sync::Mutex::new(Some(other)))
    }

    /// About what it weighs, for the history's budget (the skin is shared with the window, so it costs next to nothing here).
    pub fn bytes(&self) -> usize {
        self.0.lock().ok().and_then(|g| g.as_ref().map(|s| s.skel.joints.len() * 120 + 256)).unwrap_or(256)
    }
}

// -- looking at the clay ------------------------------------------------------------------------------------------------------------

/// A sample of the surface (a point on each of some thousands of triangles, with the face set each is in) and the box round the model: all
/// Rig it needs to read the shape from, so a 2.7 million triangle model costs what a 60 thousand one does.
pub struct Probe {
    pub pts: Vec<Vec3>,
    pub sets: Vec<u16>,
    pub min: Vec3,
    pub max: Vec3,
}

/// About how many triangles the probe looks at.
const PROBE: usize = 60_000;

impl Probe {
    pub fn of(mesh: &SculptMesh) -> Probe {
        let n = mesh.tris.len();
        let step = (n / PROBE).max(1);
        let mut pts = Vec::with_capacity(n / step + 1);
        let mut sets = Vec::with_capacity(n / step + 1);
        for t in (0..n).step_by(step) {
            let tri = mesh.tris[t];
            if tri[0] == tri[1] || !mesh.alive(tri[0] as usize) || mesh.hide.tri(t) {
                continue;
            }
            pts.push((mesh.pos[tri[0] as usize] + mesh.pos[tri[1] as usize] + mesh.pos[tri[2] as usize]) / 3.0);
            sets.push(mesh.sets.id(t));
        }
        let b = mesh.bounds();
        Probe { pts, sets, min: b.min, max: b.max }
    }

    pub fn height(&self) -> f32 {
        self.max.y - self.min.y
    }

    /// Where the lowest part of the model stands (its floor).
    pub fn ground(&self) -> f32 {
        self.min.y
    }

    /// Groups the sample points that are near one another in the ground plane (within `cell`, in 3 by 3 cells): each group's points.
    fn groups(&self, pts: &[Vec3], cell: f32) -> Vec<Vec<Vec3>> {
        use std::collections::HashMap;
        let key = |p: Vec3| ((p.x / cell).floor() as i32, (p.z / cell).floor() as i32);
        let mut cells: HashMap<(i32, i32), Vec<Vec3>> = HashMap::new();
        for &p in pts {
            cells.entry(key(p)).or_default().push(p);
        }
        let mut seen: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
        let mut out = Vec::new();
        let mut order: Vec<(i32, i32)> = cells.keys().copied().collect();
        order.sort_unstable();
        for start in order {
            if !seen.insert(start) {
                continue;
            }
            let mut stack = vec![start];
            let mut group = Vec::new();
            while let Some(c) = stack.pop() {
                group.extend_from_slice(&cells[&c]);
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        let n = (c.0 + dx, c.1 + dz);
                        if cells.contains_key(&n) && seen.insert(n) {
                            stack.push(n);
                        }
                    }
                }
            }
            out.push(group);
        }
        out
    }

    /// The feet: the separate patches the model stands on, most points first, as (middle of its floor, back, front).
    pub fn feet(&self) -> Vec<Foot> {
        let h = self.height();
        let low: Vec<Vec3> = self.pts.iter().copied().filter(|p| p.y < self.min.y + 0.045 * h).collect();
        if low.is_empty() {
            return Vec::new();
        }
        let wide = (self.max.x - self.min.x).max(self.max.z - self.min.z).max(1e-6);
        let mut groups = self.groups(&low, 0.02 * wide);
        groups.sort_by_key(|g| std::cmp::Reverse(g.len()));
        let keep = groups.first().map_or(0, |g| g.len()) / 8;
        groups
            .into_iter()
            .filter(|g| g.len() > keep.max(2))
            .map(|g| {
                let c = g.iter().fold(Vec3::ZERO, |a, p| a + *p) / g.len() as f32;
                let (mut zs, mut xs): (Vec<f32>, Vec<f32>) = (g.iter().map(|p| p.z).collect(), g.iter().map(|p| p.x).collect());
                zs.sort_by(f32::total_cmp);
                xs.sort_by(f32::total_cmp);
                let at = |v: &Vec<f32>, f: f32| v[((v.len() - 1) as f32 * f) as usize];
                Foot { at: Vec3::new(c.x, self.min.y, c.z), back: at(&zs, 0.02), front: at(&zs, 0.98), wide: at(&xs, 0.98) - at(&xs, 0.02) }
            })
            .collect()
    }
}

/// A patch the model stands on.
#[derive(Clone, Copy, Debug)]
pub struct Foot {
    pub at: Vec3,
    pub back: f32,
    pub front: f32,
    pub wide: f32,
}

impl Foot {
    pub fn length(&self) -> f32 {
        self.front - self.back
    }
}

/// What the model is, from the shape alone: two feet and tall is a person, two feet and not is a bird, four feet is a four-legged animal. Face sets
/// the starters come with (people have 7, animals 4, birds 5) decide when the shape can't: legs together on a model with two feet missing.
pub fn classify(probe: &Probe, mesh: &SculptMesh) -> Kind {
    let depth = (probe.max.z - probe.min.z).max(1e-6);
    let h = probe.height();
    // A snake lying on the floor, coiled or stretched out, touches it in patches that could be read as feet: a model much lower than it is
    // wide or long is asked whether it is a long body first. (A person, an animal or a bird stands at least half as tall.)
    let flat = h < 0.35 * depth.max(probe.max.x - probe.min.x);
    if flat && Centreline::of(mesh).is_some_and(|c| c.is_long()) {
        return Kind::Long;
    }
    let feet = probe.feet();
    let by_shape = match feet.len() {
        2 => {
            if h / depth > 1.6 {
                Kind::Human
            } else {
                Kind::Bird
            }
        }
        4 => Kind::FourLegged,
        _ => Kind::Other,
    };
    if by_shape != Kind::Other {
        return by_shape;
    }
    let (mut sets, mut any) = ([false; 8], false);
    for &s in probe.sets.iter().filter(|&&s| (1..8).contains(&s)) {
        sets[s as usize] = true;
        any = true;
    }
    let by_sets = if !any || !mesh.sets.any() {
        Kind::Other
    } else {
        match (sets[5] && sets[6], sets[3] && sets[4] && sets[5], probe.sets.iter().any(|&s| s == 5)) {
            (true, ..) => Kind::Human,
            (_, true, _) if depth > 0.8 * h => Kind::Bird,
            _ if sets[1] && sets[2] && sets[3] && sets[4] && depth > 0.8 * h => Kind::FourLegged,
            _ => Kind::Other,
        }
    };
    if by_sets == Kind::Other && !flat && Centreline::of(mesh).is_some_and(|c| c.is_long()) {
        return Kind::Long;
    }
    by_sets
}

// -- a long body's middle line -------------------------------------------------------------------------------------------------------

/// The line down the middle of a long body, however it curls: from one end of the clay to the other along the surface, the points cut into
/// rings by how far along they are, and the middle of each ring.
pub struct Centreline {
    /// The middle of each ring, from one end to the other.
    pub pts: Vec<Vec3>,
    /// How far each ring's points are from its middle, on average.
    pub radius: Vec<f32>,
    /// How many rings are round (no point more than twice the average from the middle), as a share of them.
    pub round: f32,
    /// How many rings are in one piece, as a share of them: a tube's each go once round it, where a hand's across the fingers or a dog's across
    /// the legs are in several.
    pub single: f32,
}

/// How many rings a centreline cuts the body into.
const RINGS: usize = 64;

/// How far every point joined to `from` is along the surface (by the mesh's edges), with `f32::INFINITY` for the rest.
fn walk(mesh: &SculptMesh, from: usize) -> Vec<f32> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let mut d = vec![f32::INFINITY; mesh.pos.len()];
    let mut heap = BinaryHeap::new();
    d[from] = 0.0;
    heap.push(Reverse((0u32, from as u32)));
    while let Some(Reverse((bits, v))) = heap.pop() {
        let dv = f32::from_bits(bits);
        if dv > d[v as usize] {
            continue;
        }
        let pv = mesh.pos[v as usize];
        for &n in mesh.adj.neighbours(v) {
            let nd = dv + (mesh.pos[n as usize] - pv).length();
            if nd < d[n as usize] {
                d[n as usize] = nd;
                heap.push(Reverse((nd.to_bits(), n)));
            }
        }
    }
    d
}

impl Centreline {
    /// The model's middle line, on its biggest piece (an eye or a spike that is a piece of its own is left out), or `None` for an empty model.
    pub fn of(mesh: &SculptMesh) -> Option<Centreline> {
        let n = mesh.pos.len();
        let alive: Vec<usize> = (0..n).filter(|&v| mesh.alive(v) && !mesh.adj.neighbours(v as u32).is_empty()).collect();
        if alive.len() < 8 {
            return None;
        }
        // The biggest piece: walk from a point, and from one the walk didn't reach until one covers most of the model.
        let mut best: Option<(usize, Vec<f32>)> = None;
        let mut seen = vec![false; n];
        for &v in &alive {
            if seen[v] {
                continue;
            }
            let d = walk(mesh, v);
            let reached = d.iter().filter(|x| x.is_finite()).count();
            for (k, x) in d.iter().enumerate() {
                seen[k] |= x.is_finite();
            }
            if best.as_ref().is_none_or(|(r, _)| reached > *r) {
                best = Some((reached, d));
            }
            if reached * 2 > alive.len() {
                break;
            }
        }
        let (_, d0) = best?;
        let far = |d: &[f32]| (0..n).filter(|&v| d[v].is_finite()).max_by(|&a, &b| d[a].total_cmp(&d[b]));
        let a = far(&d0)?;
        let da = walk(mesh, a);
        let b = far(&da)?;
        let len = da[b];
        if len <= 0.0 {
            return None;
        }
        let mut sum = vec![(Vec3::ZERO, 0u32); RINGS];
        let ring = |x: f32| ((x / len * RINGS as f32) as usize).min(RINGS - 1);
        for v in 0..n {
            if da[v].is_finite() {
                let s = &mut sum[ring(da[v])];
                s.0 += mesh.pos[v];
                s.1 += 1;
            }
        }
        let mid: Vec<Option<Vec3>> = sum.iter().map(|&(p, c)| (c > 0).then(|| p / c as f32)).collect();
        let mut spread = vec![(0.0f32, 0.0f32); RINGS];
        for v in 0..n {
            if da[v].is_finite() {
                let k = ring(da[v]);
                if let Some(m) = mid[k] {
                    let r = (mesh.pos[v] - m).length();
                    spread[k].0 += r;
                    spread[k].1 = spread[k].1.max(r);
                }
            }
        }
        // Each ring's pieces: points joined by an edge within the ring are one piece.
        let mut root: Vec<u32> = (0..n as u32).collect();
        fn find(root: &mut [u32], mut v: u32) -> u32 {
            while root[v as usize] != v {
                root[v as usize] = root[root[v as usize] as usize];
                v = root[v as usize];
            }
            v
        }
        for v in 0..n {
            if !da[v].is_finite() {
                continue;
            }
            for &w in mesh.adj.neighbours(v as u32) {
                if (w as usize) > v && ring(da[w as usize]) == ring(da[v]) {
                    let (a, b) = (find(&mut root, v as u32), find(&mut root, w));
                    root[a.max(b) as usize] = a.min(b);
                }
            }
        }
        let mut pieces = vec![0u32; RINGS];
        for v in 0..n {
            if da[v].is_finite() && find(&mut root, v as u32) == v as u32 {
                pieces[ring(da[v])] += 1;
            }
        }
        let (mut pts, mut radius, mut round, mut single) = (Vec::new(), Vec::new(), 0usize, 0usize);
        for k in 0..RINGS {
            let Some(m) = mid[k] else { continue };
            let avg = spread[k].0 / sum[k].1 as f32;
            pts.push(m);
            radius.push(avg);
            round += (spread[k].1 <= 2.0 * avg) as usize;
            single += (pieces[k] == 1) as usize;
        }
        let rings = pts.len().max(1) as f32;
        Some(Centreline { pts, radius, round: round as f32 / rings, single: single as f32 / rings })
    }

    /// How long the line is, end to end along it.
    pub fn length(&self) -> f32 {
        self.pts.windows(2).map(|w| (w[1] - w[0]).length()).sum()
    }

    /// How thick the body is through most of its length (twice the middle ring's radius, by size).
    pub fn thickness(&self) -> f32 {
        let mut r = self.radius.clone();
        r.sort_by(f32::total_cmp);
        2.0 * r.get(r.len() / 2).copied().unwrap_or(0.0)
    }

    /// Whether it is a long body: at least five times as long as it is thick, and round all along (one tube, not a hand's fingers side by side).
    pub fn is_long(&self) -> bool {
        let t = self.thickness();
        t > 0.0 && self.length() >= 5.0 * t && self.round >= 0.85 && self.single >= 0.9
    }

    /// The point `t` of the way along the line (0 one end, 1 the other).
    pub fn at(&self, t: f32) -> Vec3 {
        let total = self.length();
        let mut want = t.clamp(0.0, 1.0) * total;
        for w in self.pts.windows(2) {
            let l = (w[1] - w[0]).length();
            if want <= l && l > 0.0 {
                return w[0].lerp(w[1], want / l);
            }
            want -= l;
        }
        *self.pts.last().unwrap_or(&Vec3::ZERO)
    }
}

// -- placing the joints ------------------------------------------------------------------------------------------------------------

struct Build<'a> {
    s: Skeleton,
    mesh: &'a SculptMesh,
    eps: f32,
}

impl Build<'_> {
    /// Adds a joint (and its twin, away from the middle) with its role and its names.
    fn put(&mut self, role: Role, at: Vec3, parent: Option<usize>) -> Option<usize> {
        let j = self.s.add(at, parent, self.eps)?;
        let side = if self.s.joints[j].twin.is_some() { if at.x > 0.0 { 1 } else { -1 } } else { 0 };
        self.s.joints[j].role = role;
        self.s.joints[j].name = role.name(side);
        if let Some(t) = self.s.joints[j].twin {
            self.s.joints[t].role = role;
            self.s.joints[t].name = role.name(-side);
        }
        Some(j)
    }

    /// The middle of the clay at (`x`, `y`) seen from the front, or `z` when the ray misses.
    fn mid_z(&self, x: f32, y: f32, z: f32, far: f32) -> f32 {
        middle_under(self.mesh, Vec3::new(x, y, far), Vec3::NEG_Z).map_or(z, |p| p.z)
    }

    /// The middle of the clay at (`x`, `z`) seen from above, or `y` when the ray misses.
    fn mid_y(&self, x: f32, y: f32, z: f32, far: f32) -> f32 {
        middle_under(self.mesh, Vec3::new(x, far, z), Vec3::NEG_Y).map_or(y, |p| p.y)
    }

    /// A chain of limb joints (`root`, `mid`, `end`, `tip`) off `parent`, put with the part's roles. The left one is placed; mirror makes the right.
    fn limb(&mut self, part: Part, parent: usize, at: &[Vec3]) -> Option<usize> {
        let mut p = parent;
        let mut first = None;
        for (step, &pos) in at.iter().enumerate() {
            p = self.put(Role::new(part, step as u8), pos, Some(p))?;
            first.get_or_insert(p);
        }
        first
    }
}

fn finish(b: Build, kind: Kind) -> Skeleton {
    let mut s = b.s;
    s.kind = kind;
    s.selected = None;
    s
}

fn lerp(a: Vec3, b: Vec3, t: f32) -> Vec3 {
    a + (b - a) * t
}

/// Where the clay is narrowest across, between two heights: the neck of a person.
fn narrowest(probe: &Probe, lo: f32, hi: f32, across: f32) -> f32 {
    let (mut best, mut at) = (f32::MAX, (lo + hi) * 0.5);
    let steps = 40;
    for k in 0..steps {
        let y0 = lo + (hi - lo) * k as f32 / steps as f32;
        let y1 = y0 + (hi - lo) / steps as f32;
        let (mut a, mut z, mut n) = (f32::MAX, f32::MAX, 0);
        let (mut b, mut zz) = (f32::MIN, f32::MIN);
        for p in probe.pts.iter().filter(|p| p.y >= y0 && p.y < y1 && p.x.abs() < across) {
            a = a.min(p.x);
            b = b.max(p.x);
            z = z.min(p.z);
            zz = zz.max(p.z);
            n += 1;
        }
        if n < 4 {
            continue;
        }
        // Width times depth: the neck is the thinnest ring of clay, not only the slimmest from the front.
        let size = (b - a) * (zz - z).max(1e-4);
        if size < best {
            best = size;
            at = (y0 + y1) * 0.5;
        }
    }
    at
}

/// The height the legs meet, from the ground: the first slice up from the feet where there is clay across the middle.
fn crotch(probe: &Probe, lo: f32, hi: f32) -> f32 {
    let h = probe.height();
    let band = 0.012 * h;
    let mut y = lo;
    while y < hi {
        let mut xs: Vec<f32> = probe.pts.iter().filter(|p| p.y >= y && p.y < y + band && p.x.abs() < 0.1 * h).map(|p| p.x).collect();
        xs.sort_by(f32::total_cmp);
        let gap = xs.windows(2).map(|w| w[1] - w[0]).fold(0.0f32, f32::max);
        if xs.len() > 6 && gap < 0.012 * h && xs.first().is_some_and(|&a| a < -0.01 * h) && xs.last().is_some_and(|&b| b > 0.01 * h) {
            return y;
        }
        y += band;
    }
    hi
}

/// The end of an arm: the points furthest out on the side (`side` +1 left, -1 right), averaged, taken across both sides so the two match.
fn hand_tip(probe: &Probe) -> Vec3 {
    let h = probe.height();
    let mut tips = [Vec3::ZERO; 2];
    for (k, s) in [1.0f32, -1.0].into_iter().enumerate() {
        let out = probe.pts.iter().map(|p| p.x * s).fold(0.0f32, f32::max);
        let near: Vec<&Vec3> = probe.pts.iter().filter(|p| p.x * s > out - 0.025 * h).collect();
        let c = near.iter().fold(Vec3::ZERO, |a, p| a + **p) / near.len().max(1) as f32;
        tips[k] = Vec3::new(c.x * s, c.y, c.z);
    }
    (tips[0] + tips[1]) * 0.5
}

/// The two bones out to the side of a person's body, at the chest and at the belly, held with the spine: the flank of the body follows them, so a raised arm
/// takes only its own clay with it (the arm hangs close to the ribs, and the nearest bone to them would be the arm's).
fn body_sides(b: &mut Build, chest: usize, spine: usize, shoulder_x: f32, chest_y: f32, spine_y: f32, z_at: &dyn Fn(&Build, f32, f32) -> f32) -> Option<()> {
    let half = shoulder_x * 0.78;
    let (x1, x2) = (half, half * 0.9);
    let z1 = z_at(b, x1, chest_y);
    let z2 = z_at(b, x2, spine_y);
    b.put(Role::new(Part::Body, RIBS), Vec3::new(x1, chest_y, z1), Some(chest))?;
    b.put(Role::new(Part::Body, BELLY), Vec3::new(x2, spine_y, z2), Some(spine))?;
    Some(())
}

/// A person: hips, spine, chest, neck and head up the middle, an arm and a leg off the left (mirror makes the right).
fn place_human(mesh: &SculptMesh, probe: &Probe) -> Option<Skeleton> {
    let feet = probe.feet();
    if feet.len() != 2 {
        return None;
    }
    let foot = Foot { at: (feet[0].at.abs() + feet[1].at.abs()) * 0.5, back: (feet[0].back + feet[1].back) * 0.5, front: (feet[0].front + feet[1].front) * 0.5, wide: feet[0].wide };
    let (ground, h, top) = (probe.ground(), probe.height(), probe.max.y);
    let tip = hand_tip(probe);
    let neck_y = narrowest(probe, ground + 0.76 * h, ground + 0.95 * h, 0.12 * h);
    let head_y = (neck_y + top) * 0.5;
    let hips_y = crotch(probe, ground + 0.30 * h, ground + 0.62 * h) + 0.03 * h;
    let mut b = Build { s: Skeleton::default(), mesh, eps: probe.max.x.max(1e-6) * 0.01 };
    let far = ground + h * 5.0 + probe.max.z.abs() + 1.0;
    let far_z = probe.max.z + h * 4.0;
    let _ = far;
    let z_at = |b: &Build, x: f32, y: f32| b.mid_z(x, y, 0.0, far_z);
    let hips = b.put(Role::new(Part::Body, HIPS), Vec3::new(0.0, hips_y, z_at(&b, 0.0, hips_y)), None)?;
    let neck_at = Vec3::new(0.0, neck_y, z_at(&b, 0.0, neck_y));
    let spine_p = lerp(Vec3::new(0.0, hips_y, 0.0), neck_at, 0.35);
    let chest_p = lerp(Vec3::new(0.0, hips_y, 0.0), neck_at, 0.68);
    let spine = b.put(Role::new(Part::Body, SPINE), Vec3::new(0.0, spine_p.y, z_at(&b, 0.0, spine_p.y)), Some(hips))?;
    let chest = b.put(Role::new(Part::Body, CHEST), Vec3::new(0.0, chest_p.y, z_at(&b, 0.0, chest_p.y)), Some(spine))?;
    let neck = b.put(Role::new(Part::Body, NECK), neck_at, Some(chest))?;
    b.put(Role::new(Part::Body, HEAD), Vec3::new(0.0, head_y, z_at(&b, 0.0, head_y)), Some(neck))?;
    // An arm: shoulder just under the neck, out to the hand's tip, the wrist a little in from it.
    let shoulder_y = neck_y - 0.045 * h;
    let shoulder_x = 0.46 * tip.x;
    body_sides(&mut b, chest, spine, shoulder_x, chest_p.y, spine_p.y, &z_at)?;
    let shoulder = Vec3::new(shoulder_x, shoulder_y, z_at(&b, shoulder_x, shoulder_y));
    let wrist = lerp(tip, shoulder, 0.16);
    let elbow = lerp(shoulder, wrist, 0.5);
    let elbow = Vec3::new(elbow.x, elbow.y, z_at(&b, elbow.x, elbow.y));
    let wrist = Vec3::new(wrist.x, wrist.y, z_at(&b, wrist.x, wrist.y));
    let finger = lerp(tip, wrist, 0.12);
    b.limb(Part::Arm, chest, &[shoulder, elbow, wrist, finger])?;
    // A leg: hip under the pelvis, down to the ankle at the back of the foot, toes at its front.
    let hip_x = 0.4 * foot.at.x;
    let hip_y = hips_y - 0.03 * h;
    let hip = Vec3::new(hip_x, hip_y, z_at(&b, hip_x, hip_y));
    let ankle = Vec3::new(foot.at.x * 0.88, ground + 0.065 * h, foot.back + 0.3 * foot.length());
    let knee = lerp(hip, ankle, 0.5);
    let knee = Vec3::new(knee.x, knee.y, z_at(&b, knee.x, knee.y));
    let toes = Vec3::new(foot.at.x, ground + 0.025 * h, foot.front - 0.14 * foot.length());
    b.limb(Part::Leg, hips, &[hip, knee, ankle, toes])?;
    Some(finish(b, Kind::Human))
}

/// The centre of a ball of the sample's points, when it holds enough to say (`near` is the radius).
fn centre_near(probe: &Probe, at: Vec3, near: f32) -> Option<Vec3> {
    let (mut sum, mut n) = (Vec3::ZERO, 0);
    for p in probe.pts.iter().filter(|p| p.distance_squared(at) < near * near) {
        sum += *p;
        n += 1;
    }
    (n >= 10).then(|| sum / n as f32)
}

/// A tail: the furthest the clay reaches behind the hips and above the legs (a husky's curls up over its back, a cat's hangs), and three joints
/// along the way from the hips to there, each pulled to the middle of the tail where it passes through.
fn put_tail(b: &mut Build, probe: &Probe, hips: usize, hips_z: f32, low: f32, joints: usize) -> Option<()> {
    let length = probe.max.z - probe.min.z;
    let from = b.s.joints[hips].pos;
    let tip = probe.pts.iter().copied().filter(|p| p.z < hips_z - 0.02 * length && p.y > low).max_by(|a, c| a.distance_squared(from).total_cmp(&c.distance_squared(from)));
    let Some(tip) = tip.filter(|t| t.distance(from) > 0.1 * length) else { return Some(()) };
    let mut p = hips;
    for k in 0..joints {
        let t = 0.4 + 0.5 * k as f32 / (joints.max(2) - 1) as f32;
        let at = lerp(from, tip, t);
        let at = centre_near(probe, at, 0.06 * length).map_or(at, |c| Vec3::new(0.0, c.y, c.z));
        p = b.put(Role::new(Part::Tail, k as u8), Vec3::new(0.0, at.y, at.z), Some(p))?;
    }
    Some(())
}

/// A four-legged animal: hips, spine, chest, neck and head along its length, a tail, and a leg off each corner. It stands on four feet (a husky), or
/// sits with its feet together in one patch (a statue of a seated cat), in which case the legs are put where a sitting animal has them.
fn place_four_legged(mesh: &SculptMesh, probe: &Probe) -> Option<Skeleton> {
    let feet = probe.feet();
    if feet.is_empty() {
        return None;
    }
    let (ground, top) = (probe.ground(), probe.max.y);
    let (zmin, zmax) = (probe.min.z, probe.max.z);
    let length = zmax - zmin;
    let sitting = feet.len() != 4;
    let (hind_z, front_z, hind_x, front_x);
    let bh;
    if !sitting {
        // Front feet are the two furthest forward.
        let mut by_z = feet.clone();
        by_z.sort_by(|a, b| a.at.z.total_cmp(&b.at.z));
        let (hind, front) = (&by_z[..2], &by_z[2..]);
        let avg = |f: &[Foot], g: fn(&Foot) -> f32| (g(&f[0]) + g(&f[1])) * 0.5;
        (hind_z, front_z) = (avg(hind, |f| f.at.z), avg(front, |f| f.at.z));
        (hind_x, front_x) = (avg(hind, |f| f.at.x.abs()), avg(front, |f| f.at.x.abs()));
        // How high the body stands: its back over the front legs, not the tail curled over it or the head held up.
        let over = probe.pts.iter().filter(|p| p.z > front_z - 0.12 * length && p.z < front_z + 0.02 * length).map(|p| p.y).fold(ground, f32::max);
        bh = (over - ground).clamp(0.2 * probe.height(), probe.height());
    } else {
        // One base (or two, or three, where the paws and the haunches stand apart): the feet are folded under it.
        let (back, front) = (feet.iter().map(|f| f.back).fold(f32::MAX, f32::min), feet.iter().map(|f| f.front).fold(f32::MIN, f32::max));
        let wide = feet.iter().map(|f| f.wide).fold(0.0, f32::max).max((probe.max.x - probe.min.x) * 0.5);
        (hind_z, front_z) = (back + 0.3 * (front - back), front - 0.2 * (front - back));
        (hind_x, front_x) = (0.36 * wide, 0.3 * wide);
        bh = probe.height();
    }
    let mut b = Build { s: Skeleton::default(), mesh, eps: probe.max.x.max(1e-6) * 0.01 };
    let far_y = top + probe.height() * 4.0;
    // The head is the forward end above the belly.
    let belly = ground + 0.45 * bh;
    let head_pts: Vec<Vec3> = probe.pts.iter().copied().filter(|p| p.z > zmax - 0.2 * length && p.y > belly).collect();
    let head_c = head_pts.iter().fold(Vec3::ZERO, |a, p| a + *p) / head_pts.len().max(1) as f32;
    let (hips, chest);
    if !sitting {
        let body_y = |b: &Build, z: f32| b.mid_y(0.0, ground + 0.7 * bh, z, far_y);
        let hips_z = hind_z - 0.02 * length;
        let chest_z = front_z - 0.04 * length;
        let neck_z = chest_z + (head_c.z - chest_z) * 0.5;
        hips = b.put(Role::new(Part::Body, HIPS), Vec3::new(0.0, body_y(&b, hips_z), hips_z), None)?;
        let spine_z = (hips_z + chest_z) * 0.5;
        let spine = b.put(Role::new(Part::Body, SPINE), Vec3::new(0.0, body_y(&b, spine_z), spine_z), Some(hips))?;
        chest = b.put(Role::new(Part::Body, CHEST), Vec3::new(0.0, body_y(&b, chest_z), chest_z), Some(spine))?;
        let chest_p = b.s.joints[chest].pos;
        let neck_p = lerp(chest_p, head_c, 0.45);
        let neck = b.put(Role::new(Part::Body, NECK), Vec3::new(0.0, neck_p.y.max(body_y(&b, neck_z)), neck_z), Some(chest))?;
        b.put(Role::new(Part::Body, HEAD), Vec3::new(0.0, head_c.y, head_c.z), Some(neck))?;
        put_tail(&mut b, probe, hips, hips_z, ground + 0.3 * bh, 3)?;
    } else {
        // Sat up: the spine rises from the haunches to the head.
        let at = |up: f32, along: f32| Vec3::new(0.0, ground + up * bh, lerp(Vec3::new(0.0, 0.0, hind_z), Vec3::new(0.0, 0.0, head_c.z), along).z);
        hips = b.put(Role::new(Part::Body, HIPS), at(0.2, 0.0), None)?;
        let spine = b.put(Role::new(Part::Body, SPINE), at(0.38, 0.25), Some(hips))?;
        chest = b.put(Role::new(Part::Body, CHEST), at(0.56, 0.5), Some(spine))?;
        let neck_p = lerp(b.s.joints[chest].pos, head_c, 0.5);
        let neck = b.put(Role::new(Part::Body, NECK), Vec3::new(0.0, neck_p.y, neck_p.z), Some(chest))?;
        b.put(Role::new(Part::Body, HEAD), Vec3::new(0.0, head_c.y, head_c.z), Some(neck))?;
        // Its tail lies on the floor behind it (a statue of a seated cat has only the end of its back there): one short joint.
        b.put(Role::new(Part::Tail, 0), Vec3::new(0.0, ground + 0.12 * bh, zmin + 0.08 * length), Some(hips))?;
    }
    // Each leg: root up in the body at the shoulder or the hip, middle at the elbow or the knee, end near the paw, tip at its toes.
    let (front_root, hind_root) = if sitting { (0.6, 0.3) } else { (0.72, 0.68) };
    let (front_mid, hind_mid) = if sitting { (0.32, 0.16) } else { (0.42, 0.4) };
    let (shoulder_z, hip_z) = if sitting { (front_z, hind_z) } else { (front_z - 0.05 * length, hind_z + 0.01 * length) };
    for (part, foot_x, foot_z, root_z, root_up, mid_up, parent) in [(Part::FrontLeg, front_x, front_z, shoulder_z, front_root, front_mid, chest), (Part::HindLeg, hind_x, hind_z, hip_z, hind_root, hind_mid, hips)] {
        let root = Vec3::new(foot_x, ground + root_up * bh, root_z);
        let end = Vec3::new(foot_x, ground + 0.07 * bh, foot_z);
        let mid = Vec3::new(foot_x, ground + mid_up * bh, lerp(root, end, 0.5).z);
        let toes = Vec3::new(foot_x, ground + 0.025 * bh, foot_z + 0.025 * length);
        b.limb(part, parent, &[root, mid, end, toes])?;
    }
    Some(finish(b, Kind::FourLegged))
}

/// Whether a bird has a neck: the thinnest ring of its clay between the body and the top of the head, against the fullest part of its body. A plump
/// round bird has none (its head is its body's top), a long-necked one is a good deal thinner there.
fn neck_ratio(probe: &Probe) -> f32 {
    let h = probe.height().max(1e-6);
    let ring = |lo: f32, hi: f32| -> Option<f32> {
        let (mut a, mut b, mut z0, mut z1, mut n) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN, 0);
        for p in probe.pts.iter().filter(|p| p.y >= lo && p.y < hi) {
            a = a.min(p.x);
            b = b.max(p.x);
            z0 = z0.min(p.z);
            z1 = z1.max(p.z);
            n += 1;
        }
        (n >= 4).then(|| (b - a) * (z1 - z0).max(1e-6))
    };
    let slice = |y: f32| ring(probe.min.y + y * h, probe.min.y + (y + 0.04) * h);
    let (mut full, mut thin) = (0.0f32, f32::MAX);
    for k in 0..24 {
        let y = 0.1 + 0.9 * k as f32 / 24.0;
        let Some(size) = slice(y) else { continue };
        if y < 0.55 {
            full = full.max(size);
        } else if y < 0.8 {
            thin = thin.min(size);
        }
    }
    if full <= 0.0 || thin == f32::MAX { 1.0 } else { thin / full }
}

/// A bird: hips, spine, chest, neck (when it has one) and head, a short tail, two legs and two wings, folded along the body.
fn place_bird(mesh: &SculptMesh, probe: &Probe) -> Option<Skeleton> {
    let feet = probe.feet();
    if feet.len() != 2 {
        return None;
    }
    let (ground, h, top) = (probe.ground(), probe.height(), probe.max.y);
    let (zmin, zmax) = (probe.min.z, probe.max.z);
    let length = zmax - zmin;
    let width = probe.max.x.max(1e-6);
    let mut b = Build { s: Skeleton::default(), mesh, eps: width * 0.01 };
    let far_y = top + h * 4.0;
    // The head is the high part at the front.
    let head_pts: Vec<Vec3> = probe.pts.iter().copied().filter(|p| p.y > top - 0.3 * h && p.z > zmin + 0.45 * length).collect();
    let head_c = head_pts.iter().fold(Vec3::ZERO, |a, p| a + *p) / head_pts.len().max(1) as f32;
    let body_y = |b: &Build, z: f32| b.mid_y(0.0, ground + 0.6 * h, z, far_y);
    let (hips_z, chest_z) = (zmin + 0.42 * length, zmin + 0.68 * length);
    let hips = b.put(Role::new(Part::Body, HIPS), Vec3::new(0.0, body_y(&b, hips_z), hips_z), None)?;
    let spine_z = (hips_z + chest_z) * 0.5;
    let spine = b.put(Role::new(Part::Body, SPINE), Vec3::new(0.0, body_y(&b, spine_z), spine_z), Some(hips))?;
    let chest = b.put(Role::new(Part::Body, CHEST), Vec3::new(0.0, body_y(&b, chest_z), chest_z), Some(spine))?;
    let chest_p = b.s.joints[chest].pos;
    let head_p = Vec3::new(0.0, head_c.y, head_c.z);
    // No neck on a round bird: the head turns on the chest.
    let up = if neck_ratio(probe) < 0.45 {
        b.put(Role::new(Part::Body, NECK), lerp(chest_p, head_p, 0.5), Some(chest))?
    } else {
        chest
    };
    b.put(Role::new(Part::Body, HEAD), head_p, Some(up))?;
    // The tail: two joints back from the hips.
    let tail_pts: Vec<Vec3> = probe.pts.iter().copied().filter(|p| p.z < hips_z - 0.03 * length && p.x.abs() < 0.5 * width).collect();
    if tail_pts.len() > 12 {
        let mut p = hips;
        for k in 0..2 {
            let (hi, lo) = (hips_z - 0.03 * length, zmin);
            let (z0, z1) = (hi - (hi - lo) * (k as f32 + 1.0) / 2.0, hi - (hi - lo) * k as f32 / 2.0);
            let bin: Vec<&Vec3> = tail_pts.iter().filter(|q| q.z >= z0 && q.z <= z1).collect();
            if bin.is_empty() {
                break;
            }
            let c = bin.iter().fold(Vec3::ZERO, |a, q| a + **q) / bin.len() as f32;
            p = b.put(Role::new(Part::Tail, k), Vec3::new(0.0, c.y, c.z), Some(p))?;
        }
    }
    // Wings: the bump out at each side is the wing. Its root is at the front and top of it, the tip at the back and the bottom.
    let side: Vec<Vec3> = probe.pts.iter().copied().filter(|p| p.x > 0.8 * width).collect();
    let (wing_root, wing_tip) = if side.len() >= 20 {
        let pick = |f: fn(&Vec3) -> f32, q: f32| {
            let mut v: Vec<f32> = side.iter().map(f).collect();
            v.sort_by(f32::total_cmp);
            v[((v.len() - 1) as f32 * q) as usize]
        };
        let x = width * 0.85;
        let (z_front, z_back) = (pick(|p| p.z, 0.95), pick(|p| p.z, 0.05));
        let (y_top, y_low) = (pick(|p| p.y, 0.9), pick(|p| p.y, 0.1));
        (Vec3::new(x, lerp_f(y_top, y_low, 0.3), z_front), Vec3::new(x, lerp_f(y_top, y_low, 0.75), z_back))
    } else {
        (Vec3::new(width * 0.8, chest_p.y + 0.02 * h, chest_z), Vec3::new(width * 0.8, chest_p.y - 0.05 * h, zmin + 0.1 * length))
    };
    b.limb(Part::Wing, chest, &[wing_root, lerp(wing_root, wing_tip, 0.5), wing_tip])?;
    // Legs: down from under the body to the feet.
    let foot = Foot { at: (feet[0].at.abs() + feet[1].at.abs()) * 0.5, back: (feet[0].back + feet[1].back) * 0.5, front: (feet[0].front + feet[1].front) * 0.5, wide: feet[0].wide };
    let root = Vec3::new(foot.at.x, ground + 0.5 * h, foot.at.z);
    let end = Vec3::new(foot.at.x, ground + 0.08 * h, foot.at.z);
    let toes = Vec3::new(foot.at.x, ground + 0.025 * h, foot.front - 0.1 * foot.length());
    b.limb(Part::Leg, hips, &[root, lerp(root, end, 0.5), end, toes])?;
    Some(finish(b, Kind::Bird))
}

fn lerp_f(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// A bendy shape: a spine of five joints along the longest way through the clay, from its low end (the root) to its high end.
pub fn place_bendy(mesh: &SculptMesh, probe: &Probe) -> Skeleton {
    let ext = probe.max - probe.min;
    let axis = if ext.y >= ext.x && ext.y >= ext.z { 1 } else if ext.z >= ext.x { 2 } else { 0 };
    let (lo, hi) = (probe.min[axis], probe.max[axis]);
    let at = |t: f32| -> Vec3 {
        let c = lo + (hi - lo) * t;
        let band = (hi - lo) * 0.12;
        let near: Vec<&Vec3> = probe.pts.iter().filter(|p| (p[axis] - c).abs() < band).collect();
        let mut m = near.iter().fold(Vec3::ZERO, |a, p| a + **p) / near.len().max(1) as f32;
        m[axis] = c;
        m
    };
    let mut sk = Skeleton::default();
    sk.mirror = false;
    let mut b = Build { s: sk, mesh, eps: 0.0 };
    let mut parent = None;
    for k in 0..5u8 {
        parent = b.put(Role::new(Part::Bend, k), at(0.08 + 0.84 * k as f32 / 4.0), parent).or(parent);
    }
    b.s.mirror = true;
    finish(b, Kind::Other)
}

/// A long body's joints: a chain down the middle of it from its thinner end (the tail) to its thicker one (the head), one about every one and a
/// half thicknesses, so a drag anywhere along it curls the body up to there.
pub fn place_long(mesh: &SculptMesh) -> Option<Skeleton> {
    let mut c = Centreline::of(mesh)?;
    let ends = (c.radius.len() / 6).max(1);
    let (tail, head): (f32, f32) = (c.radius[..ends].iter().sum(), c.radius[c.radius.len() - ends..].iter().sum());
    if tail > head {
        c.pts.reverse();
        c.radius.reverse();
    }
    let count = (c.length() / (1.5 * c.thickness().max(1e-6))).round().clamp(6.0, 16.0) as usize;
    // The end joints half a thickness in from the tips, where the body is still round about them.
    let inset = (0.5 * c.thickness() / c.length().max(1e-6)).min(0.1);
    let mut sk = Skeleton::default();
    sk.mirror = false;
    let mut b = Build { s: sk, mesh, eps: 0.0 };
    let mut parent = None;
    for k in 0..count {
        parent = Some(b.put(Role::new(Part::Bend, k as u8), c.at(inset + (1.0 - 2.0 * inset) * k as f32 / (count - 1) as f32), parent)?);
    }
    Some(finish(b, Kind::Long))
}

/// Joints for a model of this kind, or `None` when its shape doesn't have what the kind needs (feet that can't be found).
pub fn place(mesh: &SculptMesh, probe: &Probe, kind: Kind) -> Option<Skeleton> {
    match kind {
        Kind::Human => place_human(mesh, probe),
        Kind::FourLegged => place_four_legged(mesh, probe),
        Kind::Bird => place_bird(mesh, probe),
        Kind::Other => Some(place_bendy(mesh, probe)),
        Kind::Long => place_long(mesh),
        Kind::None => None,
    }
}

/// A person from three clicks: the middle of the head, the middle of a hand and the middle of a foot (on the left, +X). The rest is placed from the
/// proportions of a person between them: the guided way, for a shape Rig it couldn't read.
pub fn place_from_clicks(mesh: &SculptMesh, head: Vec3, hand: Vec3, foot: Vec3) -> Option<Skeleton> {
    let probe = Probe::of(mesh);
    let (ground, top) = (probe.ground().min(foot.y), probe.max.y.max(head.y));
    let h = (top - ground).max(1e-6);
    let side = if hand.x < 0.0 { -1.0 } else { 1.0 };
    let hand = Vec3::new(hand.x * side, hand.y, hand.z);
    let foot = Vec3::new(foot.x.abs(), foot.y, foot.z);
    let head_y = head.y;
    let neck_y = head_y - 0.07 * h;
    let hips_y = ground + 0.52 * h;
    let mut b = Build { s: Skeleton::default(), mesh, eps: probe.max.x.max(1e-6) * 0.01 };
    let far_z = probe.max.z + h * 4.0;
    let z_at = |b: &Build, x: f32, y: f32, dz: f32| b.mid_z(x, y, dz, far_z);
    let hips = b.put(Role::new(Part::Body, HIPS), Vec3::new(0.0, hips_y, z_at(&b, 0.0, hips_y, head.z)), None)?;
    let neck_p = Vec3::new(0.0, neck_y, z_at(&b, 0.0, neck_y, head.z));
    let spine_y = hips_y + (neck_y - hips_y) * 0.35;
    let chest_y = hips_y + (neck_y - hips_y) * 0.68;
    let spine = b.put(Role::new(Part::Body, SPINE), Vec3::new(0.0, spine_y, z_at(&b, 0.0, spine_y, head.z)), Some(hips))?;
    let chest = b.put(Role::new(Part::Body, CHEST), Vec3::new(0.0, chest_y, z_at(&b, 0.0, chest_y, head.z)), Some(spine))?;
    let neck = b.put(Role::new(Part::Body, NECK), neck_p, Some(chest))?;
    b.put(Role::new(Part::Body, HEAD), Vec3::new(0.0, head_y, head.z), Some(neck))?;
    let shoulder_y = neck_y - 0.045 * h;
    let shoulder_x = (hand.x * 0.46).max(0.05 * h);
    body_sides(&mut b, chest, spine, shoulder_x, chest_y, spine_y, &|b: &Build, x: f32, y: f32| z_at(b, x, y, head.z))?;
    let shoulder = Vec3::new(shoulder_x, shoulder_y, z_at(&b, shoulder_x, shoulder_y, head.z));
    let wrist = lerp(hand, shoulder, 0.1);
    let elbow = lerp(shoulder, wrist, 0.5);
    let elbow = Vec3::new(elbow.x, elbow.y, z_at(&b, elbow.x, elbow.y, head.z));
    b.limb(Part::Arm, chest, &[shoulder, elbow, wrist, lerp(hand, wrist, 0.1)])?;
    let hip_x = (foot.x * 0.45).max(0.03 * h);
    let hip_y = hips_y - 0.03 * h;
    let hip = Vec3::new(hip_x, hip_y, z_at(&b, hip_x, hip_y, head.z));
    let ankle = Vec3::new(foot.x * 0.9, ground + 0.065 * h, foot.z - 0.03 * h);
    let knee = lerp(hip, ankle, 0.5);
    let knee = Vec3::new(knee.x, knee.y, z_at(&b, knee.x, knee.y, head.z));
    let toes = Vec3::new(foot.x, ground + 0.025 * h, foot.z + 0.07 * h);
    b.limb(Part::Leg, hips, &[hip, knee, ankle, toes])?;
    Some(finish(b, Kind::Human))
}

// -- reading a rig back -------------------------------------------------------------------------------------------------------------

/// A limb of a rig: its joints from root to end (and tip, when it has one), and which side it is on.
#[derive(Clone, Debug, PartialEq)]
pub struct Limb {
    pub part: Part,
    /// +1 for the left (+X), -1 for the right, 0 for one on the middle.
    pub side: i8,
    pub joints: Vec<usize>,
}

impl Limb {
    pub fn root(&self) -> usize {
        self.joints[0]
    }

    pub fn mid(&self) -> usize {
        self.joints[1]
    }

    /// The joint the limb's end is grabbed by: the wrist, the ankle.
    pub fn end(&self) -> usize {
        self.joints[2]
    }

    pub fn tip(&self) -> Option<usize> {
        self.joints.get(3).copied()
    }

    /// What a person would call it: "Left arm".
    pub fn plain(&self) -> String {
        Role::new(self.part, 0).plain(self.side)
    }
}

/// A rig's parts, found by the roles Rig it gave the joints.
#[derive(Clone, Debug, Default)]
pub struct Structure {
    pub kind: Kind,
    pub limbs: Vec<Limb>,
    /// The middle line, hips to head, by step (a joint missing is `usize::MAX`).
    pub body: [usize; 5],
    /// The tail's joints from the first one out, when there is one; for a bendy shape, its whole spine from the root.
    pub tail: Vec<usize>,
}

pub const NONE: usize = usize::MAX;

impl Structure {
    pub fn of(s: &Skeleton) -> Structure {
        let mut st = Structure { kind: s.kind, body: [NONE; 5], ..Structure::default() };
        let side_of = |j: usize| if s.joints[j].rest.x > 1e-6 { 1 } else if s.joints[j].rest.x < -1e-6 { -1 } else { 0 };
        for (j, jt) in s.joints.iter().enumerate() {
            let Role { part, step } = jt.role;
            match part {
                Part::Body if (step as usize) < 5 => st.body[step as usize] = j,
                Part::Tail | Part::Bend => st.tail.push(j),
                p if p.is_limb() => {
                    let side = side_of(j);
                    if step == 0 {
                        st.limbs.push(Limb { part: p, side, joints: vec![j] });
                    } else if let Some(l) = st.limbs.iter_mut().find(|l| l.part == p && l.side == side && l.joints.len() == step as usize) {
                        l.joints.push(j);
                    }
                }
                _ => {}
            }
        }
        st.limbs.retain(|l| l.joints.len() >= 3);
        // From the root out, however the joints are numbered (a bone split by hand adds its joint at the end).
        let depth = |j: usize| (0..s.joints.len()).filter(|&k| s.below(j, k)).count();
        st.tail.sort_by_key(|&j| depth(j));
        st
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn limb(&self, part: Part, side: i8) -> Option<&Limb> {
        self.limbs.iter().find(|l| l.part == part && l.side == side)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.limbs.is_empty() && self.body[0] == NONE && self.tail.is_empty()
    }

    /// The joint on the middle line at `step`, when the rig has it.
    pub fn at(&self, step: u8) -> Option<usize> {
        self.body.get(step as usize).copied().filter(|&j| j != NONE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::starters::{self, Figure};

    fn rig_of(f: Figure) -> (SculptMesh, Skeleton) {
        let m = starters::build(f);
        let probe = Probe::of(&m);
        let kind = classify(&probe, &m);
        let s = place(&m, &probe, kind).unwrap_or_else(|| panic!("{} wasn't placed as {kind:?}", f.name()));
        (m, s)
    }

    #[test]
    fn roles_survive_a_save_and_names_read_plainly() {
        let r = Role::new(Part::Leg, 2);
        assert_eq!(Role::from_code(r.code()), r);
        assert_eq!(Role::from_code(0), Role::NONE);
        assert_eq!(r.name(1), "Foot.L");
        assert_eq!(Role::new(Part::Arm, 0).plain(-1), "Right arm");
        assert_eq!(Role::new(Part::Body, HEAD).plain(0), "Head");
        assert_eq!(Role::new(Part::Tail, 2).name(0), "Tail 3");
        assert_eq!(Kind::from_code(Kind::Bird.code()), Kind::Bird);
    }

    #[test]
    fn every_starter_is_read_as_what_it_is() {
        for (f, kind) in [
            (Figure::Male, Kind::Human),
            (Figure::Female, Kind::Human),
            (Figure::MaleStylised, Kind::Human),
            (Figure::FemaleStylised, Kind::Human),
            (Figure::Child, Kind::Human),
            (Figure::Dog, Kind::FourLegged),
            (Figure::Cat, Kind::FourLegged),
            (Figure::Bird, Kind::Bird),
        ] {
            let m = starters::build(f);
            let probe = Probe::of(&m);
            assert_eq!(classify(&probe, &m), kind, "{}", f.name());
        }
    }

    /// A closed tube of radius `r` along the curve `c` (0 to 1), capped at both ends.
    fn tube(c: &dyn Fn(f32) -> Vec3, r: f32) -> SculptMesh {
        let (along, around) = (240usize, 16usize);
        let mut pos = Vec::new();
        let mut tris = Vec::new();
        for i in 0..=along {
            let t = i as f32 / along as f32;
            let p = c(t);
            let d = (c((t + 1e-3).min(1.0)) - c((t - 1e-3).max(0.0))).normalize();
            let a = d.any_orthonormal_vector();
            let b = d.cross(a);
            for k in 0..around {
                let th = k as f32 / around as f32 * std::f32::consts::TAU;
                pos.push(p + (a * th.cos() + b * th.sin()) * r);
            }
        }
        let ring = |i: usize, k: usize| (i * around + k % around) as u32;
        for i in 0..along {
            for k in 0..around {
                tris.push([ring(i, k), ring(i + 1, k), ring(i + 1, k + 1)]);
                tris.push([ring(i, k), ring(i + 1, k + 1), ring(i, k + 1)]);
            }
        }
        for (i, end) in [(0usize, 0.0f32), (along, 1.0)] {
            let cap = pos.len() as u32;
            let d = (c(end.max(1e-3).min(1.0)) - c((end - 1e-3).max(0.0).min(1.0 - 1e-3))).normalize();
            pos.push(c(end) + d * if end == 0.0 { -r } else { r });
            for k in 0..around {
                tris.push(if end == 0.0 { [cap, ring(i, k + 1), ring(i, k)] } else { [cap, ring(i, k), ring(i, k + 1)] });
            }
        }
        SculptMesh::new(pos, tris)
    }

    /// How far `p` is from the curve `c`, sampled finely.
    fn off_curve(c: &dyn Fn(f32) -> Vec3, p: Vec3) -> f32 {
        (0..=2000).map(|i| (c(i as f32 / 2000.0) - p).length()).fold(f32::MAX, f32::min)
    }

    #[test]
    fn a_snake_is_a_long_body_with_its_joints_down_the_middle_however_it_curls() {
        let straight = |t: f32| Vec3::new(0.0, 0.1, -1.0 + 2.0 * t);
        let s_shape = |t: f32| Vec3::new(0.5 * (t * std::f32::consts::TAU).sin(), 0.1, -1.0 + 2.0 * t);
        // Two and a half turns lying on the floor, coming in to the middle, the coils 0.08 apart.
        let coil = |t: f32| {
            let a = t * 5.0 * std::f32::consts::PI;
            let rr = 0.9 - 0.6 * t;
            Vec3::new(rr * a.cos(), 0.08, rr * a.sin())
        };
        let curves: [(&str, &dyn Fn(f32) -> Vec3); 3] = [("straight", &straight), ("S", &s_shape), ("coiled", &coil)];
        for (name, c) in curves {
            let m = tube(c, 0.07);
            let probe = Probe::of(&m);
            let line = Centreline::of(&m).unwrap();
            assert!(line.is_long(), "{name}: {} long, {} thick, {} round, {} in one piece", line.length(), line.thickness(), line.round, line.single);
            assert_eq!(classify(&probe, &m), Kind::Long, "{name}: {} feet", probe.feet().len());
            let s = place(&m, &probe, Kind::Long).unwrap();
            assert_eq!(s.kind, Kind::Long);
            assert!(s.joints.len() >= 6 && s.joints.len() <= 16, "{name}: {} joints", s.joints.len());
            assert_eq!(s.joints.iter().filter(|j| j.parent.is_none()).count(), 1, "{name}: one chain");
            for j in &s.joints {
                assert!(off_curve(c, j.pos) < 0.05, "{name}: {} is {} off the middle", j.name, off_curve(c, j.pos));
            }
            let st = Structure::of(&s);
            assert_eq!(st.tail.len(), s.joints.len(), "{name}: every joint is on the chain");
            // A drag partway along curls the body up to there, and the rest comes along.
            let mid = st.tail[st.tail.len() / 2];
            let Some(crate::rigik::Grab::Chain(c)) = crate::rigik::Grab::of(&s, &st, mid) else { panic!("{name}: the middle can't be taken") };
            assert_eq!(c.last(), Some(&mid));
            assert_eq!(c.len(), (st.tail.len() / 2 + 1).min(6), "{name}: five bones bend, the body behind them stays");
        }
    }

    #[test]
    fn a_long_body_rigs_from_its_thin_tail_to_its_thick_head() {
        // A tadpole: thin at x = -1, a fat head at x = +1, made by swelling a straight tube's points.
        let thin = tube(&|t: f32| Vec3::new(-1.0 + 2.0 * t, 0.2, 0.0), 0.06);
        let pos = thin.pos.iter().map(|&p| {
            let swell = 0.5 + 1.0 * (p.x + 1.0) / 2.0;
            Vec3::new(p.x, 0.2 + (p.y - 0.2) * swell, p.z * swell)
        });
        let m = SculptMesh::new(pos.collect(), thin.tris.to_vec());
        let s = place_long(&m).unwrap();
        let st = Structure::of(&s);
        assert!(s.joints[st.tail[0]].pos.x < s.joints[*st.tail.last().unwrap()].pos.x, "the root is at the thin end");
    }

    #[test]
    fn a_rig_made_by_hand_bends_two_bones_after_the_pointer() {
        let mut s = Skeleton::default();
        s.mirror = false;
        let mut p = None;
        for k in 0..4 {
            p = s.add(Vec3::new(0.0, k as f32 * 0.3, 0.0), p, 0.01);
        }
        let end = p.unwrap();
        let st = Structure::of(&s);
        assert!(crate::rigik::Grab::of(&s, &st, 0).is_none(), "a root has no bone to bend");
        let g = crate::rigik::Grab::of(&s, &st, end).unwrap();
        let crate::rigik::Grab::Chain(c) = &g else { panic!("a chain") };
        assert_eq!(c, &vec![1, 2, 3], "the bone and the one above it, with the joint they turn from");
        let goal = Vec3::new(0.3, 0.6, 0.0);
        let after = g.apply(&s, &st, crate::rigik::Input { delta: goal - s.joints[end].pos });
        assert!((after.joints[end].pos - goal).length() < 0.02, "the end goes to the pointer: {:?}", after.joints[end].pos);
        assert_eq!(after.joints[1].pos, s.joints[1].pos, "the joint above stays");
    }

    #[test]
    fn a_hand_a_head_and_a_ball_are_not_long_bodies() {
        for f in [Figure::Hand, Figure::Head] {
            let m = starters::build(f);
            let probe = Probe::of(&m);
            assert_ne!(classify(&probe, &m), Kind::Long, "{}", f.name());
        }
        let m = SculptMesh::icosphere(4, 1.0);
        assert!(!Centreline::of(&m).unwrap().is_long());
    }

    #[test]
    fn a_sphere_is_not_read_as_anything() {
        let m = SculptMesh::icosphere(4, 1.0);
        let probe = Probe::of(&m);
        assert_eq!(classify(&probe, &m), Kind::Other);
        let s = place_bendy(&m, &probe);
        assert_eq!(s.joints.len(), 5);
        assert_eq!(s.joints.iter().filter(|j| j.parent.is_none()).count(), 1);
    }

    #[test]
    fn a_person_gets_every_joint_with_both_sides() {
        for f in [Figure::Male, Figure::Female, Figure::MaleStylised, Figure::FemaleStylised, Figure::Child] {
            let (_, s) = rig_of(f);
            let st = Structure::of(&s);
            assert_eq!(st.kind, Kind::Human);
            assert!(st.body.iter().all(|&j| j != NONE), "{}: the middle line is whole", f.name());
            assert_eq!(st.limbs.len(), 4, "{}", f.name());
            for part in [Part::Arm, Part::Leg] {
                for side in [1, -1] {
                    let l = st.limb(part, side).unwrap_or_else(|| panic!("{} has a {part:?} on side {side}", f.name()));
                    assert_eq!(l.joints.len(), 4);
                }
            }
            // Heights climb up the middle and the head is the highest.
            let y = |j: usize| s.joints[j].pos.y;
            assert!(y(st.body[0]) < y(st.body[1]) && y(st.body[1]) < y(st.body[2]) && y(st.body[2]) < y(st.body[3]) && y(st.body[3]) < y(st.body[4]), "{}", f.name());
            // The feet are lower than the knees, the knees lower than the hips; the left side is at +X.
            let leg = st.limb(Part::Leg, 1).unwrap();
            assert!(y(leg.joints[2]) < y(leg.joints[1]) && y(leg.joints[1]) < y(leg.joints[0]), "{}", f.name());
            assert!(s.joints[leg.joints[0]].pos.x > 0.0);
            // The hand is out beyond the shoulder.
            let arm = st.limb(Part::Arm, 1).unwrap();
            assert!(s.joints[arm.joints[2]].pos.x > s.joints[arm.joints[0]].pos.x, "{}", f.name());
        }
    }

    /// Every joint of a rig lies inside its model's box, give or take a hair.
    fn assert_inside(f: Figure, m: &SculptMesh, s: &Skeleton) {
        let b = m.bounds();
        for j in &s.joints {
            assert!(j.pos.cmpge(b.min - Vec3::splat(0.01)).all() && j.pos.cmple(b.max + Vec3::splat(0.01)).all(), "{}: {} is outside the box at {:?}", f.name(), j.name, j.pos);
        }
    }

    #[test]
    fn the_husky_is_a_four_legged_animal_with_a_tail_that_curls_up() {
        let (m, s) = rig_of(Figure::Dog);
        assert_eq!(s.kind, Kind::FourLegged);
        let st = Structure::of(&s);
        assert!(st.body.iter().all(|&j| j != NONE), "the middle line is whole");
        assert_eq!(st.limbs.len(), 4);
        assert_eq!(st.tail.len(), 3);
        assert_inside(Figure::Dog, &m, &s);
        let p = |j: usize| s.joints[j].pos;
        // Hips at the back, then the spine, the chest, the neck and the head forward and higher, as a husky stands (+Z is forward).
        assert!(p(st.body[0]).z < p(st.body[1]).z && p(st.body[1]).z < p(st.body[2]).z && p(st.body[2]).z < p(st.body[3]).z && p(st.body[3]).z < p(st.body[4]).z);
        assert!(p(st.body[4]).y > p(st.body[2]).y + 0.05, "the head is held up above the chest");
        // The tail goes up and back from the rump: each joint further out and higher than the one before it, past the hips.
        assert!(p(st.tail[0]).z < p(st.body[0]).z + 0.01);
        assert!(p(st.tail[1]).y > p(st.tail[0]).y && p(st.tail[2]).y > p(st.tail[1]).y, "the tail curls up");
        assert!(p(st.tail[2]).y > p(st.body[0]).y + 0.1);
        // Two legs at the front under the chest, two behind under the hips, each straight down to a paw on the ground, left at +X.
        let ground = m.bounds().min.y;
        for (part, near) in [(Part::FrontLeg, st.body[2]), (Part::HindLeg, st.body[0])] {
            for side in [1, -1] {
                let l = st.limb(part, side).unwrap_or_else(|| panic!("a {part:?} on side {side}"));
                assert_eq!(l.joints.len(), 4);
                assert!((p(l.root()).z - p(near).z).abs() < 0.09, "{part:?} hangs from its end of the body");
                assert!(p(l.root()).x * side as f32 > 0.03, "{part:?} is at its own side");
                assert!(p(l.root()).y > p(l.mid()).y && p(l.mid()).y > p(l.end()).y && p(l.end()).y > p(l.tip().unwrap()).y);
                assert!(p(l.end()).y < ground + 0.1, "the paw is near the floor");
                // The legs are in the body and not out in the air: the root is under the back.
                assert!(p(l.root()).y < p(st.body[1]).y + 0.1);
            }
        }
        // It stands on its front legs ahead of its hind ones.
        assert!(p(st.limb(Part::FrontLeg, 1).unwrap().end()).z > p(st.limb(Part::HindLeg, 1).unwrap().end()).z + 0.3);
    }

    /// The standing cat (Empire's): read as a four-legged animal with a head, four legs on the floor and a tail straight back, and the library's
    /// Stand, Sit and Walk have joints to lay on.
    #[test]
    fn a_cat_is_a_four_legged_animal_with_a_head_legs_and_a_tail_standing_or_sitting() {
        let (m, s) = rig_of(Figure::Cat);
        assert_eq!(s.kind, Kind::FourLegged);
        let st = Structure::of(&s);
        assert!(st.at(HIPS).is_some() && st.at(CHEST).is_some() && st.at(HEAD).is_some());
        assert_eq!(st.limbs.iter().filter(|l| l.part == Part::FrontLeg).count(), 2);
        assert_eq!(st.limbs.iter().filter(|l| l.part == Part::HindLeg).count(), 2);
        assert!(!st.tail.is_empty());
        assert_inside(Figure::Cat, &m, &s);
        // It stands on four paws, the tail runs back from the hips, and the head is in front of the chest.
        let ground = m.bounds().min.y;
        for l in st.limbs.iter() {
            assert!(s.joints[l.end()].pos.y < ground + 0.05, "{:?} reaches the floor", l.part);
        }
        assert!(s.joints[*st.tail.last().unwrap()].pos.z < s.joints[st.body[0]].pos.z - 0.1, "the tail trails behind the hips");
        assert!(s.joints[st.body[4]].pos.z > s.joints[st.body[2]].pos.z, "the head is ahead of the chest");
        for pose in ["Stand", "Sit", "Walk"] {
            assert!(crate::rigpose::library(Kind::FourLegged).iter().any(|p| p.name == pose), "{pose}");
        }
        // The head is the highest of the middle line.
        assert!(st.body.iter().all(|&j| s.joints[j].pos.y <= s.joints[st.body[4]].pos.y));
    }

    #[test]
    fn a_plump_bird_has_wings_legs_and_a_head_on_no_neck() {
        let (m, s) = rig_of(Figure::Bird);
        assert_eq!(s.kind, Kind::Bird);
        let st = Structure::of(&s);
        assert_eq!(st.body[3], NONE, "a round bird has no neck");
        assert!(st.at(HEAD).is_some() && st.at(HIPS).is_some() && st.at(CHEST).is_some());
        assert_eq!(s.joints[st.body[4]].parent, Some(st.body[2]), "the head sits on the chest");
        assert_eq!(st.limbs.iter().filter(|l| l.part == Part::Wing).count(), 2);
        assert_eq!(st.limbs.iter().filter(|l| l.part == Part::Leg).count(), 2);
        assert_eq!(st.tail.len(), 2);
        assert_inside(Figure::Bird, &m, &s);
        let p = |j: usize| s.joints[j].pos;
        let b = m.bounds();
        // The head is the highest of the middle line and in the upper half of the model; the feet stand on the floor.
        assert!(st.body.iter().filter(|&&j| j != NONE).all(|&j| p(j).y <= p(st.body[4]).y));
        assert!(p(st.body[4]).y > b.min.y + 0.6 * (b.max.y - b.min.y));
        for side in [1, -1] {
            let leg = st.limb(Part::Leg, side).unwrap();
            assert!(p(leg.end()).y < b.min.y + 0.2 * (b.max.y - b.min.y));
            // The wing is on the side of the body, folded: the root at the front, the tip back along the body but not off its end.
            let w = st.limb(Part::Wing, side).unwrap();
            assert!(p(w.root()).x * side as f32 > 0.7 * b.max.x, "the wing is out at the side");
            assert!(p(w.root()).z > p(w.end()).z + 0.04, "the wing folds back");
            assert!(p(w.end()).z > b.min.z + 0.3 * (b.max.z - b.min.z), "and stops on the body");
        }
    }

    #[test]
    fn a_neck_is_told_from_a_head_that_is_the_top_of_the_body() {
        // A ball of points, and the same ball with a slim column rising from it and a small head on that.
        let ball = |extra: bool| {
            let mut pts = Vec::new();
            for i in 0..40 {
                for k in 0..40 {
                    let (a, b) = (i as f32 / 40.0 * std::f32::consts::TAU, (k as f32 + 0.5) / 40.0 * std::f32::consts::PI);
                    pts.push(Vec3::new(b.sin() * a.cos(), b.cos(), b.sin() * a.sin()) * 0.5);
                }
            }
            if extra {
                for k in 0..30 {
                    let y = 0.5 + k as f32 * 0.02;
                    let r = if y > 1.0 { 0.18 } else { 0.06 };
                    for a in 0..8 {
                        let t = a as f32 / 8.0 * std::f32::consts::TAU;
                        pts.push(Vec3::new(t.cos() * r, y, t.sin() * r));
                    }
                }
            }
            let (min, max) = (pts.iter().fold(Vec3::MAX, |m, p| m.min(*p)), pts.iter().fold(Vec3::MIN, |m, p| m.max(*p)));
            Probe { sets: vec![0; pts.len()], pts, min, max }
        };
        assert!(neck_ratio(&ball(false)) > 0.45, "a ball has no neck: {}", neck_ratio(&ball(false)));
        assert!(neck_ratio(&ball(true)) < 0.3, "a slim neck: {}", neck_ratio(&ball(true)));
    }

    #[test]
    fn a_rig_keeps_its_roles_and_kind_through_a_save_and_a_load() {
        let (_, s) = rig_of(Figure::Dog);
        let json = serde_json::to_string(&s.props(0)).unwrap();
        let back = Skeleton::from_props(&serde_json::from_str(&json).unwrap());
        assert_eq!(back.kind, Kind::FourLegged);
        assert_eq!(Structure::of(&back).limbs, Structure::of(&s).limbs);
        assert_eq!(Structure::of(&back).tail, Structure::of(&s).tail);
        assert_eq!(back.joints.iter().map(|j| j.role).collect::<Vec<_>>(), s.joints.iter().map(|j| j.role).collect::<Vec<_>>());
        // A project saved before rigs had roles has none, and is not taken for a rig.
        let old = Skeleton::from_props(&serde_json::from_str(r#"{"joints":[{"pos":[0,0,0]},{"pos":[0,1,0],"parent":0}],"mirror":false,"object":0}"#).unwrap());
        assert_eq!(old.kind, Kind::None);
        assert!(Structure::of(&old).is_empty());
    }

    #[test]
    #[ignore]
    fn report() {
        for f in [Figure::Dog, Figure::Cat, Figure::Bird] {
            let m = starters::build(f);
            let probe = Probe::of(&m);
            let kind = classify(&probe, &m);
            println!("== {} ({} points) {:?} box {:?} {:?}", f.name(), m.pos.len(), kind, probe.min, probe.max);
            for ft in probe.feet() {
                println!("foot {:?} z {}..{} wide {}", ft.at, ft.back, ft.front, ft.wide);
            }
            let Some(s) = place(&m, &probe, kind) else { println!("not placed"); continue };
            for j in &s.joints {
                println!("{:14} {:?}", j.name, j.pos);
            }
        }
    }
}

#[cfg(test)]
mod timing {
    use super::*;
    /// `cargo test --release centreline_timing -- --ignored --nocapture`: how long reading a long body's middle line takes on the starters.
    #[test]
    #[ignore]
    fn centreline_timing() {
        for f in [crate::starters::Figure::Male, crate::starters::Figure::Dog, crate::starters::Figure::Hand] {
            let m = crate::starters::build(f);
            let t = std::time::Instant::now();
            let c = Centreline::of(&m).unwrap();
            println!("{}: {} points, {:.1} ms, long {} ({} / {} round {} single {})", f.name(), m.pos.len(), t.elapsed().as_secs_f32() * 1000.0, c.is_long(), c.length(), c.thickness(), c.round, c.single);
        }
    }
}
