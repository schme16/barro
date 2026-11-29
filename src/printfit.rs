//! Fit from the printer, and a test coupon to settle it. No window, no card.
//!
//! Every printer is a little out, so a peg that fits one printer's socket is loose or tight on another's. The clearance is the socket's growth
//! on every side (Bambu Studio's rule, the other way round: it shrinks every edge of the pin by the amount you give, and the pin and the hole
//! end up as far apart). An FDM printer's is about half its nozzle; a resin printer's is a tenth of a millimetre and the layer height. Those are
//! where to start: the coupon is a plate of holes at 0.05 mm steps and a plate of pegs to try in them, printed once, and the step that fits is
//! the clearance for that printer and material from then on.

use glam::Vec3;

use crate::boolean::{self, Op};
use crate::connectors::{self, Shape, Solid, Spec};
use crate::cutparts::{Input, Part};
use crate::remesh::{Ctl, Stop};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Printer {
    #[default]
    Fdm,
    Resin,
}

impl Printer {
    pub const ALL: [Printer; 2] = [Printer::Fdm, Printer::Resin];

    pub fn name(self) -> &'static str {
        match self {
            Printer::Fdm => "FDM",
            Printer::Resin => "Resin",
        }
    }
}

/// Nozzle sizes (FDM) and layer heights (resin) to pick from, in millimetres.
pub const NOZZLES: [f32; 4] = [0.25, 0.4, 0.6, 0.8];
pub const LAYERS: [f32; 4] = [0.025, 0.05, 0.1, 0.2];

/// The printer a print is made on.
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub printer: Printer,
    pub nozzle: f32,
    pub layer: f32,
}

impl Default for Fit {
    fn default() -> Fit {
        Fit { printer: Printer::Resin, nozzle: 0.4, layer: 0.05 }
    }
}

impl Fit {
    /// How much bigger a socket is than its peg on every side, in millimetres.
    pub fn clearance(&self) -> f32 {
        let c = match self.printer {
            // Half the nozzle: 0.2 mm at the common 0.4.
            Printer::Fdm => self.nozzle * 0.5,
            // A tenth of a millimetre, and the layer on top: 0.15 mm at 0.05.
            Printer::Resin => 0.1 + self.layer,
        };
        (c * 100.0).round() / 100.0
    }

    /// What the printer is, in a few words (for a hover).
    pub fn describe(&self) -> String {
        match self.printer {
            Printer::Fdm => format!("an FDM printer with a {} mm nozzle", self.nozzle),
            Printer::Resin => format!("a resin printer at {} mm layers", self.layer),
        }
    }
}

/// The clearances a coupon tries: `steps` of them, 0.05 mm apart, the second of them at `base` (so two are tighter and the rest looser).
pub fn coupon_clearances(base: f32, steps: usize) -> Vec<f32> {
    (0..steps).map(|i| (((base + (i as f32 - 1.0) * 0.05) * 100.0).round() / 100.0).max(0.0)).collect()
}

// Seven-segment digits. Each segment is a box of its own and none touch, so a plate takes them all in one join.
//  a
// f b
//  g
// e c
//  d
const DIGITS: [u8; 10] = [0b0111111, 0b0000110, 0b1011011, 0b1001111, 0b1100110, 0b1101101, 0b1111101, 0b0000111, 0b1111111, 0b1101111];

/// The boxes of a label written in digits and a point (".15"), starting at `at` on the plate's top and standing `rise` up from it, in the plate's
/// plane x and y; `height` tall. Their feet are sunk a little into the plate so they join it.
fn label(text: &str, at: Vec3, height: f32, rise: f32) -> Vec<Solid> {
    let (t, g) = (height * 0.2, height * 0.04);
    let w = height * 0.6;
    let (lo, hi) = (at.z - 0.2, at.z + rise);
    let mut out = Vec::new();
    let mut x = at.x;
    for ch in text.chars() {
        let bx = |x0: f32, x1: f32, y0: f32, y1: f32, out: &mut Vec<Solid>| out.push(connectors::cuboid(Vec3::new(x0, at.y + y0, lo), Vec3::new(x1, at.y + y1, hi)));
        if ch == '.' {
            bx(x, x + t, 0.0, t, &mut out);
            x += t + height * 0.3;
            continue;
        }
        let Some(d) = ch.to_digit(10) else { continue };
        let on = DIGITS[d as usize];
        let (h, m) = (height, height * 0.5);
        // a, b, c, d, e, f, g
        if on & 1 != 0 {
            bx(x + t + g, x + w - t - g, h - t, h, &mut out);
        }
        if on & 2 != 0 {
            bx(x + w - t, x + w, m + g, h, &mut out);
        }
        if on & 4 != 0 {
            bx(x + w - t, x + w, 0.0, m - g, &mut out);
        }
        if on & 8 != 0 {
            bx(x + t + g, x + w - t - g, 0.0, t, &mut out);
        }
        if on & 16 != 0 {
            bx(x, x + t, 0.0, m - g, &mut out);
        }
        if on & 32 != 0 {
            bx(x, x + t, m + g, h, &mut out);
        }
        if on & 64 != 0 {
            bx(x + t + g, x + w - t - g, m - t * 0.5, m + t * 0.5, &mut out);
        }
        x += w + height * 0.3;
    }
    out
}

fn input_of(p: &Part) -> Input<'_> {
    Input { pos: &p.pos, tris: &p.tris, mask: &p.mask, hidden: &p.hidden, sets: &p.sets }
}

fn solid_part(s: Solid) -> Part {
    Part { pos: s.0, tris: s.1, ..Part::default() }
}

fn run(base: &Part, with: Vec<Solid>, op: Op, ctl: &Ctl, from: f32, to: f32) -> Result<Part, Stop> {
    if with.is_empty() {
        return Ok(base.clone());
    }
    let (pos, tris) = connectors::gather(with);
    Ok(boolean::run(&input_of(base), &Input { pos: &pos, tris: &tris, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op, seam_set: 0 }, &Ctl { say: &|f| (ctl.say)(from + (to - from) * f), cancel: ctl.cancel })?.part)
}

/// What a coupon is made of, in millimetres.
#[derive(Clone, Copy, Debug)]
pub struct CouponSpec {
    pub shape: Shape,
    pub radius: f32,
    pub length: f32,
    /// The clearance the middle of the row is at (the second step).
    pub base: f32,
    pub turn: f32,
    pub steps: usize,
}

/// A coupon in millimetres: two plates side by side in one object, one with a hole for each clearance (the shape's socket, grown by it) and
/// one with a peg for each (the shape's plug), each labelled with its clearance in hundredths of a millimetre. Print it once, press each
/// peg into its hole, and the step that goes in with a push is the clearance to use. Returns the part and the clearances it holds.
pub fn coupon(c: &CouponSpec, ctl: &Ctl) -> Result<(Part, Vec<f32>), Stop> {
    let clearances = coupon_clearances(c.base, c.steps);
    let s = Spec { shape: c.shape, radius: c.radius, length: c.length, clearance: 0.0, turn: c.turn };
    let reach = c.shape.reach() * (c.radius + clearances.iter().cloned().fold(0.0, f32::max)) + 1.5;
    let label_h = 4.5;
    // Wide enough for a label (a point and two digits are two heights across) and the connector's room.
    let pitch = (reach * 2.0 + 2.0).max(label_h * 2.0 + 4.0);
    let strip = label_h + 3.0;
    let slide = c.shape.slide();
    let width = pitch + strip;
    let long = pitch * c.steps as f32;
    // The holes' plate is as thick as the plug is long and a little over; the pegs' is thin.
    let (thick_a, thick_b) = ((c.length + 1.5).max(3.0), 2.0);
    let a0 = Vec3::ZERO;
    let b0 = Vec3::new(0.0, width + 6.0, 0.0);
    let plate_a = solid_part(connectors::cuboid(a0, a0 + Vec3::new(long, width, thick_a)));
    let plate_b = solid_part(connectors::cuboid(b0, b0 + Vec3::new(long, width, thick_b)));
    let (mut holes, mut pegs, mut marks_a, mut marks_b) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (i, &cl) in clearances.iter().enumerate() {
        let x = (i as f32 + 0.5) * pitch;
        let y = strip + pitch * 0.5;
        let sp = Spec { clearance: cl, ..s };
        if slide {
            // A groove from the label strip to the plate's far edge (open there, so the rail slides in), and a rail the length of most of a cell.
            let groove = connectors::groove(&sp, 0.0, width - strip + 2.0);
            holes.push(connectors::place(&groove, Vec3::new(x, strip, thick_a), Vec3::X, -Vec3::Z, Vec3::Y));
            let rail = connectors::rail(&sp, pitch * 0.3, pitch * 0.3);
            pegs.push(connectors::place(&rail, b0 + Vec3::new(x, strip + pitch * 0.5, thick_b), Vec3::X, Vec3::Z, Vec3::Y));
        } else {
            holes.push(connectors::place(&connectors::socket(&sp), Vec3::new(x, y, thick_a), Vec3::X, Vec3::Y, -Vec3::Z));
            pegs.push(connectors::place(&connectors::plug(&sp), b0 + Vec3::new(x, y, thick_b), Vec3::X, Vec3::Y, Vec3::Z));
        }
        let text = format!(".{:02}", (cl * 100.0).round() as i32);
        let at = |origin: Vec3, z: f32| Vec3::new(x - label_h, origin.y + 1.5, z);
        marks_a.extend(label(&text, at(a0, thick_a), label_h, 0.8));
        marks_b.extend(label(&text, at(b0, thick_b), label_h, 0.8));
    }
    (ctl.say)(0.05);
    let a = run(&plate_a, holes, Op::Subtract, ctl, 0.05, 0.3)?;
    let a = run(&a, marks_a, Op::Join, ctl, 0.3, 0.5)?;
    let b = run(&plate_b, pegs, Op::Join, ctl, 0.5, 0.7)?;
    let b = run(&b, marks_b, Op::Join, ctl, 0.7, 0.95)?;
    let (pos, tris) = connectors::gather(vec![(a.pos, a.tris), (b.pos, b.tris)]);
    Ok((Part { pos, tris, ..Part::default() }, clearances))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;

    fn closed(tris: &[[u32; 3]]) -> Result<(), String> {
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        for (&(a, b), &n) in &dir {
            if n != 1 || !dir.contains_key(&(b, a)) {
                return Err(format!("edge {a}->{b} used {n} times"));
            }
        }
        Ok(())
    }

    #[test]
    fn the_clearance_follows_the_printer() {
        let fdm = |nozzle| Fit { printer: Printer::Fdm, nozzle, layer: 0.2 }.clearance();
        assert_eq!((fdm(0.25), fdm(0.4), fdm(0.6)), (0.13, 0.2, 0.3));
        let resin = |layer| Fit { printer: Printer::Resin, nozzle: 0.4, layer }.clearance();
        assert_eq!((resin(0.025), resin(0.05), resin(0.1)), (0.13, 0.15, 0.2));
        assert!(fdm(0.8) > fdm(0.4) && resin(0.1) > resin(0.05));
    }

    #[test]
    fn a_coupon_steps_by_five_hundredths_with_the_second_at_the_base_and_never_below_nothing() {
        assert_eq!(coupon_clearances(0.15, 6), vec![0.10, 0.15, 0.20, 0.25, 0.30, 0.35]);
        assert_eq!(coupon_clearances(0.05, 4), vec![0.0, 0.05, 0.10, 0.15]);
    }

    #[test]
    fn a_coupon_is_two_closed_plates_with_a_hole_and_a_peg_for_each_step() {
        let cancel = AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        for shape in [Shape::Round, Shape::Hex, Shape::Dovetail] {
            let spec = CouponSpec { shape, radius: 2.0, length: 4.0, base: 0.15, turn: 0.0, steps: 4 };
            let (part, cl) = coupon(&spec, &ctl).unwrap_or_else(|e| panic!("{shape:?}: {e:?}"));
            assert_eq!(cl.len(), 4);
            closed(&part.tris).unwrap_or_else(|e| panic!("{shape:?}: {e}"));
            let solid: Solid = (part.pos.clone(), part.tris.clone());
            let v = connectors::volume(&solid);
            // Two plates less their holes plus their pegs and labels: it faces out.
            assert!(v > 0.0, "{shape:?} faces in");
        }
    }

    #[test]
    fn a_label_is_boxes_that_do_not_touch() {
        let boxes = label(".05", Vec3::ZERO, 3.6, 0.5);
        // A point and a zero (six segments) and a five (five).
        assert_eq!(boxes.len(), 1 + 6 + 5);
        let bounds: Vec<(Vec3, Vec3)> = boxes.iter().map(|b| (b.0.iter().fold(Vec3::MAX, |a, p| a.min(*p)), b.0.iter().fold(Vec3::MIN, |a, p| a.max(*p)))).collect();
        for i in 0..bounds.len() {
            for j in i + 1..bounds.len() {
                let (a, b) = (bounds[i], bounds[j]);
                let apart = a.1.x < b.0.x || b.1.x < a.0.x || a.1.y < b.0.y || b.1.y < a.0.y;
                assert!(apart, "boxes {i} and {j} touch");
            }
        }
    }
}
