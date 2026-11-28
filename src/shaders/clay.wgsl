// The sculpting view: a soft studio clay, lit in view space so the light turns with the camera
// and the shape always reads, the way sculpting apps show unpainted clay.

struct Globals {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    // rgb: clay colour
    clay: vec4<f32>,
    // x: cavity strength, y: rim strength, z: how the mask looks
    look: vec4<f32>,
    // x: shading (0 studio, 1 matcap, 2 silhouette, 3 zebra), y: matcap layer, z: wireframe on
    show: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var matcaps: texture_2d_array<f32>;
@group(0) @binding(2) var matcap_sampler: sampler;

// The wireframe's draw reads the mesh itself (the vertices and triangles as raw words), so each
// corner of a triangle knows which corner it is.
@group(1) @binding(0) var<storage, read> verts: array<u32>;
@group(1) @binding(1) var<storage, read> tris: array<u32>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) n_view: vec3<f32>,
    @location(1) p_view: vec3<f32>,
    @location(2) mask: f32,
};

@vertex
fn vs_main(@location(0) pos: vec3<f32>, @location(1) nrm: vec4<f32>) -> VsOut {
    var o: VsOut;
    o.clip = g.view_proj * vec4<f32>(pos, 1.0);
    o.n_view = (g.view * vec4<f32>(nrm.xyz, 0.0)).xyz;
    o.p_view = (g.view * vec4<f32>(pos, 1.0)).xyz;
    o.mask = clamp(nrm.w, 0.0, 1.0);
    return o;
}

// The colour a masked patch moves towards, by the mask look in the settings.
fn mask_colour() -> vec3<f32> {
    if g.look.z < 0.5 {
        return vec3<f32>(0.14, 0.14, 0.16);
    } else if g.look.z < 1.5 {
        return vec3<f32>(0.22, 0.34, 0.58);
    }
    return vec3<f32>(0.80, 0.82, 0.86);
}

// The colour of the surface at a pixel, for whichever look is on.
fn shade(n_in: vec3<f32>, p_view: vec3<f32>, mask: f32, front: bool) -> vec3<f32> {
    var n = normalize(n_in);
    if !front { n = -n; }
    let mode = g.show.x;

    // The silhouette is the model's outline and nothing else.
    if mode > 1.5 && mode < 2.5 {
        return vec3<f32>(0.0);
    }

    let v = normalize(-p_view);

    // Fine-detail darkening from how fast the normal bends across the screen: creases and
    // pores read without a separate occlusion pass.
    let curve = length(fwidth(n));
    let cavity = 1.0 - clamp(curve * g.look.x, 0.0, 0.45);

    // Zebra: stripes reflected off the surface, fixed in the world, so they slide as you turn
    // the model and bend where the surface bends.
    if mode > 2.5 {
        let r_view = reflect(-v, n);
        let r = transpose(mat3x3<f32>(g.view[0].xyz, g.view[1].xyz, g.view[2].xyz)) * r_view;
        let s = dot(r, normalize(vec3<f32>(0.35, 0.9, 0.25))) * 5.0;
        let w = max(fwidth(s), 0.0001);
        // A square wave, softened over the width of a pixel so it doesn't shimmer.
        let tri = abs(fract(s) - 0.5) * 2.0;
        let band = smoothstep(0.5 - w, 0.5 + w, tri);
        return mix(vec3<f32>(0.015), vec3<f32>(0.85), band);
    }

    // A matcap: the picture of a lit ball, read where the surface faces.
    if mode > 0.5 {
        let uv = vec2<f32>(n.x * 0.5 + 0.5, 0.5 - n.y * 0.5);
        let c = textureSampleLevel(matcaps, matcap_sampler, uv, i32(g.show.y + 0.5), 0.0).rgb;
        let lit = c * mix(1.0, cavity, 0.6);
        // A masked patch goes towards the mask's colour and keeps the matcap's shading.
        return mix(lit, mask_colour() * (0.3 + dot(lit, vec3<f32>(0.3, 0.59, 0.11))), mask * 0.85);
    }

    // Key from up-left in front, a cool fill from the right, warm bounce from below.
    let key_dir = normalize(vec3<f32>(-0.45, 0.6, 0.65));
    let fill_dir = normalize(vec3<f32>(0.7, 0.1, 0.4));
    let key = max(dot(n, key_dir), 0.0);
    let fill = max(dot(n, fill_dir), 0.0) * 0.28;
    let sky = 0.5 + 0.5 * n.y;
    let ambient = mix(vec3<f32>(0.20, 0.17, 0.15), vec3<f32>(0.30, 0.31, 0.34), sky);

    let h = normalize(key_dir + v);
    let spec = pow(max(dot(n, h), 0.0), 48.0) * 0.18;
    let rim = pow(1.0 - max(dot(n, v), 0.0), 3.0) * g.look.y;

    // Masked clay: the colour moves towards the mask's own and loses its shine, while the shading
    // stays, so a masked shape still reads as a shape.
    var base = g.clay.rgb;
    let m = mask;
    if g.look.z < 0.5 {
        base = mix(base, vec3<f32>(0.14, 0.14, 0.16), m * 0.92);
    } else if g.look.z < 1.5 {
        base = mix(base, vec3<f32>(0.22, 0.34, 0.58), m * 0.88);
    } else {
        base = mix(base, vec3<f32>(0.80, 0.82, 0.86), m * 0.85);
    }
    let shine = 1.0 - 0.7 * m;
    return base * (ambient + key * vec3<f32>(1.0, 0.96, 0.9) * 0.85 + fill * vec3<f32>(0.8, 0.88, 1.0)) * cavity
        + vec3<f32>(spec) * shine + vec3<f32>(rim * 0.35) * shine;
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return vec4<f32>(shade(in.n_view, in.p_view, in.mask, front), 1.0);
}

struct WireOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) n_view: vec3<f32>,
    @location(1) p_view: vec3<f32>,
    @location(2) bary: vec3<f32>,
    @location(3) mask: f32,
};

// The same vertex stage as `vs_main`, but reading the mesh from storage: vertex `i` of the draw is
// corner `i % 3` of triangle `i / 3`.
@vertex
fn vs_wire(@builtin(vertex_index) vi: u32) -> WireOut {
    let b = tris[vi] * 5u;
    let pos = vec3<f32>(bitcast<f32>(verts[b]), bitcast<f32>(verts[b + 1u]), bitcast<f32>(verts[b + 2u]));
    let nxy = unpack2x16snorm(verts[b + 3u]);
    let nz = unpack2x16snorm(verts[b + 4u]).x;
    var o: WireOut;
    o.clip = g.view_proj * vec4<f32>(pos, 1.0);
    o.n_view = (g.view * vec4<f32>(nxy, nz, 0.0)).xyz;
    o.p_view = (g.view * vec4<f32>(pos, 1.0)).xyz;
    let corner = vi % 3u;
    o.mask = clamp(unpack2x16snorm(verts[b + 4u]).y, 0.0, 1.0);
    o.bary = vec3<f32>(f32(corner == 0u), f32(corner == 1u), f32(corner == 2u));
    return o;
}

@fragment
fn fs_wire(in: WireOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let lit = shade(in.n_view, in.p_view, in.mask, front);
    // How many pixels across the triangle is at its narrowest. Edges are one pixel wide, so as
    // triangles shrink towards that the lines would cover the model: they fade out instead.
    let d = fwidth(in.bary);
    let narrow = 1.0 / max(max(d.x, d.y), max(d.z, 0.0001));
    let fade = smoothstep(2.5, 5.0, narrow);
    let e = smoothstep(vec3<f32>(0.0), d * 1.6, in.bary);
    let edge = 1.0 - min(e.x, min(e.y, e.z));
    // Dark lines on lit surfaces; pale lines on the black ones (the silhouette, dark wax).
    let dark_model = (g.show.x > 1.5 && g.show.x < 2.5) || (g.show.x > 0.5 && g.show.x < 1.5 && g.show.y > 3.5);
    let line = select(vec3<f32>(0.03, 0.03, 0.035), vec3<f32>(0.9, 0.92, 0.95), dark_model);
    // On the silhouette the lines are the only thing inside the outline to see.
    return vec4<f32>(mix(lit, line, edge * fade * 0.9), 1.0);
}
