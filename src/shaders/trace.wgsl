// The ray-traced picture: a path tracer over a bounding volume hierarchy of the model's triangles (see `raytrace.rs` for the tree, `tracer.rs`
// for how it is run). Each dispatch adds one sample to each pixel of a few rows; the sums are kept in `accum` and divided by the number of samples
// when the picture is shown (`preview`) or saved (`finish`).
//
// The light is the studio's: a soft box up and to the left in front of the camera (sampled directly, so its shadows are soft and clean), and a
// sky that is brighter overhead and warmer below (found by the rays that leave the model, so the clay is occluded where it is tucked in).
// The clay is a diffuse base with a little gloss; where the model has paint (colour, roughness and metalness a point) that is used instead.

struct Params {
    // xyz: the eye; w: 1 for an orthographic view.
    eye: vec4<f32>,
    // xyz: the camera's right; w: the half width of the view at one unit (perspective: tan(fov / 2) times the aspect) or in the scene's units (orthographic).
    right: vec4<f32>,
    up: vec4<f32>,
    fwd: vec4<f32>,
    // The picture's width and height, the first row of the band being traced, how many rows it has.
    size: vec4<u32>,
    // This sample's number, the first and last row of the slice (in the band), the flags (1: painted, 2: nothing behind).
    run: vec4<u32>,
    // The look's clay: colour, roughness.
    clay: vec4<f32>,
    // metalness, the share of bounces that go to the gloss, the radius of the scene, how many samples are in the sums.
    mat: vec4<f32>,
    // The colour behind the model.
    ground: vec4<f32>,
    // The way to the soft box (world), and the cosine of its half angle.
    key: vec4<f32>,
    // The soft box's radiance, and the sky's up.
    light: vec4<f32>,
    sky_up: vec4<f32>,
    // The size of the preview.
    prev: vec4<u32>,
    // x: the smooth angle in radians (0 is off): see `smooth.rs`.
    crease: vec4<f32>,
}

struct Node {
    lo: vec3<f32>,
    a: u32,
    hi: vec3<f32>,
    b: u32,
}

@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read> nodes: array<Node>;
@group(0) @binding(2) var<storage, read> tris: array<u32>;
@group(0) @binding(3) var<storage, read> pos: array<f32>;
@group(0) @binding(4) var<storage, read> nrm: array<f32>;
@group(0) @binding(5) var<storage, read> paint: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> accum: array<vec4<f32>>;
@group(0) @binding(7) var<storage, read_write> pixels: array<u32>;
@group(0) @binding(8) var preview_tex: texture_storage_2d<rgba8unorm, write>;
// A model painted somewhere else (`skin.rs`): the UVs of each triangle's corners, and the maps, a layer to a material (a triangle's layer is its fourth word in `tris`,
// counting from 1; 0 is no paint). The base colour is an sRGB texture, so the card gives it back in linear light.
@group(0) @binding(9) var<storage, read> corner_uv: array<vec2<f32>>;
@group(1) @binding(0) var skin_albedo: texture_2d_array<f32>;
@group(1) @binding(1) var skin_orm: texture_2d_array<f32>;
@group(1) @binding(2) var skin_normal: texture_2d_array<f32>;
@group(1) @binding(3) var skin_sampler: sampler;

const PI: f32 = 3.14159265;
const NONE: u32 = 0xffffffffu;
const DEPTH: u32 = 4u;
const FAR: f32 = 1e30;

var<private> rng: u32;

fn pcg(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

fn rnd() -> f32 {
    rng = pcg(rng);
    return f32(rng >> 8u) / 16777216.0;
}

fn vpos(i: u32) -> vec3<f32> {
    return vec3<f32>(pos[3u * i], pos[3u * i + 1u], pos[3u * i + 2u]);
}

fn vnrm(i: u32) -> vec3<f32> {
    return vec3<f32>(nrm[3u * i], nrm[3u * i + 1u], nrm[3u * i + 2u]);
}

fn safe_inv(d: vec3<f32>) -> vec3<f32> {
    let s = select(vec3<f32>(1e-20), d, abs(d) > vec3<f32>(1e-20));
    return 1.0 / s;
}

// How far along the ray the box starts, or FAR when it misses (or starts past `tmax`).
fn box_t(n: Node, o: vec3<f32>, inv: vec3<f32>, tmax: f32) -> f32 {
    let t0 = (n.lo - o) * inv;
    let t1 = (n.hi - o) * inv;
    let lo = min(t0, t1);
    let hi = max(t0, t1);
    let near = max(max(lo.x, lo.y), max(lo.z, 0.0));
    let far = min(min(hi.x, hi.y), min(hi.z, tmax));
    return select(FAR, near, near <= far);
}

struct Hit {
    t: f32,
    tri: u32,
    u: f32,
    v: f32,
}

// Moller-Trumbore, both faces. Writes the hit if it is nearer than the one held.
fn tri_hit(k: u32, o: vec3<f32>, d: vec3<f32>, h: ptr<function, Hit>) -> bool {
    let a = vpos(tris[4u * k]);
    let b = vpos(tris[4u * k + 1u]);
    let c = vpos(tris[4u * k + 2u]);
    let e1 = b - a;
    let e2 = c - a;
    let p = cross(d, e2);
    let det = dot(e1, p);
    if abs(det) < 1e-20 { return false; }
    let inv = 1.0 / det;
    let s = o - a;
    let u = dot(s, p) * inv;
    if u < 0.0 || u > 1.0 { return false; }
    let q = cross(s, e1);
    let v = dot(d, q) * inv;
    if v < 0.0 || u + v > 1.0 { return false; }
    let t = dot(e2, q) * inv;
    if t <= 0.0 || t >= (*h).t { return false; }
    (*h).t = t;
    (*h).tri = k;
    (*h).u = u;
    (*h).v = v;
    return true;
}

// The nearest hit along the ray within `tmax`, or a hit with tri = NONE.
fn closest(o: vec3<f32>, d: vec3<f32>, tmax: f32) -> Hit {
    var h: Hit;
    h.t = tmax;
    h.tri = NONE;
    h.u = 0.0;
    h.v = 0.0;
    let inv = safe_inv(d);
    var stack: array<u32, 56>;
    var near: array<f32, 56>;
    var sp = 0u;
    var node = 0u;
    loop {
        let n = nodes[node];
        var descend = false;
        if n.b > 0u {
            for (var i = 0u; i < n.b; i++) {
                tri_hit(n.a + i, o, d, &h);
            }
        } else {
            let l = node + 1u;
            let r = n.a;
            let tl = box_t(nodes[l], o, inv, h.t);
            let tr = box_t(nodes[r], o, inv, h.t);
            if tl < FAR && tr < FAR {
                if tl <= tr {
                    node = l;
                    stack[sp] = r;
                    near[sp] = tr;
                } else {
                    node = r;
                    stack[sp] = l;
                    near[sp] = tl;
                }
                sp++;
                descend = true;
            } else if tl < FAR {
                node = l;
                descend = true;
            } else if tr < FAR {
                node = r;
                descend = true;
            }
        }
        if descend { continue; }
        // Back up to the nearest box that is still in front of what has been found.
        var found = false;
        loop {
            if sp == 0u { break; }
            sp--;
            if near[sp] < h.t {
                node = stack[sp];
                found = true;
                break;
            }
        }
        if !found { break; }
    }
    return h;
}

// Whether anything is in the way within `tmax` (the first thing found will do).
fn blocked(o: vec3<f32>, d: vec3<f32>, tmax: f32) -> bool {
    var h: Hit;
    h.t = tmax;
    h.tri = NONE;
    let inv = safe_inv(d);
    var stack: array<u32, 56>;
    var sp = 0u;
    var node = 0u;
    loop {
        let n = nodes[node];
        var descend = false;
        if n.b > 0u {
            for (var i = 0u; i < n.b; i++) {
                if tri_hit(n.a + i, o, d, &h) { return true; }
            }
        } else {
            let l = node + 1u;
            let r = n.a;
            let tl = box_t(nodes[l], o, inv, tmax);
            let tr = box_t(nodes[r], o, inv, tmax);
            if tl < FAR && tr < FAR {
                node = l;
                stack[sp] = r;
                sp++;
                descend = true;
            } else if tl < FAR {
                node = l;
                descend = true;
            } else if tr < FAR {
                node = r;
                descend = true;
            }
        }
        if descend { continue; }
        if sp == 0u { break; }
        sp--;
        node = stack[sp];
    }
    return false;
}

// A basis with `n` as its third axis (Duff et al).
fn basis(n: vec3<f32>) -> mat3x3<f32> {
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    let t = vec3<f32>(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    let u = vec3<f32>(b, s + n.y * n.y * a, -n.y);
    return mat3x3<f32>(t, u, n);
}

fn cosine_dir(n: vec3<f32>) -> vec3<f32> {
    let r = sqrt(rnd());
    let phi = 2.0 * PI * rnd();
    return basis(n) * vec3<f32>(r * cos(phi), r * sin(phi), sqrt(max(1.0 - r * r, 0.0)));
}

// A direction in the cone round `axis` that reaches out to the angle whose cosine is `cos_max`.
fn cone_dir(axis: vec3<f32>, cos_max: f32) -> vec3<f32> {
    let cz = 1.0 - rnd() * (1.0 - cos_max);
    let sz = sqrt(max(1.0 - cz * cz, 0.0));
    let phi = 2.0 * PI * rnd();
    return basis(axis) * vec3<f32>(sz * cos(phi), sz * sin(phi), cz);
}

// The sky the rays that leave the model see: brighter overhead, warmer below.
fn sky(d: vec3<f32>) -> vec3<f32> {
    return studio_sky(0.5 + 0.5 * dot(d, P.sky_up.xyz));
}

struct Surface {
    p: vec3<f32>,
    n: vec3<f32>,
    // The normal before a normal map bends it (the surface's own, facing the ray): a bounce that the bent one sends into the surface is turned back out by this.
    ng: vec3<f32>,
    albedo: vec3<f32>,
    rough: f32,
    metal: f32,
}

fn surface_of(h: Hit, d: vec3<f32>) -> Surface {
    var s: Surface;
    let i0 = tris[4u * h.tri];
    let i1 = tris[4u * h.tri + 1u];
    let i2 = tris[4u * h.tri + 2u];
    let w = 1.0 - h.u - h.v;
    var n = normalize(vnrm(i0) * w + vnrm(i1) * h.u + vnrm(i2) * h.v);
    let ng = cross(vpos(i1) - vpos(i0), vpos(i2) - vpos(i0));
    // Auto-smooth: the triangle's own face wins where it and the points' normal part by more than the smooth angle (`autosmooth` in `clay.wgsl`).
    if P.crease.x > 0.0 && dot(ng, ng) > 1e-24 {
        var nf = normalize(ng);
        if dot(nf, n) < 0.0 { nf = -nf; }
        n = normalize(mix(nf, n, smoothstep(cos(0.6 * P.crease.x), cos(0.25 * P.crease.x), dot(n, nf))));
    }
    // Both faces show: the normal faces the ray.
    if dot(n, d) > 0.0 { n = -n; }
    s.n = n;
    s.ng = n;
    s.p = vpos(i0) * w + vpos(i1) * h.u + vpos(i2) * h.v;
    s.albedo = P.clay.rgb;
    s.rough = P.clay.w;
    s.metal = P.mat.x;
    if (P.run.w & 1u) != 0u {
        let a = paint[2u * i0];
        let b = paint[2u * i1];
        let c = paint[2u * i2];
        s.albedo = a.rgb * w + b.rgb * h.u + c.rgb * h.v;
        let r = a.w * w + b.w * h.u + c.w * h.v;
        if r >= 0.0 { s.rough = r; }
        s.metal = paint[2u * i0 + 1u].x * w + paint[2u * i1 + 1u].x * h.u + paint[2u * i2 + 1u].x * h.v;
    }
    let layer = tris[4u * h.tri + 3u];
    if (P.run.w & 4u) != 0u && layer != 0u {
        let uv0 = corner_uv[3u * h.tri];
        let uv1 = corner_uv[3u * h.tri + 1u];
        let uv2 = corner_uv[3u * h.tri + 2u];
        let uv = uv0 * w + uv1 * h.u + uv2 * h.v;
        let l = i32(layer - 1u);
        s.albedo = textureSampleLevel(skin_albedo, skin_sampler, uv, l, 0.0).rgb;
        // Occlusion (red) is left out: a path tracer finds its own, and the baked one would darken the same corners twice.
        let orm = textureSampleLevel(skin_orm, skin_sampler, uv, l, 0.0);
        s.rough = max(orm.g, 0.03);
        s.metal = orm.b;
        // The normal map, in the frame the UVs make across this triangle (the bitangent is the normal crossed with the tangent, as glTF has it).
        let nm = normalize(textureSampleLevel(skin_normal, skin_sampler, uv, l, 0.0).xyz * 2.0 - 1.0);
        let e1 = vpos(i1) - vpos(i0);
        let e2 = vpos(i2) - vpos(i0);
        let d1 = uv1 - uv0;
        let d2 = uv2 - uv0;
        let det = d1.x * d2.y - d2.x * d1.y;
        if abs(det) > 1e-20 {
            var t = (e1 * d2.y - e2 * d1.y) / det;
            t = normalize(t - s.n * dot(s.n, t));
            s.n = normalize(t * nm.x + cross(s.n, t) * nm.y + s.n * nm.z);
        }
    }
    return s;
}

// One sample of a pixel: the light that comes back along the ray, and 1 if the ray reached the model (0 if it went past).
fn radiance(o_in: vec3<f32>, d_in: vec3<f32>) -> vec4<f32> {
    var o = o_in;
    var d = d_in;
    var through = vec3<f32>(1.0);
    var light = vec3<f32>(0.0);
    var covered = 0.0;
    let eps = P.mat.z * 2e-5;
    for (var bounce = 0u; bounce < DEPTH; bounce++) {
        let h = closest(o, d, FAR);
        if h.tri == NONE {
            if bounce > 0u { light += through * sky(d); }
            break;
        }
        if bounce == 0u { covered = 1.0; }
        let s = surface_of(h, d);
        // A metal has no diffuse to send bounces to, so the mirror takes nearly all of them (the clay's share is the look's).
        let spec_p = clamp(max(P.mat.y, s.metal * 0.9), 0.0, 0.95);
        let origin = s.p + s.ng * eps;
        let f0 = mix(vec3<f32>(0.04), s.albedo, s.metal);
        let diffuse = s.albedo * (1.0 - s.metal);
        // The soft box, sampled straight: its shadow is as soft as its size and the distance to what shades.
        let l = cone_dir(P.key.xyz, P.key.w);
        let cosl = dot(s.n, l);
        if cosl > 0.0 && dot(s.ng, l) > 0.0 && !blocked(origin, l, FAR) {
            let omega = 2.0 * PI * (1.0 - P.key.w);
            let hv = normalize(l - d);
            let shin = 2.0 / max(s.rough * s.rough * s.rough * s.rough, 1e-3) - 2.0;
            let gloss = f0 * pow(max(dot(s.n, hv), 0.0), shin) * (shin + 8.0) / (8.0 * PI);
            light += through * (diffuse / PI + gloss) * cosl * P.light.rgb * omega;
        }
        // On from here: the gloss's share of the bounces goes by the mirror (blurred by the roughness), the rest by the clay.
        if rnd() < spec_p {
            let r = reflect(d, s.n);
            var nd = normalize(r + s.rough * s.rough * (vec3<f32>(rnd(), rnd(), rnd()) * 2.0 - 1.0));
            if dot(nd, s.n) <= 0.0 { nd = r; }
            if dot(nd, s.ng) <= 0.0 { nd = reflect(d, s.ng); }
            through *= f0 / spec_p;
            d = nd;
        } else {
            through *= diffuse / (1.0 - spec_p);
            d = cosine_dir(s.n);
            if dot(d, s.ng) <= 0.0 { d = cosine_dir(s.ng); }
        }
        o = origin;
        if max(through.x, max(through.y, through.z)) < 0.01 { break; }
    }
    // A stray very bright sample would be a speck in the picture that never goes: it is held to what a bright sky could give.
    return vec4<f32>(min(light, vec3<f32>(12.0)), covered);
}

@compute @workgroup_size(8, 8)
fn trace(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = P.size.x;
    let row = P.run.y + gid.y;
    if gid.x >= w || row >= P.run.z { return; }
    let idx = row * w + gid.x;
    let y = P.size.z + row;
    rng = pcg(idx ^ pcg(P.run.x * 9781u + 1u) ^ pcg(P.size.z * 7919u + 3u));
    let jx = rnd();
    let jy = rnd();
    let u = (f32(gid.x) + jx) / f32(w) * 2.0 - 1.0;
    let v = 1.0 - (f32(y) + jy) / f32(P.size.y) * 2.0;
    var o = P.eye.xyz;
    var d = P.fwd.xyz;
    if P.eye.w > 0.5 {
        o = o + P.right.xyz * (u * P.right.w) + P.up.xyz * (v * P.up.w);
    } else {
        d = normalize(d + P.right.xyz * (u * P.right.w) + P.up.xyz * (v * P.up.w));
    }
    let l = radiance(o, d);
    accum[idx] = accum[idx] + l;
}

fn encode(c: f32) -> f32 {
    // A soft shoulder above 0.8, so a highlight rolls off instead of clipping, then sRGB.
    var x = max(c, 0.0);
    if x > 0.8 { x = 0.8 + 0.2 * tanh((x - 0.8) / 0.2); }
    x = min(x, 1.0);
    return select(1.055 * pow(x, 1.0 / 2.4) - 0.055, x * 12.92, x <= 0.0031308);
}

// The sums at a pixel as the picture shows them: colour (not premultiplied when there is nothing behind), alpha.
fn shown(idx: u32) -> vec4<f32> {
    let s = accum[idx];
    let n = max(P.mat.w, 1.0);
    let a = clamp(s.w / n, 0.0, 1.0);
    var c = s.rgb / n;
    if (P.run.w & 2u) != 0u {
        c = c / max(a, 1e-4);
        return vec4<f32>(encode(c.x), encode(c.y), encode(c.z), a);
    }
    c = c + P.ground.rgb * (1.0 - a);
    return vec4<f32>(encode(c.x), encode(c.y), encode(c.z), 1.0);
}

// The picture's rows of the band, packed into bytes (R first) for saving.
@compute @workgroup_size(8, 8)
fn finish(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = P.size.x;
    if gid.x >= w || gid.y >= P.size.w { return; }
    let c = shown(gid.y * w + gid.x);
    let b = vec4<u32>(clamp(c * 255.0 + 0.5, vec4<f32>(0.0), vec4<f32>(255.0)));
    pixels[(P.size.z + gid.y) * w + gid.x] = b.x | (b.y << 8u) | (b.z << 16u) | (b.w << 24u);
}

// The small picture the window shows while it goes: each of its pixels is the pixel of the big one under its middle (rows of other bands are left as they are).
@compute @workgroup_size(8, 8)
fn preview(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= P.prev.x || gid.y >= P.prev.y { return; }
    let x = min(u32((f32(gid.x) + 0.5) / f32(P.prev.x) * f32(P.size.x)), P.size.x - 1u);
    let y = min(u32((f32(gid.y) + 0.5) / f32(P.prev.y) * f32(P.size.y)), P.size.y - 1u);
    if y < P.size.z || y >= P.size.z + P.size.w { return; }
    textureStore(preview_tex, vec2<i32>(i32(gid.x), i32(gid.y)), shown((y - P.size.z) * P.size.x + x));
}
