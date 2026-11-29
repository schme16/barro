//! Joints for figures that move: a ball joint or a hinge cut into a model where a limb meets the body, printed in place with a gap so it
//! turns straight off the plate. No window, no card.
//!
//! A joint is a split (the cut of `cutparts.rs`) with two things added to the cap: on one part a **socket** (the cavity, taken out) and on
//! the other the **ball** or **barrel** that lives in it (joined on). The cavity is the ball grown by the gap on every side, so the gap is the
//! same all round; its opening is narrower than the ball, so the ball can't come out. The part with the ball is pulled back from the cut by a
//! swing room, so it has space to turn. The shapes are lofts of rings that are all drawn about one middle (`stack`), so each is one closed
//! solid and one boolean puts it in.
//!
//! **Printing.** Every solid is made standing on the socket part's cut face, which is the way to print it: the ball part below, the socket
//! part above it with its opening towards the bed. For an FDM printer the socket's roof is a 45 degree cone (and a hinge's bore a teardrop) and
//! the ball's underside a 45 degree cone down to its neck, so nothing inside the joint overhangs more than 45 degrees; a resin printer gets
//! the plain sphere and bore (a resin joint wants a drain and a flush, which the note says).
//!
//! Everything is in the model's own units; the window turns millimetres to those.

use glam::{Vec2, Vec3};

use crate::boolean::{self, Op};
use crate::bvh::Bvh;
use crate::connectors::Solid;
use crate::cutparts::{self, Fill, Input, Options, Output, Part, What};
use crate::printkey::{self, Raster};
use crate::remesh::{Ctl, Stop};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    #[default]
    Ball,
    Hinge,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Ball, Kind::Hinge];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Ball => "Ball joint",
            Kind::Hinge => "Hinge",
        }
    }
}

/// How a joint is made. Lengths are in the model's units.
#[derive(Clone, Debug)]
pub struct JointOptions {
    pub kind: Kind,
    /// The ball's radius, or the hinge barrel's.
    pub radius: f32,
    /// How much bigger the socket is than the ball on every side (the printer's clearance less the friction).
    pub gap: f32,
    /// How far the part with the ball is pulled back from the cut, so it has room to turn; 0 works out the least that lets it turn 25 degrees.
    pub swing_room: f32,
    /// An FDM printer (the roof is a cone) rather than resin (the roof is round).
    pub fdm: bool,
    /// A hinge's stop on each side of straight, in radians (at most 45 degrees for FDM, snapped to 5).
    pub stop: f32,
    /// A hinge's axis, turned about the cut's normal, in radians (from the cut face's own first direction), or, when `axis` is given, that
    /// direction taken along the cut instead.
    pub turn: f32,
    pub axis: Option<Vec3>,
    /// The socket goes in the piece that comes off (or the part that stays); `None` puts it in the one with more room behind the cut.
    pub socket_on_piece: Option<bool>,
    /// Where the joint is centred (a point on, or near, the cut); `None` finds the roomiest place on the cap.
    pub at: Option<Vec3>,
    /// The smallest ball (or barrel) worth making; below this it says there's no room.
    pub min_radius: f32,
}

impl Default for JointOptions {
    fn default() -> JointOptions {
        JointOptions { kind: Kind::Ball, radius: 4.0, gap: 0.15, swing_room: 0.0, fdm: true, stop: 40f32.to_radians(), turn: 0.0, axis: None, socket_on_piece: None, at: None, min_radius: 1.2 }
    }
}

impl JointOptions {
    /// The gap from the printer's clearance and the friction setting: the friction is taken off the gap, so a tighter joint grips, never less than
    /// a quarter of the clearance (below that the two surfaces fuse).
    pub fn gap_for(clearance: f32, friction: f32) -> f32 {
        (clearance - friction.max(0.0)).max(clearance * 0.25)
    }
}

/// What a joint came to, for the line the window says.
#[derive(Clone, Debug, Default)]
pub struct JointReport {
    pub kind: Kind,
    /// The ball's (or barrel's) radius used, and whether it had to be made smaller than asked.
    pub radius: f32,
    pub shrunk: bool,
    pub gap: f32,
    /// How far the joint turns each way before something touches, in degrees (the least of the socket's and the cut faces').
    pub swing_deg: f32,
    /// The part with the socket is the piece that came off.
    pub socket_on_piece: bool,
    /// Said when a printer needs something done that the shapes can't do themselves.
    pub note: &'static str,
    /// The cut face is wide for the joint on it and the joint turns less than 15 degrees: usually a limb held against the body, cut with it into one cap.
    pub wide_cap: bool,
}

/// What `cut_joint` gives back.
pub struct Jointed {
    pub out: Output,
    pub report: JointReport,
}

// ---------------------------------------------------------------------------------------------
// Solids: rings drawn about one middle, stacked along an axis

/// A ring with one point every five degrees (which is where a hinge's stop and its teardrop's corners fall).
const STEP_DEG: f32 = 5.0;
const SIDES: usize = 72;

fn phi(i: usize) -> f32 {
    (-180.0 + i as f32 * STEP_DEG).to_radians()
}

fn wrap(a: f32) -> f32 {
    let t = std::f32::consts::TAU;
    (a + std::f32::consts::PI).rem_euclid(t) - std::f32::consts::PI
}

/// The ring whose distance from the middle at each angle is `reach(angle)` (so it is star-shaped about the middle by being drawn that way).
fn ring(reach: impl Fn(f32) -> f32) -> Vec<Vec2> {
    (0..SIDES).map(|i| phi(i)).map(|a| Vec2::new(a.cos(), a.sin()) * reach(a)).collect()
}

/// A circle of radius `r` with a roof (or a floor) that is two 45 degree sides meeting at a point, so a horizontal bore doesn't have to bridge:
/// `up` puts the point at the top (angle 90 degrees), otherwise at the bottom.
fn teardrop(a: f32, r: f32, up: bool, pointed: bool) -> f32 {
    if !pointed {
        return r;
    }
    let apex = if up { std::f32::consts::FRAC_PI_2 } else { -std::f32::consts::FRAC_PI_2 };
    let d = wrap(a - apex).abs();
    if d < std::f32::consts::FRAC_PI_4 { r / (std::f32::consts::FRAC_PI_4 - d).cos() } else { r }
}

/// A closed solid from rings (all of the same number of points, going round counter-clockwise, star-shaped about the origin) at stations along z.
/// Two stations at one z make a step. The ends are capped with a fan to the middle. Faces out.
pub fn stack(rings: &[(f32, Vec<Vec2>)]) -> Solid {
    let n = rings[0].1.len() as u32;
    let mut pos: Vec<Vec3> = Vec::new();
    for (z, r) in rings {
        assert_eq!(r.len() as u32, n, "every ring has the same points");
        pos.extend(r.iter().map(|p| Vec3::new(p.x, p.y, *z)));
    }
    let top = (rings.len() as u32 - 1) * n;
    let (c0, c1) = (pos.len() as u32, pos.len() as u32 + 1);
    pos.push(Vec3::new(0.0, 0.0, rings[0].0));
    pos.push(Vec3::new(0.0, 0.0, rings[rings.len() - 1].0));
    let mut tris = Vec::new();
    for i in 0..n {
        let j = (i + 1) % n;
        tris.push([c0, j, i]);
        tris.push([c1, top + i, top + j]);
    }
    for k in 0..rings.len() as u32 - 1 {
        let (a, b) = (k * n, (k + 1) * n);
        for i in 0..n {
            let j = (i + 1) % n;
            tris.push([a + i, a + j, b + j]);
            tris.push([a + i, b + j, b + i]);
        }
    }
    (pos, tris)
}

/// A solid that turns about the z axis: `profile` is (z, radius) from the bottom up.
pub fn revolved(profile: &[(f32, f32)]) -> Solid {
    stack(&profile.iter().map(|&(z, r)| (z, ring(|_| r))).collect::<Vec<_>>())
}

/// A solid made about the axes of its own (`stack`'s a, b and z) set in the model: `x`, `y` and `z` are where they point, from `origin`. Faces out
/// whichever way round the three go.
fn placed(solid: &Solid, origin: Vec3, x: Vec3, y: Vec3, z: Vec3) -> Solid {
    crate::connectors::place(solid, origin, x, y, z)
}

// ---------------------------------------------------------------------------------------------
// The ball joint

/// A ball joint's numbers, all measured from the socket part's cut face (z = 0) into that part.
#[derive(Clone, Debug)]
pub struct Ball {
    pub radius: f32,
    pub gap: f32,
    pub fdm: bool,
    pub swing_room: f32,
    /// How far the neck reaches into the ball part, behind its pulled-back face.
    pub embed: f32,
    /// The ball's neck.
    pub neck: f32,
    /// The socket's opening at the cut face (always narrower than the ball).
    pub opening: f32,
    /// The ball's middle, above the cut face.
    pub centre: f32,
}

impl Ball {
    pub fn new(radius: f32, gap: f32, fdm: bool, swing_room: f32, embed: f32) -> Ball {
        let socket = radius + gap;
        let opening = 0.88 * radius;
        Ball { radius, gap, fdm, swing_room, embed, neck: 0.32 * radius, opening, centre: (socket * socket - opening * opening).sqrt() }
    }

    pub fn socket_radius(&self) -> f32 {
        self.radius + self.gap
    }

    /// Where the socket's roof ends (the flat at its point), above the cut face.
    pub fn top(&self) -> f32 {
        self.cavity_profile().last().map_or(0.0, |p| p.0)
    }

    /// The ball and its neck as (z, radius) from the bottom of the neck (inside the ball part) to the top of the ball.
    pub fn ball_profile(&self) -> Vec<(f32, f32)> {
        let (r, c, rn) = (self.radius, self.centre, self.neck);
        let bottom = -self.swing_room - self.embed;
        // The underside is a 45 degree cone from the neck to where it meets the sphere, so the ball needs nothing under it.
        let (zt, rt) = (c - r * std::f32::consts::FRAC_1_SQRT_2, r * std::f32::consts::FRAC_1_SQRT_2);
        let zn = zt - (rt - rn);
        let mut out = Vec::new();
        if self.fdm {
            if bottom <= zn {
                out.push((bottom, rn));
                out.push((zn, rn));
            } else {
                out.push((bottom, rt - (zt - bottom)));
            }
            out.push((zt, rt));
        } else {
            // Resin: the sphere comes down to the neck as a sphere does.
            let a = (rn / r).asin();
            out.push((bottom.min(c - r * a.cos() - 0.1 * r), rn));
            out.push((c - r * a.cos(), rn));
        }
        let from = if self.fdm { 45.0 } else { (rn / r).asin().to_degrees() };
        let mut psi = from + 8.0;
        while psi < 176.0 {
            out.push((c - r * psi.to_radians().cos(), r * psi.to_radians().sin()));
            psi += 8.0;
        }
        out.push((c - r * 176f32.to_radians().cos(), r * 176f32.to_radians().sin()));
        out
    }

    /// The socket as the cutter's (z, radius): from outside the cut face, through the opening, round the ball, to the roof.
    pub fn cavity_profile(&self) -> Vec<(f32, f32)> {
        let (rs, c) = (self.socket_radius(), self.centre);
        let mut out = vec![(-0.3 * self.radius, self.opening), (0.0, self.opening)];
        let a0 = (-c / rs).asin().to_degrees();
        let top = if self.fdm { 45.0 } else { 84.0 };
        let mut a = (a0 / STEP_DEG).floor() * STEP_DEG + STEP_DEG;
        while a < top {
            out.push((c + rs * a.to_radians().sin(), rs * a.to_radians().cos()));
            a += STEP_DEG;
        }
        if self.fdm {
            // The roof: a 45 degree cone from where the sphere is that steep up to a small flat.
            let (zt, rt) = (c + rs * std::f32::consts::FRAC_1_SQRT_2, rs * std::f32::consts::FRAC_1_SQRT_2);
            let flat = 0.1 * rs;
            out.push((zt, rt));
            out.push((zt + (rt - flat), flat));
        } else {
            out.push((c + rs * top.to_radians().sin(), rs * top.to_radians().cos()));
        }
        out
    }

    pub fn ball(&self) -> Solid {
        revolved(&self.ball_profile())
    }

    pub fn cavity(&self) -> Solid {
        revolved(&self.cavity_profile())
    }

    /// How far the ball turns on its middle before its neck or the cone under it touches the socket's lip, in degrees, found by turning the ball's
    /// own outline a degree at a time and asking whether every point of it is still in the cavity (above the cut face, in the sphere, or below
    /// it, through the opening).
    pub fn swing_deg(&self) -> f32 {
        let rs = self.socket_radius();
        let c = self.centre;
        let outline: Vec<(f32, f32)> = self.ball_profile().windows(2).flat_map(|w| (0..8).map(move |k| (w[0].0 + (w[1].0 - w[0].0) * k as f32 / 8.0, w[0].1 + (w[1].1 - w[0].1) * k as f32 / 8.0))).filter(|p| p.0 > -self.swing_room).collect();
        let free = |t: f32| -> bool {
            let (s, co) = t.sin_cos();
            outline.iter().all(|&(z, r)| {
                (0..12).all(|k| {
                    let a = k as f32 / 12.0 * std::f32::consts::TAU;
                    // The point, about the ball's middle, turned about y by t.
                    let (x, y, h) = (r * a.cos(), r * a.sin(), z - c);
                    let (xt, ht) = (x * co + h * s, -x * s + h * co);
                    let zt = c + ht;
                    if zt >= 0.0 { Vec3::new(xt, y, ht).length() <= rs + 1e-4 } else { (xt * xt + y * y).sqrt() <= self.opening }
                })
            })
        };
        (0..=60).take_while(|&d| free((d as f32).to_radians())).last().map_or(0.0, |d| d as f32)
    }
}

// ---------------------------------------------------------------------------------------------
// The hinge

/// A hinge's numbers: the barrel lies along x, `centre` above the socket part's cut face, a web from it down to the ball part, pins out of its
/// ends into holes in the socket part, and a wedge cut from the barrel to the face that is the stops.
#[derive(Clone, Debug)]
pub struct Hinge {
    pub radius: f32,
    pub gap: f32,
    pub fdm: bool,
    pub swing_room: f32,
    pub embed: f32,
    /// Each side of straight, in radians, snapped to the five degree rings are drawn at.
    pub stop: f32,
}

impl Hinge {
    pub fn new(radius: f32, gap: f32, fdm: bool, swing_room: f32, embed: f32, stop: f32) -> Hinge {
        let limit = if fdm { 45.0 } else { 80.0 };
        let stop = ((stop.to_degrees() / STEP_DEG).round() * STEP_DEG).clamp(STEP_DEG, limit).to_radians();
        Hinge { radius, gap, fdm, swing_room, embed, stop }
    }

    /// Half the barrel's width along the axis.
    pub fn half(&self) -> f32 {
        self.radius
    }

    pub fn pin(&self) -> f32 {
        0.45 * self.radius
    }

    /// How far a pin reaches out of the barrel.
    pub fn ear(&self) -> f32 {
        0.7 * self.radius
    }

    pub fn web(&self) -> f32 {
        0.7 * self.radius
    }

    /// The barrel's middle above the cut face.
    pub fn centre(&self) -> f32 {
        1.25 * (self.radius + self.gap)
    }

    /// Half the width of the socket along the axis, with its ears.
    pub fn reach_x(&self) -> f32 {
        self.half() + self.gap + self.ear() + self.gap
    }

    /// Where the socket's roof ends above the cut face.
    pub fn top(&self) -> f32 {
        self.centre() + (self.radius + self.gap) * if self.fdm { std::f32::consts::SQRT_2 } else { 1.0 }
    }

    /// The socket: the bore round the barrel with the wedge to the face (the stops), and a hole for each pin. In its own axes: a is y across the
    /// hinge, b is z out of the cut face, the stacking runs along the axis x.
    pub fn cavity(&self) -> Solid {
        let (rb, rp, zc, s) = (self.radius + self.gap, self.pin() + self.gap, self.centre(), self.stop);
        let eps = 0.3 * self.radius;
        let bore = ring(|a| {
            let round = teardrop(a, rb, true, self.fdm);
            let down = wrap(a + std::f32::consts::FRAC_PI_2).abs();
            if down <= s + 1e-4 && a.sin() < -1e-4 { round.max((zc + eps) / -a.sin()) } else { round }
        });
        let hole = ring(|a| teardrop(a, rp, true, self.fdm));
        let (x0, x1) = (self.half() + self.gap, self.reach_x());
        stack(&[(-x1, hole.clone()), (-x0, hole.clone()), (-x0, bore.clone()), (x0, bore), (x0, hole.clone()), (x1, hole)])
            .translated_ring(zc)
    }

    /// The barrel and its web and pins, joined to the ball part, in the same axes.
    pub fn barrel(&self) -> Solid {
        let (rk, rp, zc, t) = (self.radius, self.pin(), self.centre(), self.web());
        let depth = zc + self.swing_room + self.embed;
        let body = ring(|a| {
            let round = teardrop(a, rk, false, self.fdm);
            let (sn, cs) = a.sin_cos();
            if sn < -1e-4 { round.max(((t / 2.0) / cs.abs().max(1e-6)).min(depth / -sn)) } else { round }
        });
        let pin = ring(|a| teardrop(a, rp, false, self.fdm));
        let (x0, x1) = (self.half(), self.half() + self.ear());
        stack(&[(-x1, pin.clone()), (-x0, pin.clone()), (-x0, body.clone()), (x0, body), (x0, pin.clone()), (x1, pin)]).translated_ring(zc)
    }

    /// How far the hinge turns each way: the stop.
    pub fn swing_deg(&self) -> f32 {
        self.stop.to_degrees()
    }
}

/// `stack` makes solids about the origin; a hinge's rings are about the barrel's middle, which is `zc` up the cut face's normal. In the
/// stack's own axes that middle is at b = `zc`, so the whole solid is lifted by that (its a, b are the ring's, its z the axis).
trait Lifted {
    fn translated_ring(self, b: f32) -> Solid;
}

impl Lifted for Solid {
    fn translated_ring(mut self, b: f32) -> Solid {
        for p in &mut self.0 {
            p.y += b;
        }
        self
    }
}

// ---------------------------------------------------------------------------------------------
// Overhangs

/// The area of the solid's faces that a printer standing it up would have to print over thin air at more than `degrees` from vertical, taking
/// `down` as the way the solid's faces look (for a cutter that is the roof: faces looking up in the cutter are the material's underside), and
/// leaving out anything above `ignore_above` or below `ignore_below` in z (the flat of a roof's point, a bridge a couple of millimetres wide;
/// the bottom of a neck inside the part).
pub fn overhang_area(s: &Solid, cutter: bool, degrees: f32, ignore_below: f32, ignore_above: f32) -> f32 {
    let limit = degrees.to_radians().sin();
    s.1.iter()
        .map(|t| {
            let (a, b, c) = (s.0[t[0] as usize], s.0[t[1] as usize], s.0[t[2] as usize]);
            let cross = (b - a).cross(c - a);
            let area = cross.length() * 0.5;
            if area < 1e-12 {
                return 0.0;
            }
            let nz = cross.normalize().z * if cutter { -1.0 } else { 1.0 };
            let zs = [a.z, b.z, c.z];
            let flat_end = zs.iter().all(|&z| z <= ignore_below + 1e-4) || zs.iter().all(|&z| z >= ignore_above - 1e-4);
            if nz < -limit - 1e-3 && !flat_end { area } else { 0.0 }
        })
        .sum()
}

// ---------------------------------------------------------------------------------------------
// Cutting a joint into a model

fn input_of(p: &Part) -> Input<'_> {
    Input { pos: &p.pos, tris: &p.tris, mask: &p.mask, hidden: &p.hidden, sets: &p.sets }
}

fn fail<T>(why: &str) -> Result<T, Stop> {
    Err(Stop::Failed(why.to_string()))
}

/// The share of the whole job that a step takes, from `from` to `to`.
fn share<'a>(ctl: &'a Ctl<'a>, from: f32, to: f32) -> impl Fn(f32) + Sync + 'a {
    move |f| (ctl.say)(from + (to - from) * f)
}

/// Cuts `input` along the plane through `point` with `normal` (the side away from `normal` is the piece that comes off), and cuts a joint into the
/// two cut faces: the ball (or barrel) on one part, the socket in the other. `reach` is how far from `point` the model goes at most.
pub fn cut_joint(input: &Input, point: Vec3, normal: Vec3, reach: f32, o: &JointOptions, ctl: &Ctl) -> Result<Jointed, Stop> {
    let (say0, say1, say2, say3) = (share(ctl, 0.0, 0.5), share(ctl, 0.5, 0.6), share(ctl, 0.6, 0.8), share(ctl, 0.8, 1.0));
    let vol = printkey::plane_volume(point, normal, reach).ok_or_else(|| Stop::Failed("that plane has no direction".to_string()))?;
    let top = input.sets.iter().copied().max().unwrap_or(0);
    let cap_set = if top < u16::MAX - 1 { top + 1 } else { 0 };
    let opts = Options { what: What::Split, remove_inside: true, fill: Fill::Even, spread: 1.0, cap_set, visible_only: false, cap_open: false };
    let out = cutparts::run(input, &[vol], &opts, &Ctl { say: &say0, cancel: ctl.cancel })?;
    let Some(piece) = out.piece.as_ref() else { return fail("the cut left no piece") };
    let main = &out.main;
    // A cut can leave more than one cap (a limb held against the body is cut with it): the one nearest where the joint is wanted.
    let near = |f: &printkey::Face| f.tris.iter().flat_map(|&t| main.tris[t as usize]).map(|v| main.pos[v as usize].distance_squared(o.at.unwrap_or(point))).fold(f32::MAX, f32::min);
    let Some(face) = printkey::cap_faces(main, cap_set).into_iter().min_by(|a, b| near(a).total_cmp(&near(b))) else { return fail("the cut left no flat face to put a joint on") };
    let f = face.normal;
    let raster = Raster::of(main, &face);
    let room = o.min_radius * 1.4;
    let site = o
        .at
        .map(|p| Vec2::new((p - face.origin).dot(face.u), (p - face.origin).dot(face.v)))
        .filter(|p| raster.depth_at(*p) >= room)
        .or_else(|| raster.sites(room, o.radius * 4.0, 1).first().copied());
    let Some(site) = site else { return fail("the cut face is too small, or too narrow, for a joint") };
    let at = printkey::lift(&face, site);
    let edge = raster.depth_at(site);
    // The socket goes where there is more room behind the cut.
    let (main_tree, piece_tree) = (Bvh::build(&main.pos, &main.tris), Bvh::build(&piece.pos, &piece.tris));
    let step = o.radius * 0.05;
    let (space_main, space_piece) = (printkey::space_along(&main_tree, at, -f, step), printkey::space_along(&piece_tree, at, f, step));
    let socket_on_piece = o.socket_on_piece.unwrap_or(space_piece > space_main);
    // zdir runs from the cut face into the socket part.
    let (zdir, space_s, space_b) = if socket_on_piece { (f, space_piece, space_main) } else { (-f, space_main, space_piece) };
    let (space_s, space_b) = (space_s.min(1e6), space_b.min(1e6));
    // The reach of the cap across: how far the ball part's rim is from the middle, for the swing the faces allow.
    let rim = face.tris.iter().flat_map(|&t| main.tris[t as usize]).map(|v| (main.pos[v as usize] - at).length()).fold(0.0f32, f32::max);
    let fg = if o.swing_room > 1e-6 {
        o.swing_room
    } else {
        // The least pull back that lets the part turn 25 degrees (or the joint's own swing, if that is less), at most half the room behind the cut.
        let centre = match o.kind {
            Kind::Ball => Ball::new(o.radius, o.gap, o.fdm, 0.0, 0.0).centre,
            Kind::Hinge => Hinge::new(o.radius, o.gap, o.fdm, 0.0, 0.0, o.stop).centre(),
        };
        let goal = 25f32.min(if o.kind == Kind::Hinge { o.stop.to_degrees() } else { 90.0 });
        let most = (0.5 * space_b).min(rim * 1.5).max(o.radius * 0.5);
        let mut fg = o.radius * 0.4;
        while fg < most && swing_of_face(rim, centre, fg) < goal {
            fg += o.radius * 0.1;
        }
        fg.min(most)
    };
    let embed_of = |r: f32| (1.0 * r).min(0.7 * (space_b - fg));
    // Shrink the joint until it fits the room: the cap's width, the socket part's depth and the other part's thickness.
    let mut radius = o.radius;
    let mut shrunk = false;
    let fit = |r: f32| -> bool {
        let (needs_edge, needs_depth) = match o.kind {
            Kind::Ball => (1.35 * r + o.gap, Ball::new(r, o.gap, o.fdm, fg, 0.0).top()),
            Kind::Hinge => {
                let h = Hinge::new(r, o.gap, o.fdm, fg, 0.0, o.stop);
                ((h.reach_x() + 0.5 * r).max(1.42 * (r + o.gap) + 0.5 * r), h.top())
            }
        };
        needs_edge <= edge && needs_depth <= 0.7 * space_s && embed_of(r) >= 0.25 * r
    };
    while !fit(radius) {
        radius *= 0.92;
        shrunk = true;
        if radius < o.min_radius {
            return fail("there isn't room behind the cut for a joint: the parts are too thin or the face too narrow");
        }
    }
    let embed = embed_of(radius);
    if std::env::var_os("JOINT_DEBUG").is_some() {
        eprintln!("joint: rim {rim:.2} edge {edge:.2} space_s {space_s:.1} space_b {space_b:.1} fg {fg:.2} radius {radius:.2}");
    }
    let (cutter, joiner, swing_deg, note) = match o.kind {
        Kind::Ball => {
            let b = Ball::new(radius, o.gap, o.fdm, fg, embed);
            let ball_swing = b.swing_deg();
            let (xd, yd) = (zdir.any_orthonormal_vector(), zdir.cross(zdir.any_orthonormal_vector()));
            let face_swing = swing_of_face(rim, b.centre, fg);
            (placed(&b.cavity(), at, xd, yd, zdir), placed(&b.ball(), at, xd, yd, zdir), ball_swing.min(face_swing), if o.fdm { "" } else { "Resin: print with the opening down, tilted a little, and flush the joint to clear uncured resin from the gap." })
        }
        Kind::Hinge => {
            let h = Hinge::new(radius, o.gap, o.fdm, fg, embed, o.stop);
            let x = o.axis.and_then(|a| (a - zdir * a.dot(zdir)).try_normalize()).unwrap_or_else(|| (face.u * o.turn.cos() + face.v * o.turn.sin()).normalize());
            let y = zdir.cross(x);
            // The solids are made with a and b across the hinge and z along its axis: a is y, b is z (out of the face), z is x.
            let (c, j) = (placed(&h.cavity(), at, y, zdir, x), placed(&h.barrel(), at, y, zdir, x));
            let face_swing = swing_of_face(rim, h.centre(), fg);
            (c, j, h.swing_deg().min(face_swing), if o.fdm { "" } else { "Resin: print with the hinge's axis tilted, and flush the bore to clear uncured resin." })
        }
    };
    (ctl.say)(0.5);
    // The ball part's face is pulled back by the swing room: a second cut, parallel to the first.
    let (back_at, back_normal) = if socket_on_piece { (at - f * fg, -f) } else { (at + f * fg, f) };
    let ball_part = if socket_on_piece { main } else { piece };
    let ball_cap = if cap_set != 0 && cap_set < u16::MAX { cap_set + 1 } else { 0 };
    let ball_part = if fg > 1e-6 {
        let vol = printkey::plane_volume(back_at, back_normal, reach).ok_or_else(|| Stop::Failed("that plane has no direction".to_string()))?;
        let opts = Options { what: What::Trim, remove_inside: true, fill: Fill::Even, spread: 1.0, cap_set: ball_cap, visible_only: false, cap_open: false };
        cutparts::run(&input_of(ball_part), &[vol], &opts, &Ctl { say: &say1, cancel: ctl.cancel })?.main
    } else {
        ball_part.clone()
    };
    let socket_part = if socket_on_piece { piece } else { main };
    let (cp, ct) = cutter;
    let socket_done = boolean::run(&input_of(socket_part), &Input { pos: &cp, tris: &ct, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op: Op::Subtract, seam_set: 0 }, &Ctl { say: &say2, cancel: ctl.cancel })?.part;
    let (jp, jt) = joiner;
    let ball_done = boolean::run(&input_of(&ball_part), &Input { pos: &jp, tris: &jt, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op: Op::Join, seam_set: 0 }, &Ctl { say: &say3, cancel: ctl.cancel })?.part;
    let (main_out, piece_out) = if socket_on_piece { (ball_done, socket_done) } else { (socket_done, ball_done) };
    let wide_cap = swing_deg < 15.0 && rim > 3.0 * radius;
    let report = JointReport { kind: o.kind, radius, shrunk, gap: o.gap, swing_deg, socket_on_piece, note, wide_cap };
    Ok(Jointed { out: Output { main: main_out, piece: Some(piece_out), report: out.report }, report })
}

/// How far a ball part turns about a point `centre` above the other part's face before its rim, `rim` from the middle and pulled back `room`
/// from the cut, touches that face.
pub fn swing_of_face(rim: f32, centre: f32, room: f32) -> f32 {
    let down = centre + room;
    (0..=60).take_while(|&d| {
        let t = (d as f32).to_radians();
        // The rim point on the side that swings up: its height above the other part's face (which is at z = 0, the middle at `centre`).
        let z = centre + rim * t.sin() - down * t.cos();
        z <= 0.0
    }).last().map_or(0.0, |d| d as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn closed(tris: &[[u32; 3]]) {
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        for (&(a, b), &n) in &dir {
            assert!(n == 1 && dir.contains_key(&(b, a)), "edge {a}->{b} used {n} times, or not paired");
        }
    }

    fn ball(fdm: bool) -> Ball {
        Ball::new(4.0, 0.15, fdm, 3.0, 3.0)
    }

    #[test]
    fn a_ball_and_its_socket_are_closed_and_the_right_way_out() {
        for fdm in [true, false] {
            let b = ball(fdm);
            for s in [b.ball(), b.cavity()] {
                closed(&s.1);
                assert!(crate::connectors::volume(&s) > 0.0, "faces out");
            }
        }
    }

    #[test]
    fn the_ball_cannot_come_out_of_the_socket() {
        for fdm in [true, false] {
            let b = ball(fdm);
            // The widest the ball is, and the narrowest the socket is where the ball would have to pass.
            let widest = b.ball().0.iter().map(|p| Vec2::new(p.x, p.y).length()).fold(0.0f32, f32::max);
            assert!((widest - b.radius).abs() < 0.01, "the ball is its radius across: {widest}");
            let cav = b.cavity();
            let at_face = cav.0.iter().filter(|p| p.z.abs() < 1e-4).map(|p| Vec2::new(p.x, p.y).length()).fold(0.0f32, f32::max);
            assert!((at_face - b.opening).abs() < 1e-3, "the opening at the cut face is {at_face}");
            assert!(at_face < widest - 0.3, "the opening ({at_face}) is smaller than the ball ({widest})");
            // Nothing in the socket below the ball's middle is wider than the opening where it leaves, so the ball has to pass the opening whole.
            assert!(b.centre > 0.0 && b.centre < b.socket_radius());
        }
    }

    #[test]
    fn the_gap_is_the_same_all_round() {
        let b = ball(true);
        let c = Vec3::new(0.0, 0.0, b.centre);
        // Every point of the ball's sphere is `radius` from the middle, and every point of the socket's is `radius + gap`.
        let (ball_pts, cav_pts) = (b.ball(), b.cavity());
        let on_ball: Vec<f32> = ball_pts.0.iter().filter(|p| p.z > b.centre - b.radius * 0.7 && Vec2::new(p.x, p.y).length() > 1e-4).map(|p| p.distance(c)).collect();
        assert!(on_ball.len() > 100 && on_ball.iter().all(|d| (d - b.radius).abs() < 1e-3), "the ball is round about its middle");
        let on_cav: Vec<f32> = cav_pts.0.iter().filter(|p| p.z > 0.0 && p.z < b.centre + b.socket_radius() * 0.7 && Vec2::new(p.x, p.y).length() > 1e-4).map(|p| p.distance(c)).collect();
        assert!(on_cav.len() > 100 && on_cav.iter().all(|d| (d - b.socket_radius()).abs() < 1e-3), "the socket is round about the same middle");
        // So the distance between the two surfaces, anywhere in that zone, is the gap.
        let (lo, hi) = (on_cav.iter().cloned().fold(f32::MAX, f32::min) - b.radius, on_cav.iter().cloned().fold(0.0, f32::max) - b.radius);
        assert!((lo - b.gap).abs() < 1e-3 && (hi - b.gap).abs() < 1e-3, "{lo} {hi} against {}", b.gap);
    }

    #[test]
    fn a_tighter_friction_shrinks_the_gap_and_never_to_nothing() {
        assert!((JointOptions::gap_for(0.2, 0.05) - 0.15).abs() < 1e-6);
        assert!((JointOptions::gap_for(0.2, 0.0) - 0.2).abs() < 1e-6);
        assert!((JointOptions::gap_for(0.2, 1.0) - 0.05).abs() < 1e-6, "never below a quarter of the clearance");
    }

    #[test]
    fn nothing_inside_an_fdm_socket_overhangs_more_than_45_degrees_and_a_resin_one_says_so() {
        let b = ball(true);
        let cav = b.cavity();
        let flat = b.top() - 1e-3;
        assert_eq!(overhang_area(&cav, true, 45.0, f32::MIN, flat), 0.0, "the socket's roof is a cone, and the point's flat is a bridge as wide as the flat");
        // The ball's own underside is a 45 degree cone to its neck (below the neck's top there is only the neck, which is vertical).
        let ball_s = b.ball();
        let bottom = ball_s.0.iter().map(|p| p.z).fold(f32::MAX, f32::min);
        assert!(bottom < -b.swing_room, "the neck goes down into the other part");
        assert_eq!(overhang_area(&ball_s, false, 45.0, -b.swing_room, f32::MAX), 0.0, "the ball sits on a cone");
        // A round roof does overhang: that is what the resin joint is, and why it has a note.
        let round = ball(false);
        assert!(overhang_area(&round.cavity(), true, 45.0, f32::MIN, round.top() - 1e-3) > 1.0, "a round socket has a roof steeper than 45 degrees");
        assert!(!ball(false).fdm);
    }

    #[test]
    fn the_flat_of_the_roof_is_a_small_bridge() {
        let b = ball(true);
        let top = b.top();
        let widest = b.cavity().0.iter().filter(|p| p.z > top - 1e-3).map(|p| Vec2::new(p.x, p.y).length()).fold(0.0f32, f32::max);
        assert!(widest < 0.2 * b.socket_radius() && widest > 0.0, "the flat is {widest}");
    }

    #[test]
    fn a_ball_swings_a_good_way_and_a_wider_swing_room_swings_further() {
        let b = ball(true);
        let s = b.swing_deg();
        assert!(s >= 20.0, "an FDM ball turns {s} degrees each way");
        assert!(ball(false).swing_deg() >= s, "the resin ball has no cone under it, so it turns at least as far");
        assert!(swing_of_face(3.0, 2.0, 6.0) > swing_of_face(3.0, 2.0, 1.0), "more room to turn");
    }

    fn part_volume(p: &Part) -> f32 {
        p.tris.iter().map(|t| p.pos[t[0] as usize].dot(p.pos[t[1] as usize].cross(p.pos[t[2] as usize])) / 6.0).sum()
    }

    /// A fat rod along y, 2 across and 6 long, in the model's units.
    fn rod() -> crate::mesh::SculptMesh {
        let base = crate::mesh::SculptMesh::icosphere(5, 1.0);
        crate::mesh::SculptMesh::new(base.pos.iter().map(|p| Vec3::new(p.x, p.y * 3.0, p.z)).collect(), (*base.tris).clone())
    }

    fn cut_rod(o: &JointOptions) -> (Jointed, f32) {
        let m = rod();
        let whole: f32 = m.tris.iter().map(|t| m.pos[t[0] as usize].dot(m.pos[t[1] as usize].cross(m.pos[t[2] as usize])) / 6.0).sum();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let input = Input { pos: &m.pos, tris: &m.tris, mask: &[], hidden: &[], sets: &[] };
        (cut_joint(&input, Vec3::ZERO, Vec3::Y, 8.0, o, &ctl).expect("a joint"), whole)
    }

    #[test]
    fn a_cut_face_much_wider_than_the_joint_is_flagged_as_a_limb_held_against_the_body() {
        let base = crate::mesh::SculptMesh::icosphere(5, 1.0);
        let slab = |wide: f32| crate::mesh::SculptMesh::new(base.pos.iter().map(|p| Vec3::new(p.x * wide, p.y * 3.0, p.z)).collect(), (*base.tris).clone());
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let o = JointOptions { radius: 0.3, gap: 0.02, min_radius: 0.1, socket_on_piece: Some(false), ..JointOptions::default() };
        let run = |m: &crate::mesh::SculptMesh| cut_joint(&Input { pos: &m.pos, tris: &m.tris, mask: &[], hidden: &[], sets: &[] }, Vec3::ZERO, Vec3::Y, 30.0, &o, &ctl).expect("a joint").report;
        let (lone, merged) = (run(&slab(1.0)), run(&slab(12.0)));
        assert!(!lone.wide_cap, "a limb on its own: {lone:?}");
        assert!(merged.wide_cap && merged.swing_deg < 15.0, "a cap twelve times as wide turns hardly at all: {merged:?}");
    }

    #[test]
    fn a_ball_joint_cut_into_a_rod_makes_two_closed_parts_the_ball_in_its_socket() {
        for (fdm, on_piece) in [(true, false), (true, true), (false, false)] {
            let o = JointOptions { radius: 0.3, gap: 0.02, swing_room: 0.25, fdm, min_radius: 0.1, socket_on_piece: Some(on_piece), ..JointOptions::default() };
            let (j, whole) = cut_rod(&o);
            let (main, piece) = (&j.out.main, j.out.piece.as_ref().unwrap());
            closed(&main.tris);
            closed(&piece.tris);
            assert_eq!(j.report.socket_on_piece, on_piece);
            assert!(!j.report.shrunk && j.report.swing_deg > 10.0, "{:?}", j.report);
            let b = Ball::new(j.report.radius, o.gap, fdm, o.swing_room, 0.3);
            let (vm, vp) = (part_volume(main), part_volume(piece));
            // The cavity (from the cut face up: most of it inside the part, the opening open to it) and the pulled-back slice are gone; the ball is added.
            let cavity = crate::connectors::volume(&b.cavity());
            let slab = std::f32::consts::PI * 0.8 * o.swing_room;
            assert!(vm + vp < whole - cavity * 0.7 + b.radius.powi(3) * 4.2 && vm + vp > whole - cavity - slab * 1.3, "{} against {whole}: cavity {cavity} slab {slab}", vm + vp);
            assert!(vm > 0.0 && vp > 0.0);
        }
    }

    #[test]
    fn a_hinge_cut_into_a_rod_makes_two_closed_parts() {
        let o = JointOptions { kind: Kind::Hinge, radius: 0.22, gap: 0.02, swing_room: 0.2, min_radius: 0.1, ..JointOptions::default() };
        let (j, _) = cut_rod(&o);
        closed(&j.out.main.tris);
        closed(&j.out.piece.as_ref().unwrap().tris);
        assert!(j.report.swing_deg >= 5.0 && j.report.swing_deg <= 45.0, "{:?}", j.report);
    }

    #[test]
    fn a_joint_asked_for_too_big_is_made_smaller_and_one_with_no_room_says_so() {
        let o = JointOptions { radius: 3.0, gap: 0.02, swing_room: 0.2, min_radius: 0.1, ..JointOptions::default() };
        let (j, _) = cut_rod(&o);
        assert!(j.report.shrunk && j.report.radius < 1.0, "{:?}", j.report);
        let none = JointOptions { radius: 3.0, min_radius: 2.5, ..o };
        let m = rod();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let r = cut_joint(&Input { pos: &m.pos, tris: &m.tris, mask: &[], hidden: &[], sets: &[] }, Vec3::ZERO, Vec3::Y, 8.0, &none, &Ctl { say: &|_| {}, cancel: &cancel });
        assert!(matches!(r, Err(Stop::Failed(_))));
    }

    /// Trims `p` along the plane (`point`, `normal`): what is on the normal's side stays, and the cut is capped.
    fn trim(p: &Part, point: Vec3, normal: Vec3) -> Part {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let vol = printkey::plane_volume(point, normal, 300.0).unwrap();
        let o = Options { what: What::Trim, remove_inside: true, fill: Fill::Even, spread: 1.0, cap_set: 0, visible_only: false, cap_open: false };
        cutparts::run(&input_of(p), &[vol], &o, &ctl).map_or_else(|_| p.clone(), |o| o.main)
    }

    fn obj(parts: &[&Part], path: &std::path::Path) {
        let mut text = String::new();
        let mut base = 1;
        for p in parts {
            for v in &p.pos {
                text += &format!("v {} {} {}\n", v.x, v.y, v.z);
            }
            for t in &p.tris {
                text += &format!("f {} {} {}\n", t[0] + base, t[1] + base, t[2] + base);
            }
            base += p.pos.len() as u32;
        }
        std::fs::write(path, text).unwrap();
    }

    /// `JOINT_DEMO_DIR=<dir> cargo test --release joint_demo -- --ignored --nocapture`: a shoulder ball joint and a knee hinge cut into the starter man
    /// (180 mm tall), each cropped round the joint and opened along its axis, as OBJ files for the captures.
    #[test]
    #[ignore]
    fn joint_demo() {
        let Some(dir) = std::env::var_os("JOINT_DEMO_DIR") else { return };
        let folder = std::path::PathBuf::from(dir);
        let m = crate::starters::build_scaled(crate::starters::Figure::Male, 100.0);
        let rig = crate::skeleton::human_rig(&m);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let input = Input { pos: &m.pos, tris: &m.tris, mask: &[], hidden: &[], sets: &[] };
        for (name, kind, size, swing) in [("neck", Kind::Ball, 10.0, 0.0), ("knee.L", Kind::Hinge, 7.0, 0.0)] {
            let j = (0..rig.joints.len()).find(|&j| rig.auto_name(j) == name).unwrap();
            let me = rig.joints[j].pos;
            let into = (me - rig.joints[rig.joints[j].parent.unwrap()].pos).normalize();
            let out = (0..rig.joints.len()).filter(|&k| rig.joints[k].parent == Some(j)).map(|k| (rig.joints[k].pos - me).normalize()).fold(Vec3::ZERO, |a, k| a + k).normalize();
            let _ = into;
            let near = (0..rig.joints.len()).filter(|&k| rig.joints[k].parent == Some(j)).map(|k| rig.joints[k].pos.distance(me)).fold(f32::MAX, f32::min);
            let (dir, me) = (out, me + out * near * 0.3);
            let o = JointOptions { kind, radius: size * 0.5, gap: 0.2, swing_room: swing, fdm: true, axis: Some(Vec3::X), min_radius: 1.0, ..JointOptions::default() };
            let t = std::time::Instant::now();
            let jt = cut_joint(&input, me, -dir, 300.0, &o, &ctl).expect("a joint");
            println!("{name}: {:?} in {:.0} ms", jt.report, t.elapsed().as_secs_f32() * 1000.0);
            // Crop to a box round the joint, then open it along a plane through the joint's axis (the ball: the plane across x; the hinge: across z).
            let mut parts = [jt.out.main, jt.out.piece.unwrap()];
            let side = dir.cross(if kind == Kind::Ball { Vec3::Z } else { Vec3::X }).normalize();
            for p in &mut parts {
                for (n, d) in [(dir, 22.0), (-dir, 22.0), (side, 16.0), (-side, 16.0)] {
                    *p = trim(p, me + n * d, -n);
                }
                *p = trim(p, me, if kind == Kind::Ball { Vec3::Z } else { Vec3::X });
            }
            obj(&[&parts[0], &parts[1]], &folder.join(format!("{name}.obj")));
        }
    }

    #[test]
    fn a_hinge_and_its_socket_are_closed_and_its_pins_sit_in_holes() {
        for fdm in [true, false] {
            let h = Hinge::new(2.5, 0.15, fdm, 2.0, 2.0, 40f32.to_radians());
            let (bar, cav) = (h.barrel(), h.cavity());
            closed(&bar.1);
            closed(&cav.1);
            assert!(crate::connectors::volume(&bar) > 0.0 && crate::connectors::volume(&cav) > 0.0);
            // The pins reach out of the barrel along x (the stack's z), and the holes go past the pin ends by the gap each way.
            let (bx, cx) = (bar.0.iter().map(|p| p.z).fold(0.0f32, f32::max), cav.0.iter().map(|p| p.z).fold(0.0f32, f32::max));
            assert!((bx - (h.half() + h.ear())).abs() < 1e-4);
            assert!((cx - bx - 2.0 * h.gap).abs() < 1e-3, "the hole is a gap longer each end: {cx} {bx}");
        }
    }

    #[test]
    fn a_hinge_barrel_cannot_leave_its_bore_and_the_stop_is_what_was_asked() {
        let h = Hinge::new(2.5, 0.15, true, 2.0, 2.0, 38f32.to_radians());
        assert_eq!(h.swing_deg(), 40.0, "snapped to five degrees");
        // The bore's width where the wedge leaves it is less than the barrel's across, so the barrel can't pass.
        let chord = 2.0 * (h.radius + h.gap) * h.stop.sin();
        assert!(chord < 2.0 * h.radius, "{chord} against {}", 2.0 * h.radius);
        assert!(Hinge::new(2.5, 0.15, true, 2.0, 2.0, 80f32.to_radians()).swing_deg() <= 45.0, "FDM stops are kept to 45 degrees");
        assert!(Hinge::new(2.5, 0.15, false, 2.0, 2.0, 80f32.to_radians()).swing_deg() == 80.0);
    }

    #[test]
    fn a_hinge_socket_and_barrel_do_not_overhang_past_45_degrees_for_fdm() {
        let h = Hinge::new(2.5, 0.15, true, 2.0, 2.0, 40f32.to_radians());
        // Built about the axis x (the stack's z), so turn it into the print's: a is y, b is z, the stack's z is x.
        let up = |s: &Solid| -> Solid { (s.0.iter().map(|p| Vec3::new(p.z, p.x, p.y)).collect(), s.1.clone()) };
        let cav = up(&h.cavity());
        let flat = h.top() - 1e-3;
        assert_eq!(overhang_area(&cav, true, 45.0, f32::MIN, flat), 0.0, "the bore is a teardrop");
        let bar = up(&h.barrel());
        let bottom = bar.0.iter().map(|p| p.z).fold(f32::MAX, f32::min);
        assert_eq!(overhang_area(&bar, false, 45.0, -h.swing_room, f32::MAX), 0.0, "the barrel's underside is a 45 degree V on its web");
        assert!(bottom < -h.swing_room, "the web goes down into the other part");
        assert!(h.stop.to_degrees() <= 45.0, "and the wedge's walls lean no more than the stop");
    }
}
