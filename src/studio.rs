//! The studio a painted model is lit by: one soft box, up and to the left in front of the camera, and a sky that is brighter overhead and warmer below.
//!
//! The painted look (`shaders/clay.wgsl`) and the ray-traced picture (`shaders/trace.wgsl`) both take their light from here, so a picture saved the
//! way the view draws it and one that is ray-traced show the same light on the same paint; the traced one adds the shadows and the bounces. The numbers
//! are in Rust and reach both shaders as constants at the top of their source (`wgsl`), so there is one place to change them.

/// The cosine of the soft box's half angle (about 23 degrees).
pub const KEY_COS: f32 = 0.92;
/// The soft box's radiance, which gives the studio's key (about 0.85 of the light on the clay, face on).
pub const KEY_RADIANCE: [f32; 3] = [5.4, 5.2, 4.9];
/// The way to the soft box in the camera's own space: right, up, towards the viewer. Fixed to the camera, so the light turns with the view.
pub const KEY_VIEW: [f32; 3] = [-0.45, 0.6, 0.65];
/// The sky below the camera's horizon and overhead (the colour mixes between them by how far up a direction points), and what both are scaled by.
pub const SKY_LOW: [f32; 3] = [0.20, 0.17, 0.15];
pub const SKY_HIGH: [f32; 3] = [0.34, 0.35, 0.38];
pub const SKY_SCALE: f32 = 0.95;

/// The studio as WGSL constants and the sky as a function (`studio_sky(k)`, k from 0 straight down to 1 straight up), for the top of a shader's source.
pub fn wgsl() -> String {
    let v3 = |v: [f32; 3]| format!("vec3<f32>({:?}, {:?}, {:?})", v[0], v[1], v[2]);
    format!(
        "const STUDIO_KEY_COS: f32 = {:?};\nconst STUDIO_KEY_RADIANCE: vec3<f32> = {};\nconst STUDIO_KEY_VIEW: vec3<f32> = {};\nconst STUDIO_SKY_LOW: vec3<f32> = {};\nconst STUDIO_SKY_HIGH: vec3<f32> = {};\nconst STUDIO_SKY_SCALE: f32 = {:?};\nfn studio_sky(k: f32) -> vec3<f32> {{ return mix(STUDIO_SKY_LOW, STUDIO_SKY_HIGH, k) * STUDIO_SKY_SCALE; }}\n",
        KEY_COS,
        v3(KEY_RADIANCE),
        v3(KEY_VIEW),
        v3(SKY_LOW),
        v3(SKY_HIGH),
        SKY_SCALE
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_constants_reach_the_shaders_as_numbers_wgsl_reads() {
        let s = wgsl();
        assert!(s.contains("const STUDIO_KEY_COS: f32 = 0.92;"), "{s}");
        assert!(s.contains("vec3<f32>(5.4, 5.2, 4.9)"), "{s}");
        assert!(s.contains("vec3<f32>(-0.45, 0.6, 0.65)"), "{s}");
    }
}
