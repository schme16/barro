// A reference picture: a textured square laid on an axis plane (see `refpics.rs`), blended over what is behind it.
// It is four points drawn as a strip, placed from the middle and two half-edges, so it needs no vertex buffer.

struct Quad {
    view_proj: mat4x4<f32>,
    // xyz: the picture's middle in the world
    middle: vec4<f32>,
    // xyz: half its width as a world vector (turned over when it is flipped)
    across: vec4<f32>,
    // xyz: half its height as a world vector
    up: vec4<f32>,
    // x: how strongly it shows
    alpha: vec4<f32>,
};

@group(0) @binding(0) var<uniform> q: Quad;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var picture_sampler: sampler;

struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> Out {
    // The strip's corners: (-1, -1), (1, -1), (-1, 1), (1, 1).
    let c = vec2<f32>(f32(i & 1u) * 2.0 - 1.0, f32(i >> 1u) * 2.0 - 1.0);
    let world = q.middle.xyz + q.across.xyz * c.x + q.up.xyz * c.y;
    var o: Out;
    o.pos = q.view_proj * vec4<f32>(world, 1.0);
    // The picture's first row is the top.
    o.uv = vec2<f32>(c.x * 0.5 + 0.5, 0.5 - c.y * 0.5);
    return o;
}

@fragment
fn fs_main(in: Out) -> @location(0) vec4<f32> {
    let t = textureSample(picture, picture_sampler, in.uv);
    return vec4<f32>(t.rgb, t.a * q.alpha.x);
}
