//! How the model is shown: the looks (studio clay, five matcaps, zebra), the black silhouette and
//! the wireframe. None of it changes the model; it's three numbers in the shader's globals.
//!
//! A **matcap** is a picture of a lit ball. The shader looks up each pixel by which way its
//! surface faces the screen, so a model takes on the ball's light and material with no lights of
//! its own to place. Barro makes its matcaps itself at start-up (`matcap_pixels`), so there are no
//! image files to ship and no licence to carry.

/// The ways to light the model. Studio clay is lit in the shader; the matcaps are read from a ball
/// picture; zebra reflects stripes, to show where a surface bends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    Studio,
    Terracotta,
    Chavant,
    WarmClay,
    Ceramic,
    DarkWax,
    Zebra,
    /// A model painted somewhere else, as it was painted (`skin.rs`); anything unpainted is studio clay.
    Painted,
}

impl Look {
    pub const ALL: [Look; 8] = [Look::Studio, Look::Terracotta, Look::Chavant, Look::WarmClay, Look::Ceramic, Look::DarkWax, Look::Zebra, Look::Painted];
    /// How many of them are matcaps (the layers of the matcap texture).
    pub const MATCAPS: usize = 5;

    pub fn name(self) -> &'static str {
        match self {
            Look::Studio => "Studio clay",
            Look::Terracotta => "Terracotta",
            Look::Chavant => "Chavant grey",
            Look::WarmClay => "Warm clay",
            Look::Ceramic => "Glossy ceramic",
            Look::DarkWax => "Dark wax",
            Look::Zebra => "Zebra stripes",
            Look::Painted => "Painted",
        }
    }

    /// What it's for, for the menu's hover text.
    pub fn about(self) -> &'static str {
        match self {
            Look::Studio => "Soft studio light that turns with the view, with creases darkened",
            Look::Terracotta => "Matte fired clay, warm and forgiving",
            Look::Chavant => "The grey-green modelling clay sculptors use for maquettes",
            Look::WarmClay => "Pale, soft clay with gentle shadows",
            Look::Ceramic => "Glossy white with window reflections: lumps and dents show up in the highlights",
            Look::DarkWax => "Dark wax lit from the side: silhouettes and ridges stand out",
            Look::Zebra => "Stripes reflected off the surface: they bend where the surface does and break where it kinks",
            Look::Painted => "A model painted in Umber, shown as painted: its colour, roughness, metal and normal maps under the studio light. Clay with no painting stays studio clay",
        }
    }

    /// The name `BARRO_LOOK` takes for it.
    pub fn slug(self) -> &'static str {
        match self {
            Look::Studio => "studio",
            Look::Terracotta => "terracotta",
            Look::Chavant => "chavant",
            Look::WarmClay => "clay",
            Look::Ceramic => "ceramic",
            Look::DarkWax => "wax",
            Look::Zebra => "zebra",
            Look::Painted => "painted",
        }
    }

    /// The next look round the list, or the one before with `back`.
    pub fn step(self, back: bool) -> Look {
        let n = Look::ALL.len();
        let i = Look::ALL.iter().position(|l| *l == self).unwrap_or(0);
        Look::ALL[(i + if back { n - 1 } else { 1 }) % n]
    }

    pub fn is_matcap(self) -> bool {
        self.shader_mode() == 1.0
    }

    /// The shader's shading mode: 0 studio, 1 matcap, 3 zebra (2 is the silhouette).
    fn shader_mode(self) -> f32 {
        match self {
            Look::Studio | Look::Painted => 0.0,
            Look::Zebra => 3.0,
            _ => 1.0,
        }
    }

    /// Which layer of the matcap texture this look reads.
    fn layer(self) -> f32 {
        match self {
            Look::Terracotta => 0.0,
            Look::Chavant => 1.0,
            Look::WarmClay => 2.0,
            Look::Ceramic => 3.0,
            Look::DarkWax => 4.0,
            _ => 0.0,
        }
    }
}

/// What the view shows now.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    pub look: Look,
    /// The model pure black against a light ground, to judge its outline.
    pub silhouette: bool,
    /// The triangles' edges over the model; they fade out where triangles get tiny.
    pub wire: bool,
    /// A small black silhouette of the whole model in the view's corner (`corner.rs`), turned with the view.
    pub corner: bool,
}

impl Default for View {
    fn default() -> View {
        View { look: Look::Studio, silhouette: false, wire: false, corner: false }
    }
}

/// The light ground behind a silhouette, as an sRGB grey.
pub const SILHOUETTE_GROUND: u8 = 232;

impl View {
    /// `BARRO_LOOK=ceramic`, `BARRO_LOOK=zebra+wire`, `BARRO_LOOK=silhouette`, `BARRO_LOOK=studio+corner`: opens in that view,
    /// for the bench and the captures. Anything it doesn't know is ignored.
    pub fn from_env() -> View {
        std::env::var("BARRO_LOOK").map_or(View::default(), |s| View::parse(&s))
    }

    pub fn parse(s: &str) -> View {
        let mut v = View::default();
        for part in s.split('+').map(|p| p.trim().to_lowercase()) {
            match part.as_str() {
                "wire" => v.wire = true,
                "silhouette" => v.silhouette = true,
                "corner" => v.corner = true,
                p => {
                    if let Some(l) = Look::ALL.iter().find(|l| l.slug() == p) {
                        v.look = *l;
                    }
                }
            }
        }
        v
    }

    /// The shader's view numbers: shading mode, matcap layer, wireframe on, the painted look on (an object with no paint is drawn as studio clay).
    pub fn shader_numbers(&self) -> [f32; 4] {
        let mode = if self.silhouette { 2.0 } else { self.look.shader_mode() };
        [mode, self.look.layer(), if self.wire { 1.0 } else { 0.0 }, if self.look == Look::Painted { 1.0 } else { 0.0 }]
    }
}

pub const MATCAP_SIZE: u32 = 256;

/// One matcap's material and light. Colours are sRGB as an artist would pick them.
struct Material {
    base: [f32; 3],
    /// How far light wraps round past the terminator: 0 is hard, 1 is very soft.
    wrap: f32,
    key: f32,
    fill: f32,
    /// Sky and ground ambient, as sRGB greys times their tint.
    sky: [f32; 3],
    ground: [f32; 3],
    spec: f32,
    shine: f32,
    /// Reflected window light, for the glossy looks.
    window: f32,
    rim: f32,
}

fn material(look: Look) -> Material {
    match look {
        Look::Terracotta => Material { base: [0.78, 0.40, 0.27], wrap: 0.25, key: 0.95, fill: 0.22, sky: [0.30, 0.30, 0.33], ground: [0.30, 0.17, 0.12], spec: 0.05, shine: 14.0, window: 0.0, rim: 0.10 },
        Look::Chavant => Material { base: [0.60, 0.63, 0.58], wrap: 0.15, key: 0.95, fill: 0.20, sky: [0.30, 0.32, 0.33], ground: [0.20, 0.20, 0.18], spec: 0.18, shine: 40.0, window: 0.0, rim: 0.08 },
        Look::WarmClay => Material { base: [0.88, 0.72, 0.58], wrap: 0.5, key: 0.85, fill: 0.30, sky: [0.38, 0.38, 0.40], ground: [0.32, 0.24, 0.18], spec: 0.04, shine: 12.0, window: 0.0, rim: 0.12 },
        Look::Ceramic => Material { base: [0.93, 0.94, 0.96], wrap: 0.1, key: 0.80, fill: 0.15, sky: [0.34, 0.37, 0.42], ground: [0.16, 0.15, 0.15], spec: 0.9, shine: 220.0, window: 1.0, rim: 0.0 },
        _ => Material { base: [0.20, 0.17, 0.19], wrap: 0.05, key: 0.80, fill: 0.0, sky: [0.07, 0.07, 0.09], ground: [0.03, 0.03, 0.03], spec: 0.55, shine: 60.0, window: 0.35, rim: 0.55 },
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn norm(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The matcap's colour (linear) for a surface facing `n`, seen from straight on.
fn shade(m: &Material, n: [f32; 3]) -> [f32; 3] {
    let key_dir = norm([-0.45, 0.6, 0.65]);
    let fill_dir = norm([0.7, 0.1, 0.4]);
    let wrapped = |l: [f32; 3]| ((dot(n, l) + m.wrap) / (1.0 + m.wrap)).clamp(0.0, 1.0);
    let key = wrapped(key_dir) * m.key;
    let fill = wrapped(fill_dir) * m.fill;
    let sky_t = 0.5 + 0.5 * n[1];
    // Reflection of the viewer in the surface, for the glossy parts.
    let r = [2.0 * n[2] * n[0], 2.0 * n[2] * n[1], 2.0 * n[2] * n[2] - 1.0];
    let h = norm([key_dir[0], key_dir[1], key_dir[2] + 1.0]);
    let spec = dot(n, h).max(0.0).powf(m.shine) * m.spec;
    // A big window up and to the left, a thin strip to the right, and a dim floor.
    let window = if m.window > 0.0 {
        let big = smooth(-0.85, -0.7, r[0]) * (1.0 - smooth(-0.15, 0.0, r[0])) * smooth(0.15, 0.3, r[1]) * (1.0 - smooth(0.8, 0.9, r[1]));
        let strip = smooth(0.55, 0.62, r[0]) * (1.0 - smooth(0.7, 0.78, r[0])) * smooth(-0.3, -0.2, r[1]) * (1.0 - smooth(0.5, 0.6, r[1]));
        (big * 0.95 + strip * 0.5) * m.window
    } else {
        0.0
    };
    let fresnel = (1.0 - n[2].max(0.0)).powi(3);
    let mut out = [0.0; 3];
    for c in 0..3 {
        let base = srgb_to_linear(m.base[c]);
        let amb = srgb_to_linear(m.ground[c]) * (1.0 - sky_t) + srgb_to_linear(m.sky[c]) * sky_t;
        let tint = [1.0, 0.96, 0.9][c];
        let cool = [0.8, 0.88, 1.0][c];
        out[c] = base * (amb + key * tint + fill * cool) + spec + window * 0.9 + fresnel * m.rim * [0.9, 0.95, 1.0][c];
    }
    out
}

/// A matcap as sRGB RGBA bytes, `MATCAP_SIZE` square. Pixels outside the ball take the ball's edge,
/// so a surface turned away from the screen reads the rim rather than a hole.
pub fn matcap_pixels(look: Look) -> Vec<u8> {
    let m = material(look);
    let s = MATCAP_SIZE as usize;
    let mut out = Vec::with_capacity(s * s * 4);
    for y in 0..s {
        for x in 0..s {
            let u = (x as f32 + 0.5) / s as f32 * 2.0 - 1.0;
            let v = 1.0 - (y as f32 + 0.5) / s as f32 * 2.0;
            let d = (u * u + v * v).sqrt();
            let (u, v) = if d > 0.999 { (u / d * 0.999, v / d * 0.999) } else { (u, v) };
            let z = (1.0 - u * u - v * v).max(0.0).sqrt();
            let c = shade(&m, [u, v, z]);
            out.extend(c.iter().map(|c| (linear_to_srgb(*c) * 255.0).round() as u8));
            out.push(255);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(px: &[u8], u: f32, v: f32) -> [u8; 3] {
        let s = MATCAP_SIZE as f32;
        let (x, y) = (((u * 0.5 + 0.5) * s) as usize, ((0.5 - v * 0.5) * s) as usize);
        let i = (y * MATCAP_SIZE as usize + x) * 4;
        [px[i], px[i + 1], px[i + 2]]
    }

    fn luma(c: [u8; 3]) -> f32 {
        0.3 * c[0] as f32 + 0.59 * c[1] as f32 + 0.11 * c[2] as f32
    }

    #[test]
    fn looks_cycle_through_all_and_back() {
        let mut l = Look::Studio;
        for _ in 0..Look::ALL.len() {
            l = l.step(false);
        }
        assert_eq!(l, Look::Studio);
        assert_eq!(Look::Studio.step(true), Look::Painted);
        assert_eq!(Look::Painted.step(false), Look::Studio);
    }

    #[test]
    fn the_painted_look_is_studio_shading_with_the_painted_flag_on() {
        let painted = View::parse("painted").shader_numbers();
        assert_eq!((painted[0], painted[3]), (0.0, 1.0));
        assert_eq!(View::parse("studio").shader_numbers()[3], 0.0);
        assert!(!Look::Painted.is_matcap());
    }

    #[test]
    fn matcap_layers_are_the_first_five_looks() {
        let layers: Vec<f32> = Look::ALL.iter().filter(|l| l.is_matcap()).map(|l| l.layer()).collect();
        assert_eq!(layers, vec![0.0, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(layers.len(), Look::MATCAPS);
    }

    #[test]
    fn view_reads_from_a_name() {
        let v = View::parse("Ceramic+wire");
        assert_eq!((v.look, v.wire, v.silhouette), (Look::Ceramic, true, false));
        assert!(View::parse("studio+corner").corner && !View::parse("ceramic").corner);
        let v = View::parse("silhouette");
        assert!(v.silhouette && !v.wire && v.look == Look::Studio);
        assert_eq!(View::parse("nonsense"), View::default());
    }

    #[test]
    fn shader_numbers_say_what_is_on() {
        assert_eq!(View::default().shader_numbers(), [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(View { look: Look::Ceramic, silhouette: false, wire: true, corner: false }.shader_numbers(), [1.0, 3.0, 1.0, 0.0]);
        assert_eq!(View { look: Look::Zebra, silhouette: true, wire: false, corner: false }.shader_numbers()[0], 2.0);
        assert_eq!(View { look: Look::Zebra, silhouette: false, wire: false, corner: false }.shader_numbers()[0], 3.0);
    }

    #[test]
    fn each_matcap_is_full_size_opaque_and_different() {
        let all: Vec<Vec<u8>> = Look::ALL.iter().filter(|l| l.is_matcap()).map(|l| matcap_pixels(*l)).collect();
        for px in &all {
            assert_eq!(px.len(), (MATCAP_SIZE * MATCAP_SIZE * 4) as usize);
            assert!(px.chunks(4).all(|p| p[3] == 255));
        }
        for i in 0..all.len() {
            for j in i + 1..all.len() {
                assert_ne!(all[i], all[j]);
            }
        }
    }

    #[test]
    fn the_light_comes_from_up_left_so_that_side_is_brighter() {
        for look in [Look::Terracotta, Look::Chavant, Look::WarmClay] {
            let px = matcap_pixels(look);
            assert!(luma(at(&px, -0.4, 0.5)) > luma(at(&px, 0.5, -0.5)), "{look:?}");
        }
    }

    #[test]
    fn ceramic_has_the_brightest_highlights_and_wax_is_the_darkest() {
        let peak = |l| matcap_pixels(l).chunks(4).map(|p| luma([p[0], p[1], p[2]])).fold(0.0, f32::max);
        // The middle of the ball only: the corners outside it hold the rim.
        let mean = |l| {
            let px = matcap_pixels(l);
            let c = MATCAP_SIZE as usize / 2;
            let inside: Vec<f32> = (0..px.len() / 4).filter(|i| ((i % 256).abs_diff(c)).pow(2) + ((i / 256).abs_diff(c)).pow(2) < (c * 7 / 10).pow(2)).map(|i| luma([px[i * 4], px[i * 4 + 1], px[i * 4 + 2]])).collect();
            inside.iter().sum::<f32>() / inside.len() as f32
        };
        assert!(peak(Look::Ceramic) > 240.0);
        assert!(mean(Look::DarkWax) < mean(Look::Terracotta) * 0.6);
        assert!(mean(Look::DarkWax) < mean(Look::Chavant) * 0.6);
    }

    #[test]
    fn outside_the_ball_takes_the_edge_not_a_hole() {
        let px = matcap_pixels(Look::Terracotta);
        let corner = at(&px, -0.99, 0.99);
        assert!(corner.iter().any(|c| *c > 0));
    }
}
