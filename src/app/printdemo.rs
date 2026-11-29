//! Models for the print captures and the bench: `BARRO_PRINTDEMO=check` opens on a model with one of each trouble the print check looks for
//! (a hole, a thin shell, a fin that isn't manifold, triangles flipped, two solids pushed through one another), `egg` on a closed egg to split
//! and key, and `ball` on a closed ball to hollow. Each is 1 across in its own units and the object is scaled up so that it is millimetres in a
//! real size (the checks divide by the scale, so this covers that too).

use glam::{Affine3A, Vec3};

use crate::mesh::SculptMesh;

pub struct Demo {
    pub mesh: SculptMesh,
    /// How many millimetres one of the mesh's units is.
    pub scale: f32,
}

fn ball(level: u32, r: f32, at: Vec3, stretch: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let m = SculptMesh::icosphere(level, r);
    (m.pos.iter().map(|p| *p * stretch + at).collect(), m.tris.to_vec())
}

fn add(into: &mut (Vec<Vec3>, Vec<[u32; 3]>), part: (Vec<Vec3>, Vec<[u32; 3]>)) {
    let base = into.0.len() as u32;
    into.0.extend(part.0);
    into.1.extend(part.1.into_iter().map(|t| t.map(|v| v + base)));
}

pub fn from_env() -> Option<Demo> {
    let which = std::env::var("BARRO_PRINTDEMO").ok()?;
    let (pos, tris, scale) = match which.as_str() {
        "check" => {
            let mut all = (Vec::new(), Vec::new());
            // The body, with a hole in it near the top.
            let (bp, mut bt) = ball(5, 1.0, Vec3::ZERO, Vec3::ONE);
            let hole = Vec3::new(0.55, 0.75, 0.3).normalize();
            bt.retain(|t| bp[t[0] as usize].normalize().dot(hole) < 0.985);
            // A fin: a third triangle on one edge.
            let mut bp2 = bp.clone();
            let e = bt[bt.len() / 3];
            bp2.push(bp[e[0] as usize] * 1.5 + Vec3::new(0.0, 0.0, 0.2));
            bt.push([e[0], e[1], bp2.len() as u32 - 1]);
            add(&mut all, (bp2, bt));
            // A cup: a shell 0.6 mm thick (0.024 of 25 mm) of an outer and an inner ball, the inner turned inside out.
            let (op, ot) = ball(4, 0.5, Vec3::new(1.9, 0.0, 0.0), Vec3::ONE);
            let (ip, it) = ball(4, 0.5 - 0.024, Vec3::new(1.9, 0.0, 0.0), Vec3::ONE);
            let n = op.len() as u32;
            let mut cp = op;
            cp.extend(ip);
            let mut ct = ot;
            ct.extend(it.iter().map(|t| [t[0] + n, t[2] + n, t[1] + n]));
            add(&mut all, (cp, ct));
            // Two solids through one another: a lumpy ball and an egg, with a few triangles of the egg turned the wrong way.
            add(&mut all, ball(4, 0.45, Vec3::new(-1.7, 0.0, 0.0), Vec3::ONE));
            let (mut gp, mut gt) = ball(4, 0.4, Vec3::new(-1.45, 0.15, 0.0), Vec3::new(1.0, 1.4, 1.0));
            for k in 0..8 {
                let i = gt.len() / 2 + k * 3;
                gt[i].swap(1, 2);
            }
            gp.shrink_to_fit();
            add(&mut all, (gp, gt));
            (all.0, all.1, 25.0)
        }
        "egg" => {
            let (p, t) = ball(5, 1.0, Vec3::ZERO, Vec3::new(0.8, 1.2, 0.8));
            (p, t, 28.0)
        }
        "ball" => {
            let (p, t) = ball(5, 1.0, Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0));
            (p, t, 30.0)
        }
        _ => return None,
    };
    Some(Demo { mesh: SculptMesh::new(pos, tris), scale })
}

impl Demo {
    pub fn object(&self) -> Affine3A {
        Affine3A::from_scale(Vec3::splat(self.scale))
    }
}
