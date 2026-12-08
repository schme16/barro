// The sculpting view: a soft studio clay, lit in view space so the light turns with the camera
// and the shape always reads, the way sculpting apps show unpainted clay.

struct Globals {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    // rgb: clay colour
    clay: vec4<f32>,
    // x: cavity strength, y: rim strength, z: how many times the view's size a picture is (0 for the view itself)
    look: vec4<f32>,
    // x: shading (0 studio, 1 matcap, 2 silhouette, 3 zebra), y: matcap layer, z: wireframe on
    show: vec4<f32>,
    // x: voxel size of the grid drawn on the clay (0 is off), y: how strongly
    grid: vec4<f32>,
    // x: how strongly the face sets are tinted (0 is off), y: 1 when the tint is a print check's, z: which of its kinds show (a bit each)
    sets: vec4<f32>,
    // x: drawn as a ghost (1), y: how much of it shows through
    ghost: vec4<f32>,
    // A pose in hand (see `posed`), in the object's own space: xyz the pivot, w which (0 none, 1 move, turn and stretch, 2 bend, 3 twist, 4 bones);
    pose_a: vec4<f32>,
    // xyz the move, w the angle of the turn
    pose_b: vec4<f32>,
    // xyz the axis of the turn, w unused
    pose_c: vec4<f32>,
    // The columns of the basis the stretch is measured along, and then how much it stretches along each
    pose_d0: vec4<f32>,
    pose_d1: vec4<f32>,
    pose_d2: vec4<f32>,
    pose_e: vec4<f32>,
    // x: how many points, from the first, are in the mesh as they now stand and sent (the rest are posed); y: where the bones' matrices
    // start in `pose_w` (as words), for bones
    pose_n: vec4<u32>,
    // A sculpt layer's strength being dragged (see `sculptlayers.rs`): x is how much of each point's offset (from `pose_w`, three numbers a
    // point) to add to where the mesh has it, w is on (1); `layer_n.x` points from the first are already in the mesh as they now stand.
    layer_a: vec4<f32>,
    layer_n: vec4<u32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var matcaps: texture_2d_array<f32>;
@group(0) @binding(2) var matcap_sampler: sampler;
// How much of a pose in hand each point of the active object gets, by point (read only while a pose is in hand).
@group(0) @binding(3) var<storage, read> pose_w: array<f32>;

// The wireframe's draw reads the mesh itself (the vertices and triangles as raw words), so each
// corner of a triangle knows which corner it is.
@group(1) @binding(0) var<storage, read> verts: array<u32>;
@group(1) @binding(1) var<storage, read> tris: array<u32>;
// A model that came from a quad retopology has a word a triangle here (three bits: bit c is set when the edge opposite corner c is a quad's diagonal, which the
// wireframe leaves out), and one more word. Every other model is bound a single word, which says there are no quads. (Group 2's bindings 0 to 2 are the painted
// look's, below; this one is the wireframe's alone.)
@group(2) @binding(3) var<storage, read> quad_flags: array<u32>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) n_view: vec3<f32>,
    @location(1) p_view: vec3<f32>,
    @location(2) mask: f32,
    @location(3) p_world: vec3<f32>,
    // The face set's tint times how much of it there is here, then that amount: a patch fades out across the triangles at its edge.
    @location(4) tinted: vec4<f32>,
    // The painted colour (`colour.rs`), in linear light, and how much paint there is: 0 is bare clay.
    @location(5) paint: vec4<f32>,
};

// A face set's palette slot (1 to 255) as a colour: golden-angle hues, so sets close in number are far apart in colour.
// 0 is no set, and has no tint. The same maths is in `faceset::colour_of`, for the swatches in the menus.
// A print check's tint of a point: 1 to 200 is a thin wall's heat (yellow, hotter to red as it gets thinner), and the fixed slots are the other
// problems (see `printcheck::colour_of`, which is this maths for the panel's swatches). `g.sets.z` says which kinds are shown.
fn check_tint(slot: u32) -> vec4<f32> {
    let on = u32(g.sets.z);
    // 201 to 240 is how far an overhang leans past its angle, orange to a deep red (see `printorient::colour_of`).
    if slot >= 201u && slot <= 240u {
        if (on & 32u) == 0u { return vec4<f32>(0.0); }
        let t = f32(slot - 201u) / 39.0;
        return vec4<f32>(mix(vec3<f32>(1.0, 0.62, 0.0), vec3<f32>(0.8, 0.0, 0.35), t), 1.0);
    }
    if slot >= 241u {
        var rgb = vec3<f32>(0.0);
        var bit = 0u;
        if slot == 241u { rgb = vec3<f32>(0.20, 0.45, 1.0); bit = 8u; }
        else if slot == 242u { rgb = vec3<f32>(0.85, 0.25, 0.95); bit = 4u; }
        else if slot == 243u { rgb = vec3<f32>(1.0, 0.55, 0.0); bit = 16u; }
        else if slot == 244u { rgb = vec3<f32>(0.05, 0.95, 0.85); bit = 2u; }
        else if slot == 245u { rgb = vec3<f32>(0.55, 0.95, 0.15); bit = 64u; }
        else if slot == 246u { rgb = vec3<f32>(1.0, 0.35, 0.6); bit = 128u; }
        if (on & bit) == 0u { return vec4<f32>(0.0); }
        return vec4<f32>(rgb, 1.0);
    }
    if (on & 1u) == 0u { return vec4<f32>(0.0); }
    let t = f32(slot - 1u) / 199.0;
    let k = t * t * (3.0 - 2.0 * t);
    return vec4<f32>(mix(vec3<f32>(1.0, 0.78, 0.1), vec3<f32>(0.9, 0.05, 0.05), k), 1.0);
}

fn set_tint(slot: u32) -> vec4<f32> {
    if slot == 0u || g.sets.x <= 0.0 { return vec4<f32>(0.0); }
    if g.sets.y > 0.5 { return check_tint(slot); }
    let h = fract(f32(slot) * 0.618034 + 0.08);
    let k = (vec3<f32>(5.0, 3.0, 1.0) + h * 6.0) % vec3<f32>(6.0);
    let rgb = 0.92 - 0.92 * 0.62 * clamp(min(k, vec3<f32>(4.0) - k), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(rgb, 1.0);
}

struct Posed {
    p: vec3<f32>,
    n: vec3<f32>,
}

// Turns `q` about the pose's axis by `angle` (Rodrigues' rotation).
fn pose_turn(q: vec3<f32>, axis: vec3<f32>, c: f32, s: f32) -> vec3<f32> {
    return q * c + cross(axis, q) * s + axis * (dot(axis, q) * (1.0 - c));
}

// A point's offset from the sculpt layer being dragged, in one word: its direction as an octahedral pair of 10 bits and its length in 12 bits,
// out of the longest length in the layer (`layer_a.y`). One read a point is what keeps the vertex stage cheap at five million triangles.
fn layer_offset(vid: u32) -> vec3<f32> {
    let w = bitcast<u32>(pose_w[vid]);
    let e = vec2<f32>(f32(w & 1023u), f32((w >> 10u) & 1023u)) / 511.5 - 1.0;
    var d = vec3<f32>(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if d.z < 0.0 {
        d = vec3<f32>((1.0 - abs(d.y)) * select(-1.0, 1.0, d.x >= 0.0), (1.0 - abs(d.x)) * select(-1.0, 1.0, d.y >= 0.0), d.z);
    }
    return normalize(d) * (f32(w >> 20u) / 4095.0 * g.layer_a.y);
}

// A point of the clay while a pose is in hand: where the pose puts it, and the normal turned with it. The same maths as `pose::Op::at`,
// with the point's share of the change from the weights the window sent (the ones it puts the points in the mesh by), so what is drawn
// while the pointer is down is where the points land when it is let go. The normal follows the stretch and the turn but not the bend between held
// and free clay, and is worked out again for good when the pose is put into the mesh.
fn posed(pos: vec3<f32>, nrm: vec3<f32>, vid: u32) -> Posed {
    var o: Posed;
    o.p = pos;
    o.n = nrm;
    if g.layer_a.w > 0.5 {
        // The normal is left as it was while the number moves, and worked out again for good when the points are put into the mesh.
        if vid >= g.layer_n.x {
            o.p = pos + layer_offset(vid) * g.layer_a.x;
        }
        return o;
    }
    // 5 is the skin's weight view: the points stay where they are (see `vs_main`).
    if g.pose_a.w < 0.5 || g.pose_a.w > 4.5 || vid < g.pose_n.x {
        return o;
    }
    if g.pose_a.w > 3.5 {
        return skinned(pos, nrm, vid);
    }
    let w = pose_w[vid];
    if w <= 0.0 {
        return o;
    }
    if g.pose_a.w > 2.5 {
        // A twist: about the axis, by the angle's share that grows along it.
        let r = clamp(dot(pos - g.pose_a.xyz, g.pose_c.xyz) / max(g.pose_e.x, 1e-9), 0.0, 1.0);
        let angle = g.pose_b.w * w * r * r * (3.0 - 2.0 * r);
        let c = cos(angle);
        let s = sin(angle);
        o.p = g.pose_a.xyz + pose_turn(pos - g.pose_a.xyz, g.pose_c.xyz, c, s);
        o.n = pose_turn(nrm, g.pose_c.xyz, c, s);
        return o;
    }
    if g.pose_a.w > 1.5 {
        return bent(pos, nrm, w);
    }
    let basis = mat3x3<f32>(g.pose_d0.xyz, g.pose_d1.xyz, g.pose_d2.xyz);
    let k = mix(vec3<f32>(1.0), g.pose_e.xyz, w);
    let axis = g.pose_c.xyz;
    let angle = g.pose_b.w * w;
    let c = cos(angle);
    let s = sin(angle);
    let q = pose_turn(basis * ((transpose(basis) * (pos - g.pose_a.xyz)) * k), axis, c, s);
    o.p = g.pose_a.xyz + q + g.pose_b.xyz * w;
    o.n = normalize(pose_turn(basis * ((transpose(basis) * nrm) / k), axis, c, s));
    return o;
}

// A bend: the same maths as `pose::Bend::whole`, the point and the normal's turn taken by its share `w` of the way.
fn bent(pos: vec3<f32>, nrm: vec3<f32>, w: f32) -> Posed {
    var o: Posed;
    o.p = pos;
    o.n = nrm;
    let a = g.pose_d0.xyz;
    let b = g.pose_c.xyz;
    let len = g.pose_e.x;
    let q = pos - g.pose_a.xyz;
    let t = dot(q, a);
    if t <= 0.0 || g.pose_b.w == 0.0 || len <= 1e-9 {
        return o;
    }
    let d = q - a * t;
    let tc = min(t, len);
    let phi = g.pose_b.w * tc / len;
    let c = cos(phi);
    let s = sin(phi);
    var sinc = 1.0 - phi * phi / 6.0;
    var vers = phi * 0.5;
    if abs(phi) >= 1e-4 {
        sinc = s / phi;
        vers = (1.0 - c) / phi;
    }
    let across = cross(b, a);
    let centre = g.pose_a.xyz + a * (tc * sinc) + across * (tc * vers);
    let whole = centre + pose_turn(d + a * (t - tc), b, c, s);
    o.p = mix(pos, whole, w);
    o.n = pose_turn(nrm, b, c, s);
    return o;
}

// A skeleton: each point's four bones (a byte each) and their weights (a byte each, adding to 255), the bones' matrices after the points' words.
fn bone_row(bone: u32, row: u32) -> vec4<f32> {
    let at = g.pose_n.y + bone * 12u + row * 4u;
    return vec4<f32>(pose_w[at], pose_w[at + 1u], pose_w[at + 2u], pose_w[at + 3u]);
}

// A bone as a dual quaternion (`pose::Dual`): eight numbers a bone, the turn then half the move times the turn.
fn bone_dual(bone: u32, half: u32) -> vec4<f32> {
    let at = g.pose_n.y + bone * 8u + half * 4u;
    return vec4<f32>(pose_w[at], pose_w[at + 1u], pose_w[at + 2u], pose_w[at + 3u]);
}

fn quat_turn(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    return v + 2.0 * cross(q.xyz, cross(q.xyz, v) + q.w * v);
}

fn skinned(pos: vec3<f32>, nrm: vec3<f32>, vid: u32) -> Posed {
    var o: Posed;
    o.p = pos;
    o.n = nrm;
    let ids = bitcast<u32>(pose_w[vid * 2u]);
    let ws = bitcast<u32>(pose_w[vid * 2u + 1u]);
    if ws == 0u {
        return o;
    }
    if g.pose_b.y > 0.5 {
        // Dual quaternion skinning, the same maths as `Skin::at`: the bones' turns and moves are blended as one, so a joint keeps its volume.
        var r = vec4<f32>(0.0);
        var d = vec4<f32>(0.0);
        var first = vec4<f32>(0.0);
        var any = false;
        for (var k = 0u; k < 4u; k++) {
            var wt = f32((ws >> (8u * k)) & 255u) / 255.0;
            if wt > 0.0 {
                let bone = (ids >> (8u * k)) & 255u;
                let br = bone_dual(bone, 0u);
                if !any {
                    first = br;
                    any = true;
                }
                if dot(br, first) < 0.0 {
                    wt = -wt;
                }
                r += br * wt;
                d += bone_dual(bone, 1u) * wt;
            }
        }
        let len = length(r);
        if len < 1e-9 {
            return o;
        }
        r = r / len;
        d = d / len;
        // d * conjugate(r), the vector part, twice: the move.
        let t = 2.0 * (d.w * -r.xyz + r.w * d.xyz + cross(d.xyz, -r.xyz));
        o.p = quat_turn(r, pos) + t;
        o.n = quat_turn(r, nrm);
        return o;
    }
    var p = vec3<f32>(0.0);
    var n = vec3<f32>(0.0);
    for (var k = 0u; k < 4u; k++) {
        let wt = f32((ws >> (8u * k)) & 255u) / 255.0;
        if wt > 0.0 {
            let bone = (ids >> (8u * k)) & 255u;
            let r0 = bone_row(bone, 0u);
            let r1 = bone_row(bone, 1u);
            let r2 = bone_row(bone, 2u);
            p += wt * vec3<f32>(dot(r0.xyz, pos) + r0.w, dot(r1.xyz, pos) + r1.w, dot(r2.xyz, pos) + r2.w);
            n += wt * vec3<f32>(dot(r0.xyz, nrm), dot(r1.xyz, nrm), dot(r2.xyz, nrm));
        }
    }
    o.p = p;
    o.n = normalize(n);
    return o;
}

// A share from 0 to 1 as a colour: blue, cyan, green, yellow, red.
fn heat(w: f32) -> vec3<f32> {
    let t = clamp(w, 0.0, 1.0);
    return clamp(vec3<f32>(1.5 - abs(4.0 * t - 3.0), 1.5 - abs(4.0 * t - 2.0), 1.5 - abs(4.0 * t - 1.0)), vec3<f32>(0.0), vec3<f32>(1.0));
}

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, @location(0) pos_in: vec3<f32>, @location(1) nrm: vec4<f32>, @location(2) extra: vec2<u32>) -> VsOut {
    return vertex(vid, pos_in, nrm, extra);
}

// What both vertex stages do (an entry point can't be called from another).
fn vertex(vid: u32, pos_in: vec3<f32>, nrm: vec4<f32>, extra: vec2<u32>) -> VsOut {
    var o: VsOut;
    let at = posed(pos_in, nrm.xyz, vid);
    let pos = at.p;
    o.clip = g.view_proj * vec4<f32>(pos, 1.0);
    o.n_view = (g.view * vec4<f32>(at.n, 0.0)).xyz;
    o.p_view = (g.view * vec4<f32>(pos, 1.0)).xyz;
    o.mask = f32(extra.y & 255u) / 255.0;
    o.p_world = pos;
    var tint = set_tint(extra.y >> 8u);
    if g.pose_a.w > 4.5 {
        // The skin's weight view: how much of one bone this point follows, blue through green and yellow to red.
        tint = vec4<f32>(heat(pose_w[vid]), 1.0);
    }
    o.tinted = vec4<f32>(tint.rgb * tint.a, tint.a);
    o.paint = vec4<f32>(0.0);
    return o;
}

// The same, for a model with painted colour: a second buffer has each point's colour, sRGB bytes and the amount of paint.
@vertex
fn vs_colour(@builtin(vertex_index) vid: u32, @location(0) pos_in: vec3<f32>, @location(1) nrm: vec4<f32>, @location(2) extra: vec2<u32>, @location(3) paint: vec4<f32>) -> VsOut {
    var o = vertex(vid, pos_in, nrm, extra);
    o.paint = vec4<f32>(pow(paint.rgb, vec3<f32>(2.2)), paint.a);
    return o;
}

// The colour a masked patch moves towards: graphite.
fn mask_colour() -> vec3<f32> {
    return vec3<f32>(0.14, 0.14, 0.16);
}

// The colour of the surface at a pixel, for whichever look is on.
fn shade(n_in: vec3<f32>, p_view: vec3<f32>, mask: f32, tinted: vec4<f32>, paint: vec4<f32>, front: bool) -> vec3<f32> {
    var n = normalize(n_in);
    if !front { n = -n; }
    let mode = g.show.x;
    // The tint of the set at this pixel, and how much of it (the points' tints are blended across the triangle, premultiplied).
    var set_a = 0.0;
    var set_rgb = vec3<f32>(0.0);
    if g.sets.x > 0.0 {
        set_a = clamp(tinted.a, 0.0, 1.0);
        set_rgb = tinted.rgb / max(tinted.a, 0.001);
    }

    // The silhouette is the model's outline and nothing else.
    if mode > 1.5 && mode < 2.5 {
        return vec3<f32>(0.0);
    }

    let v = normalize(-p_view);

    // Fine-detail darkening from how fast the normal bends across the screen: creases and
    // pores read without a separate occlusion pass.
    // (A picture at some times the view's size says how many in `look.z`, so the creases come out as strong as they show on screen.)
    let curve = length(fwidth(n)) * select(1.0, g.look.z, g.look.z > 0.0);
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
        var lit = c * mix(1.0, cavity, 0.6);
        // Paint takes the matcap's light and shade in its own colour (the matcaps are near grey), so it reads as the colour under that light.
        let lum = dot(lit, vec3<f32>(0.3, 0.59, 0.11));
        lit = mix(lit, paint.rgb * (0.15 + 1.25 * lum) + (lit - vec3<f32>(lum)) * 0.3, clamp(paint.a, 0.0, 1.0));
        // A face set tints the matcap's own light, so it keeps the look's shading and shine.
        lit = mix(lit, lit * (0.35 + 1.1 * set_rgb), set_a * (0.7 + 0.25 * g.sets.y));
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
    var base = mix(g.clay.rgb, paint.rgb, clamp(paint.a, 0.0, 1.0));
    base = mix(base, set_rgb * 0.9, set_a * (0.55 + 0.4 * g.sets.y));
    let m = mask;
    base = mix(base, mask_colour(), m * 0.92);
    let shine = 1.0 - 0.7 * m;
    return base * (ambient + key * vec3<f32>(1.0, 0.96, 0.9) * 0.85 + fill * vec3<f32>(0.8, 0.88, 1.0)) * cavity
        + vec3<f32>(spec) * shine + vec3<f32>(rim * 0.35) * shine;
}

// The remesh's voxel grid, drawn where the clay crosses the grid's planes: the lines are the very cells the
// remesh will sample (the lattice is lined up with the origin). Cells under a few pixels fade into a plain
// tint, so a size too small to read says so by its colour instead of shimmering.
fn voxel_grid(col: vec3<f32>, p_world: vec3<f32>) -> vec3<f32> {
    let size = g.grid.x;
    if size <= 0.0 { return col; }
    let q = p_world / size;
    let w = max(fwidth(q), vec3<f32>(1e-5));
    let px = abs(fract(q + 0.5) - 0.5) / w;
    let lines = 1.0 - smoothstep(vec3<f32>(0.4), vec3<f32>(1.4), px);
    let line = max(lines.x, max(lines.y, lines.z));
    let cell_px = 1.0 / max(w.x, max(w.y, w.z));
    let fade = smoothstep(2.0, 6.0, cell_px);
    let ink = vec3<f32>(0.20, 0.85, 0.80);
    let tinted = mix(col, ink, 0.30 * (1.0 - fade));
    return mix(tinted, ink, line * fade * 0.8 * g.grid.y);
}

// Auto-smooth (see `smooth.rs`): where a triangle's own face and the normal it was given by its points part by more than the smooth angle (`g.look.w`,
// in radians, 0 when off), the face wins, fading in from 0.08 of the angle to 0.2 of it so there is no seam (see `FADE_FROM` in `smooth.rs`: a ridge shows where it starts, so it starts low). A smooth surface keeps its points' normal (its triangles lean a few degrees off them).
// Derivatives, so it is called where every pixel of a quad does.
fn autosmooth(n: vec3<f32>, p_view: vec3<f32>) -> vec3<f32> {
    let t = g.look.w;
    var nf = cross(dpdx(p_view), dpdy(p_view));
    if t <= 0.0 || dot(nf, nf) < 1e-24 { return n; }
    nf = normalize(nf);
    if dot(nf, n) < 0.0 { nf = -nf; }
    let k = smoothstep(cos(0.2 * t), cos(0.08 * t), dot(normalize(n), nf));
    return normalize(mix(nf, n, k));
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    var n_view = autosmooth(in.n_view, in.p_view);
    if g.layer_a.w > 0.5 && g.layer_a.x != 0.0 && front {
        // A layer's strength is being dragged: the points moved on the card but their normals didn't, so the surface is shaded from where it now is
        // (the slope of the view positions across the pixel), which is smooth enough where the triangles are a pixel or two. Worked out for good on release.
        var nf = normalize(cross(dpdx(in.p_view), dpdy(in.p_view)));
        if dot(nf, -in.p_view) < 0.0 { nf = -nf; }
        n_view = nf;
    }
    let rgb = voxel_grid(shade(n_view, in.p_view, in.mask, in.tinted, in.paint, front), in.p_world);
    if g.ghost.x > 1.5 {
        // The extract's preview: the shading with a cool tint over it, see-through (the inside of it a little more so).
        let ink = vec3<f32>(0.20, 0.85, 0.80);
        return vec4<f32>(mix(rgb, ink, 0.45), g.ghost.y * select(0.6, 1.0, front));
    }
    if g.ghost.x > 0.0 {
        // A ghost: the same shading, drained of colour and see-through (the inside of it a little more so).
        let grey = dot(rgb, vec3<f32>(0.3, 0.59, 0.11));
        return vec4<f32>(mix(rgb, vec3<f32>(grey), 0.6), g.ghost.y * select(0.6, 1.0, front));
    }
    return vec4<f32>(rgb, 1.0);
}

struct WireOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) n_view: vec3<f32>,
    @location(1) p_view: vec3<f32>,
    @location(2) bary: vec3<f32>,
    @location(3) mask: f32,
    @location(4) p_world: vec3<f32>,
    @location(5) tinted: vec4<f32>,
    // Which of the triangle's edges the wireframe leaves out (bit c: the edge opposite corner c), the same for all three corners.
    @location(6) @interpolate(flat) hide: u32,
};

// The same vertex stage as `vs_main`, but reading the mesh from storage: vertex `i` of the draw is
// corner `i % 3` of triangle `i / 3`.
@vertex
fn vs_wire(@builtin(vertex_index) vi: u32) -> WireOut {
    let b = tris[vi] * 5u;
    let pos_in = vec3<f32>(bitcast<f32>(verts[b]), bitcast<f32>(verts[b + 1u]), bitcast<f32>(verts[b + 2u]));
    let nxy = unpack2x16snorm(verts[b + 3u]);
    let nz = unpack2x16snorm(verts[b + 4u]).x;
    // The word's high half is the mask in its low byte and the face set's palette slot in its high byte.
    let extra = verts[b + 4u] >> 16u;
    let at = posed(pos_in, vec3<f32>(nxy, nz), tris[vi]);
    let pos = at.p;
    var o: WireOut;
    o.clip = g.view_proj * vec4<f32>(pos, 1.0);
    o.n_view = (g.view * vec4<f32>(at.n, 0.0)).xyz;
    o.p_view = (g.view * vec4<f32>(pos, 1.0)).xyz;
    let corner = vi % 3u;
    o.mask = f32(extra & 255u) / 255.0;
    let tint = set_tint(extra >> 8u);
    o.tinted = vec4<f32>(tint.rgb * tint.a, tint.a);
    o.p_world = pos;
    o.bary = vec3<f32>(f32(corner == 0u), f32(corner == 1u), f32(corner == 2u));
    o.hide = 0u;
    if arrayLength(&quad_flags) > 1u {
        o.hide = quad_flags[vi / 3u];
    }
    return o;
}

@fragment
fn fs_wire(in: WireOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let lit = shade(autosmooth(in.n_view, in.p_view), in.p_view, in.mask, in.tinted, vec4<f32>(0.0), front);
    // How many pixels across the triangle is at its narrowest. Edges are one pixel wide, so as
    // triangles shrink towards that the lines would cover the model: they fade out instead.
    let d = fwidth(in.bary);
    let narrow = 1.0 / max(max(d.x, d.y), max(d.z, 0.0001));
    let fade = smoothstep(2.5, 5.0, narrow);
    // An edge a quad's diagonal sits on counts as far from the line wherever it is: the quad shows as a quad.
    let skip = vec3<f32>(f32(in.hide & 1u), f32((in.hide >> 1u) & 1u), f32((in.hide >> 2u) & 1u));
    let e = max(smoothstep(vec3<f32>(0.0), d * 1.6, in.bary), skip);
    let edge = 1.0 - min(e.x, min(e.y, e.z));
    // Dark lines on lit surfaces; pale lines on the black ones (the silhouette, dark wax).
    let dark_model = (g.show.x > 1.5 && g.show.x < 2.5) || (g.show.x > 0.5 && g.show.x < 1.5 && g.show.y > 3.5);
    let line = select(vec3<f32>(0.03, 0.03, 0.035), vec3<f32>(0.9, 0.92, 0.95), dark_model);
    // On the silhouette the lines are the only thing inside the outline to see.
    return vec4<f32>(voxel_grid(mix(lit, line, edge * fade * 0.9), in.p_world), 1.0);
}

// ---- The painted look: a model that came with its paint (see `skin.rs`), lit by the studio (`studio.rs`, the constants at the top of this source) ----
//
// It reads the mesh from storage, like the wireframe, because a UV belongs to a corner of a triangle and not to a point: corner `i` of the draw is
// corner `i % 3` of triangle `i / 3`, and the corner's point is `tris[i]` (group 1, here the triangles the paint was made for, all of them).
@group(2) @binding(0) var<storage, read> corner_uv: array<vec2<f32>>;
// Which material each triangle has, a byte each (empty: all the first), and which triangles are hidden, a bit each.
@group(2) @binding(1) var<storage, read> tri_mat: array<u32>;
@group(2) @binding(2) var<storage, read> tri_hidden: array<u32>;
@group(3) @binding(0) var skin_albedo: texture_2d_array<f32>;
@group(3) @binding(1) var skin_orm: texture_2d_array<f32>;
@group(3) @binding(2) var skin_normal: texture_2d_array<f32>;
@group(3) @binding(3) var skin_sampler: sampler;

struct PaintOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) n_view: vec3<f32>,
    @location(1) p_view: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) @interpolate(flat) layer: u32,
    @location(4) mask: f32,
};

@vertex
fn vs_paint(@builtin(vertex_index) vi: u32) -> PaintOut {
    var o: PaintOut;
    let t = vi / 3u;
    if (t >> 5u) < arrayLength(&tri_hidden) && ((tri_hidden[t >> 5u] >> (t & 31u)) & 1u) == 1u {
        // A hidden triangle is put outside the view, all three corners in one place.
        o.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return o;
    }
    let vtx = tris[vi];
    let b = vtx * 5u;
    let pos_in = vec3<f32>(bitcast<f32>(verts[b]), bitcast<f32>(verts[b + 1u]), bitcast<f32>(verts[b + 2u]));
    let nxy = unpack2x16snorm(verts[b + 3u]);
    let nz = unpack2x16snorm(verts[b + 4u]).x;
    let extra = verts[b + 4u] >> 16u;
    let at = posed(pos_in, vec3<f32>(nxy, nz), vtx);
    o.clip = g.view_proj * vec4<f32>(at.p, 1.0);
    o.n_view = (g.view * vec4<f32>(at.n, 0.0)).xyz;
    o.p_view = (g.view * vec4<f32>(at.p, 1.0)).xyz;
    o.uv = corner_uv[vi];
    if (t >> 2u) < arrayLength(&tri_mat) {
        o.layer = (tri_mat[t >> 2u] >> ((t & 3u) * 8u)) & 255u;
    }
    o.mask = f32(extra & 255u) / 255.0;
    return o;
}

// A highlight that rolls off instead of clipping (the ray-traced picture's, before the display's curve).
fn shoulder(c: vec3<f32>) -> vec3<f32> {
    var x = max(c, vec3<f32>(0.0));
    let over = x - vec3<f32>(0.8);
    let rolled = vec3<f32>(0.8) + 0.2 * vec3<f32>(tanh(over.x / 0.2), tanh(over.y / 0.2), tanh(over.z / 0.2));
    x = select(x, rolled, x > vec3<f32>(0.8));
    return min(x, vec3<f32>(1.0));
}

@fragment
fn fs_paint(in: PaintOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    var n = normalize(autosmooth(in.n_view, in.p_view));
    if !front { n = -n; }
    let layer = i32(in.layer);
    let albedo_t = textureSample(skin_albedo, skin_sampler, in.uv, layer);
    let orm = textureSample(skin_orm, skin_sampler, in.uv, layer);
    var nmap = textureSample(skin_normal, skin_sampler, in.uv, layer).xyz * 2.0 - 1.0;
    // The tangent frame comes from how the UVs run across the screen (glTF's way: the bitangent is the normal crossed with the tangent).
    let dp1 = dpdx(in.p_view);
    let dp2 = dpdy(in.p_view);
    let du1 = dpdx(in.uv);
    let du2 = dpdy(in.uv);
    let det = du1.x * du2.y - du2.x * du1.y;
    if abs(det) > 1e-14 {
        var t = (du2.y * dp1 - du1.y * dp2) / det;
        t = normalize(t - n * dot(n, t));
        let bt = cross(n, t);
        nmap = normalize(nmap);
        n = normalize(t * nmap.x + bt * nmap.y + n * nmap.z);
    }
    let albedo = albedo_t.rgb;
    let ao = orm.r;
    let rough = clamp(orm.g, 0.05, 1.0);
    let metal = orm.b;
    let v = normalize(-in.p_view);
    let f0 = mix(vec3<f32>(0.04), albedo, metal);
    let diffuse = albedo * (1.0 - metal);
    let up = vec3<f32>(0.0, 1.0, 0.0);
    // The soft box: the studio's key, its size as a solid angle, a diffuse lobe and a GGX highlight.
    let l = normalize(STUDIO_KEY_VIEW);
    let nl = max(dot(n, l), 0.0);
    let h = normalize(l + v);
    let nh = max(dot(n, h), 0.0);
    let nv = max(dot(n, v), 0.0001);
    let vh = max(dot(v, h), 0.0);
    let a = rough * rough;
    let a2 = a * a;
    let dd = nh * nh * (a2 - 1.0) + 1.0;
    let ndf = a2 / (3.14159265 * dd * dd);
    let k = (rough + 1.0) * (rough + 1.0) / 8.0;
    let vis = 1.0 / ((nl * (1.0 - k) + k) * (nv * (1.0 - k) + k) * 4.0 + 1e-4);
    let fres = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - vh, 5.0);
    let omega = 2.0 * 3.14159265 * (1.0 - STUDIO_KEY_COS);
    let key = (diffuse / 3.14159265 * (vec3<f32>(1.0) - fres) + ndf * vis * fres) * nl * STUDIO_KEY_RADIANCE * omega;
    // The sky: what a hemisphere of it gives a diffuse surface (its colour is linear in the direction, so the sum is exact), and its mirror blurred by the roughness.
    let sky_a = (STUDIO_SKY_LOW + (STUDIO_SKY_HIGH - STUDIO_SKY_LOW) * 0.5) * STUDIO_SKY_SCALE;
    let sky_b = (STUDIO_SKY_HIGH - STUDIO_SKY_LOW) * 0.5 * STUDIO_SKY_SCALE;
    let irradiance = sky_a + sky_b * (2.0 / 3.0) * dot(n, up);
    let r = reflect(-v, n);
    let blurred = normalize(mix(r, n, a));
    let env_brdf = f0 * (1.0 - rough * 0.55) + vec3<f32>(pow(1.0 - nv, 5.0)) * (1.0 - rough) * 0.5;
    let sky = diffuse * irradiance * ao + studio_sky(0.5 + 0.5 * dot(blurred, up)) * env_brdf * mix(1.0, ao, 0.5);
    var rgb = shoulder(key + sky);
    // A masked patch goes towards the mask's colour, as it does on the clay.
    rgb = mix(rgb, mask_colour() * (0.3 + dot(rgb, vec3<f32>(0.3, 0.59, 0.11))), in.mask * 0.85);
    return vec4<f32>(rgb, 1.0);
}
