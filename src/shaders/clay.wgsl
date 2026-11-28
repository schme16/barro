// The sculpting view: a soft studio clay, lit in view space so the light turns with the camera
// and the shape always reads, the way sculpting apps show unpainted clay.

struct Globals {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    // rgb: clay colour
    clay: vec4<f32>,
    // x: cavity strength, y: rim strength
    look: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) n_view: vec3<f32>,
    @location(1) p_view: vec3<f32>,
};

@vertex
fn vs_main(@location(0) pos: vec3<f32>, @location(1) nrm: vec4<f32>) -> VsOut {
    var o: VsOut;
    o.clip = g.view_proj * vec4<f32>(pos, 1.0);
    o.n_view = (g.view * vec4<f32>(nrm.xyz, 0.0)).xyz;
    o.p_view = (g.view * vec4<f32>(pos, 1.0)).xyz;
    return o;
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    var n = normalize(in.n_view);
    if !front { n = -n; }
    let v = normalize(-in.p_view);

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

    // Fine-detail darkening from how fast the normal bends across the screen: creases and
    // pores read without a separate occlusion pass.
    let curve = length(fwidth(n));
    let cavity = 1.0 - clamp(curve * g.look.x, 0.0, 0.45);

    let base = g.clay.rgb;
    let lit = base * (ambient + key * vec3<f32>(1.0, 0.96, 0.9) * 0.85 + fill * vec3<f32>(0.8, 0.88, 1.0)) * cavity
        + vec3<f32>(spec) + vec3<f32>(rim * 0.35);
    return vec4<f32>(lit, 1.0);
}
