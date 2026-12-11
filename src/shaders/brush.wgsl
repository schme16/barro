// Brushes on the card (see gpubrush.rs). One dab is a short run of passes over the pages it reaches:
//   begin, pick_pages (the pages whose bounds the dab's spheres touch), prep (note them, queue them for the window to read back, copy
//   them for Clay's cap), surf_a and surf_b (the surface under each copy: its normal and a point on it), apply1 (what each point wants,
//   and for everything but Smooth, which reads its neighbours' old places, putting it there; apply2 puts Smooth's), and finish (the
//   normals of the pages and of the points past them that a moved point touches, and the pages' bounds).
// Grab skips pick_pages, surf and apply1: the window gives it the pages it holds (grab_apply works from the points as the stroke began).
// The window reads pages back through extract_args and extract.

const PAGE: u32 = 1024u;
const LISTCAP: u32 = 2048u;
const RINGCAP: u32 = 262144u;
const MAXC: u32 = 16u;
const TAKEMAX: u32 = 256u;
const PAGE_WORDS: u32 = 5120u;

// The layout of ctl, a word at a time (gpubrush.rs has the same numbers).
const C_LIST: u32 = 0u;
const C_RING: u32 = 2056u;
const C_ARGS: u32 = 264208u;
const C_SURF: u32 = 264224u;
const C_PART: u32 = 264352u;
const C_EXT: u32 = 526496u;
const C_DIRTY: u32 = 526504u;

const T_DRAW: u32 = 0u;
const T_CLAY: u32 = 1u;
const T_INFLATE: u32 = 2u;
const T_SMOOTH: u32 = 3u;
const T_FLATTEN: u32 = 4u;
const T_MASK: u32 = 5u;
const T_GRAB: u32 = 6u;

const F_STAMP: u32 = 2u;
const F_INDEXED: u32 = 4u;
const F_LEAN: u32 = 8u;
// A mirrored stroke that keeps what each copy has laid (brush.rs, `cap_copies`), up to four sums a point, in start.
const F_CAP: u32 = 16u;

const MASK_RATE: f32 = 0.6;
const PLANE_LEAN: f32 = 0.8;

struct CopyU {
    c: vec4<f32>,
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
    way: vec4<f32>,
    lean: vec4<f32>,
}

struct DabU {
    // tool, copies, stamp (this dab's number), flags
    h0: vec4<u32>,
    // points, pages, most pages a read takes, stroke number
    h1: vec4<u32>,
    // radius, strength, how far a full dab moves, how thick a layer is
    h2: vec4<f32>,
    // how far the search reaches, sign, how many dabs this one stands for (Stroke::merged), how many mirror planes Inflate holds points off
    h3: vec4<f32>,
    // Grab's offset
    h4: vec4<f32>,
    copies: array<CopyU, 16>,
    // Inflate's mirror planes: a normal and how far the plane is along it (brush.rs, `held_off_plane`)
    planes: array<vec4<f32>, 4>,
}

@group(0) @binding(0) var<storage, read_write> verts: array<u32>;
@group(0) @binding(1) var<storage, read_write> ctl: array<atomic<u32>>;
@group(0) @binding(2) var<storage, read_write> bounds: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> tris: array<u32>;
@group(0) @binding(4) var<storage, read> adj: array<u32>;
@group(0) @binding(5) var<storage, read> vt: array<u32>;
@group(0) @binding(6) var<storage, read> vn: array<u32>;
@group(0) @binding(7) var<storage, read_write> start: array<vec4<f32>>;
@group(0) @binding(8) var<storage, read_write> scratch: array<vec4<f32>>;
@group(0) @binding(9) var<storage, read> tables: array<f32>;
@group(0) @binding(10) var<storage, read_write> outbuf: array<u32>;
@group(1) @binding(0) var<uniform> dab: DabU;

fn ld(i: u32) -> u32 { return atomicLoad(&ctl[i]); }
fn st(i: u32, v: u32) { atomicStore(&ctl[i], v); }
fn ldf(i: u32) -> f32 { return bitcast<f32>(atomicLoad(&ctl[i])); }
fn stf(i: u32, v: f32) { atomicStore(&ctl[i], bitcast<u32>(v)); }
fn stf4(i: u32, v: vec4<f32>) { stf(i, v.x); stf(i + 1u, v.y); stf(i + 2u, v.z); stf(i + 3u, v.w); }

fn nlist() -> u32 { return min(ld(C_LIST), LISTCAP); }
fn nring() -> u32 { return min(ld(C_RING), RINGCAP); }

fn pbase() -> u32 { return C_DIRTY + 2u + dab.h1.y; }

fn vpos(v: u32) -> vec3<f32> {
    let b = v * 5u;
    return vec3<f32>(bitcast<f32>(verts[b]), bitcast<f32>(verts[b + 1u]), bitcast<f32>(verts[b + 2u]));
}
fn put_pos(v: u32, p: vec3<f32>) {
    let b = v * 5u;
    verts[b] = bitcast<u32>(p.x);
    verts[b + 1u] = bitcast<u32>(p.y);
    verts[b + 2u] = bitcast<u32>(p.z);
}
fn vnrm(v: u32) -> vec3<f32> {
    let b = v * 5u;
    let xy = unpack2x16snorm(verts[b + 3u]);
    let z = unpack2x16snorm(verts[b + 4u]).x;
    return vec3<f32>(xy.x, xy.y, z);
}
// A unit normal as one float, for the start copy's spare slot: octahedral, 12 bits a side, as a whole number (under 2^24, so a float holds it exactly).
fn oct_pack(n: vec3<f32>) -> f32 {
    var o = n.xy / max(abs(n.x) + abs(n.y) + abs(n.z), 1e-20);
    if n.z < 0.0 { o = (1.0 - abs(o.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), o >= vec2<f32>(0.0)); }
    let q = vec2<u32>(round(clamp(o * 0.5 + 0.5, vec2<f32>(0.0), vec2<f32>(1.0)) * 4095.0));
    return f32(q.x * 4096u + q.y);
}
fn oct_unpack(f: f32) -> vec3<f32> {
    let k = u32(f);
    let o = vec2<f32>(f32(k / 4096u), f32(k % 4096u)) / 4095.0 * 2.0 - 1.0;
    var n = vec3<f32>(o, 1.0 - abs(o.x) - abs(o.y));
    let t = max(-n.z, 0.0);
    n.x += select(t, -t, n.x >= 0.0);
    n.y += select(t, -t, n.y >= 0.0);
    return normalize(n);
}
fn put_nrm(v: u32, n: vec3<f32>) {
    let b = v * 5u;
    verts[b + 3u] = pack2x16snorm(n.xy);
    verts[b + 4u] = (verts[b + 4u] & 0xFFFF0000u) | (pack2x16snorm(vec2<f32>(n.z, 0.0)) & 0xFFFFu);
}
fn mask_byte(v: u32) -> u32 { return (verts[v * 5u + 4u] >> 16u) & 255u; }
fn put_mask_byte(v: u32, m: u32) {
    let b = v * 5u + 4u;
    verts[b] = (verts[b] & 0xFF00FFFFu) | (m << 16u);
}
fn alive(v: u32) -> bool { return adj[(v + 1u) * 2u] > adj[v * 2u]; }

fn falloff(t: f32) -> f32 {
    let x = clamp(t, 0.0, 1.0) * 256.0;
    let i = min(u32(x), 255u);
    let f = x - f32(i);
    let a = tables[1u + i];
    return a + (tables[2u + i] - a) * f;
}

// Rough and Edge, bit for bit as shape.rs has them: tables[258] is Rough, tables[259] Edge; GRAIN 0.18, EDGE_GRAIN 0.4, EDGE_PULL 0.45 and
// EDGE_SHIFT are shape.rs's numbers.
fn lattice(x: i32, y: i32, z: i32) -> f32 {
    var h = (bitcast<u32>(x) * 0x8da6b343u) ^ (bitcast<u32>(y) * 0xd8163841u) ^ (bitcast<u32>(z) * 0xcb1ab31fu);
    h ^= h >> 15u;
    h = h * 0x2c1b3c6du;
    h ^= h >> 12u;
    h = h * 0x297a2d39u;
    h ^= h >> 15u;
    return f32(h & 0x00ffffffu) / 16777215.0;
}
fn value_noise(p: vec3<f32>) -> f32 {
    let c = floor(p);
    let f = p - c;
    let u = f * f * (vec3<f32>(3.0) - 2.0 * f);
    let x = i32(c.x);
    let y = i32(c.y);
    let z = i32(c.z);
    let x00 = mix(lattice(x, y, z), lattice(x + 1, y, z), u.x);
    let x10 = mix(lattice(x, y + 1, z), lattice(x + 1, y + 1, z), u.x);
    let x01 = mix(lattice(x, y, z + 1), lattice(x + 1, y, z + 1), u.x);
    let x11 = mix(lattice(x, y + 1, z + 1), lattice(x + 1, y + 1, z + 1), u.x);
    return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}
fn noise2(p: vec3<f32>) -> f32 {
    return 0.65 * value_noise(p) + 0.35 * value_noise(p * 2.03 + vec3<f32>(17.1, 5.3, 9.7));
}
fn grain(pos: vec3<f32>, r: f32) -> f32 {
    let rough = tables[258];
    if rough <= 0.0 { return 1.0; }
    return 1.0 - rough * noise2(pos / (r * 0.18));
}
fn ragged(t: f32, pos: vec3<f32>, r: f32) -> f32 {
    let edge = tables[259];
    if edge <= 0.0 { return t; }
    return t / (1.0 - edge * 0.45 * noise2(pos / (r * 0.4) + vec3<f32>(41.3, -23.9, 7.7)));
}

fn stamp_at(i: i32, j: i32, side: i32) -> f32 {
    if i < 0 || j < 0 || i >= side || j >= side { return 0.0; }
    return tables[260u + u32(j * side + i)];
}

fn stamp_sample(u: f32, v: f32) -> f32 {
    if abs(u) >= 1.0 || abs(v) >= 1.0 { return 0.0; }
    let n = tables[0];
    let side = i32(n);
    let x = (u + 1.0) * 0.5 * n - 0.5;
    let y = (v + 1.0) * 0.5 * n - 0.5;
    let x0 = floor(x);
    let y0 = floor(y);
    let fx = x - x0;
    let fy = y - y0;
    let i = i32(x0);
    let j = i32(y0);
    let a = stamp_at(i, j, side);
    let top = a + (stamp_at(i + 1, j, side) - a) * fx;
    let c = stamp_at(i, j + 1, side);
    let bottom = c + (stamp_at(i + 1, j + 1, side) - c) * fx;
    return top + (bottom - top) * fy;
}

fn any_ortho(n: vec3<f32>) -> vec3<f32> {
    let sg = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (sg + n.z);
    let b = n.x * n.y * a;
    return vec3<f32>(b, sg + n.y * n.y * a, -n.y);
}

fn unit_or(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let l = length(v);
    if l > 1e-30 { return v / l; }
    return fallback;
}

fn listed(p: u32) -> bool { return ld(pbase() + p * 4u) == dab.h0.z; }

fn ring_push(n: u32) {
    let idx = atomicAdd(&ctl[C_RING], 1u);
    if idx < RINGCAP { st(C_RING + 1u + idx, n); }
}

// Every neighbour of a point that moved, in a page the dab didn't list, needs its normal made again.
fn ring_of(v: u32) {
    for (var i = adj[v * 2u + 1u]; i < adj[(v + 1u) * 2u + 1u]; i++) {
        let n = vn[i];
        if !listed(n / PAGE) { ring_push(n); }
    }
}

@compute @workgroup_size(1)
fn begin() {
    st(C_LIST, 0u);
    st(C_RING, 0u);
}

@compute @workgroup_size(1)
fn begin_ring() {
    st(C_RING, 0u);
}

@compute @workgroup_size(64)
fn pick_pages(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = gid.x;
    if p >= dab.h1.y { return; }
    let lo = bounds[p * 2u].xyz;
    let hi = bounds[p * 2u + 1u].xyz;
    var hit = false;
    for (var k = 0u; k < dab.h0.y; k++) {
        let c = dab.copies[k].c.xyz;
        let d = c - clamp(c, lo, hi);
        if dot(d, d) <= dab.h3.x * dab.h3.x { hit = true; }
    }
    if hit {
        let idx = atomicAdd(&ctl[C_LIST], 1u);
        if idx < LISTCAP { st(C_LIST + 1u + idx, p); }
    }
}

// Notes each listed page (so a point past them is known as one, and the window reads the page back) and, for Clay and Grab, copies
// the page as the stroke found it the first time the stroke reaches it.
@compute @workgroup_size(256)
fn prep(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let ok = wid.x < nlist();
    let p = select(0u, ld(C_LIST + 1u + wid.x), ok);
    let b = pbase() + p * 4u;
    let had = ld(b + 1u) == dab.h1.w || !ok;
    if lid == 0u && ok {
        st(b, dab.h0.z);
        if ld(b + 2u) == 0u {
            st(b + 2u, 1u);
            // The list wraps: a page is in it once at most, so it never holds more than the model's pages, but the count only goes back to nought when the window has read the lot.
            let idx = atomicAdd(&ctl[C_DIRTY], 1u);
            st(C_DIRTY + 2u + idx % dab.h1.y, p);
        }
    }
    if (dab.h0.w & (F_INDEXED | F_CAP)) != 0u {
        if !had {
            // A mirrored stroke's sums begin at nought on each page as it first reaches it.
            let cap = (dab.h0.w & F_CAP) != 0u;
            for (var i = lid; i < PAGE; i += 256u) {
                let v = p * PAGE + i;
                if v < dab.h1.x { start[v] = select(vec4<f32>(vpos(v), 0.0), vec4<f32>(0.0), cap); }
            }
        }
        workgroupBarrier();
        if lid == 0u && ok { st(b + 1u, dab.h1.w); }
    }
}

var<workgroup> shA: array<vec4<f32>, 256>;
var<workgroup> shB: array<vec4<f32>, 256>;

// The surface under each copy of the dab, a page's share of it: the normals and the points, weighted by the falloff.
@compute @workgroup_size(256)
fn surf_a(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let slot = wid.x;
    let ok = slot < nlist();
    let p = select(0u, ld(C_LIST + 1u + slot), ok);
    let r = dab.h2.x;
    let indexed = (dab.h0.w & F_INDEXED) != 0u;
    for (var k = 0u; k < dab.h0.y; k++) {
        var ns = vec3<f32>(0.0);
        var ps = vec3<f32>(0.0);
        var ws = 0.0;
        let c = dab.copies[k].c.xyz;
        for (var i = lid; i < PAGE; i += 256u) {
            let v = p * PAGE + i;
            if v >= dab.h1.x || !ok { break; }
            if !alive(v) { continue; }
            let pos = vpos(v);
            let d = distance(pos, c);
            if d < r {
                let w = falloff(d / r);
                // A stroke that keeps its points leans with their normals as they began too (brush.rs, `surface_sums`): a point it has moved
                // takes the one kept as it first moved (see apply1), and one it hasn't, its own as it is now, as on the processor.
                if indexed {
                    let s0 = start[v];
                    ns += select(vnrm(v), oct_unpack(s0.w), any(s0.xyz != pos)) * w;
                    ps += s0.xyz * w;
                } else {
                    ns += vnrm(v) * w;
                    ps += pos * w;
                }
                ws += w;
            }
        }
        shA[lid] = vec4<f32>(ns, ws);
        shB[lid] = vec4<f32>(ps, 0.0);
        workgroupBarrier();
        for (var s = 128u; s > 0u; s = s >> 1u) {
            if lid < s {
                shA[lid] += shA[lid + s];
                shB[lid] += shB[lid + s];
            }
            workgroupBarrier();
        }
        if lid == 0u && ok {
            let o = C_PART + (slot * MAXC + k) * 8u;
            stf4(o, shA[0]);
            stf4(o + 4u, shB[0]);
        }
        workgroupBarrier();
    }
}

@compute @workgroup_size(64)
fn surf_b(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let k = wid.x;
    let ok = k < dab.h0.y;
    let cnt = select(0u, nlist(), ok);
    var ns = vec3<f32>(0.0);
    var ps = vec3<f32>(0.0);
    var ws = 0.0;
    for (var s = lid; s < cnt; s += 64u) {
        let o = C_PART + (s * MAXC + k) * 8u;
        ns += vec3<f32>(ldf(o), ldf(o + 1u), ldf(o + 2u));
        ws += ldf(o + 3u);
        ps += vec3<f32>(ldf(o + 4u), ldf(o + 5u), ldf(o + 6u));
    }
    shA[lid] = vec4<f32>(ns, ws);
    shB[lid] = vec4<f32>(ps, 0.0);
    workgroupBarrier();
    for (var s = 32u; s > 0u; s = s >> 1u) {
        if lid < s {
            shA[lid] += shA[lid + s];
            shB[lid] += shB[lid + s];
        }
        workgroupBarrier();
    }
    if lid == 0u && ok {
        let o = C_SURF + k * 8u;
        let w = shA[0].w;
        if w > 1e-6 {
            stf4(o, vec4<f32>(unit_or(shA[0].xyz, vec3<f32>(0.0, 1.0, 0.0)), 1.0));
            stf4(o + 4u, vec4<f32>(shB[0].xyz / w, 0.0));
        } else {
            stf4(o, vec4<f32>(0.0, 1.0, 0.0, 0.0));
            stf4(o + 4u, vec4<f32>(0.0));
        }
    }
}

// The four slots of start a copy lays for, from its bits (CopyU m0.w).
fn slot_bits(b: u32) -> vec4<f32> {
    return vec4<f32>(f32(b & 1u), f32((b >> 1u) & 1u), f32((b >> 2u) & 1u), f32((b >> 3u) & 1u));
}

// Inflate's move of a point from where it is (`at0`) to `to` with the part that takes it towards a mirror plane held back: all of it on the plane, to nothing a radius out (brush.rs).
fn held_off_plane(pl: vec4<f32>, at0: vec3<f32>, to: vec3<f32>, radius: f32) -> vec3<f32> {
    let off = pl.xyz * (dot(at0, pl.xyz) - pl.w);
    let len = length(off);
    if len <= 0.0 { return to; }
    let way = off / len;
    let toward = dot(to - at0, way);
    if toward >= 0.0 { return to; }
    return to - way * (toward * clamp(1.0 - len / max(radius, 1e-9), 0.0, 1.0));
}

// Puts what a point wants where it goes: its new place (w = 1 when it moves), or for the mask the new value.
fn commit(v: u32, s: vec4<f32>) {
    if dab.h0.x == T_MASK {
        let m = u32(round(s.w * 255.0));
        if m != mask_byte(v) { put_mask_byte(v, m); }
    } else if s.w > 0.5 {
        put_pos(v, s.xyz);
        ring_of(v);
    }
}

// What each point of a listed page wants: the new place (w = 1 when it moves), or for the mask the new value.
@compute @workgroup_size(256)
fn apply1(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let slot = wid.x;
    if slot >= nlist() { return; }
    let p = ld(C_LIST + 1u + slot);
    let tool = dab.h0.x;
    let r = dab.h2.x;
    let strength = dab.h2.y;
    let reach = dab.h2.z;
    let layer = dab.h2.w;
    let sg = dab.h3.y;
    let stamped = (dab.h0.w & F_STAMP) != 0u;
    let indexed = (dab.h0.w & F_INDEXED) != 0u;
    for (var i = lid; i < PAGE; i += 256u) {
        let v = p * PAGE + i;
        let at = slot * PAGE + i;
        if v >= dab.h1.x { scratch[at] = vec4<f32>(0.0); continue; }
        let pos = vpos(v);
        let old_mask = f32(mask_byte(v)) / 255.0;
        if tool == T_SMOOTH { scratch[at] = vec4<f32>(pos, 0.0); }
        if !alive(v) { continue; }
        let free = 1.0 - old_mask;
        if tool != T_MASK && free <= 0.0 { continue; }
        let nr = vnrm(v);
        var dsum = vec3<f32>(0.0);
        var wsum = 0.0;
        var wmax = 0.0;
        // What each of the stroke's copies lays here this dab (F_CAP), a slot each.
        var add = vec4<f32>(0.0);
        for (var k = 0u; k < dab.h0.y; k++) {
            let cp = dab.copies[k];
            let s0 = ldf(C_SURF + k * 8u + 3u);
            let off = pos - cp.c.xyz;
            let d = length(off);
            if d >= cp.c.w { continue; }
            // The mask with no tip needs no surface; everything else says nothing where there is none.
            if s0 <= 0.0 && (tool != T_MASK || stamped) { continue; }
            let normal = vec3<f32>(ldf(C_SURF + k * 8u), ldf(C_SURF + k * 8u + 1u), ldf(C_SURF + k * 8u + 2u));
            let plane = vec3<f32>(ldf(C_SURF + k * 8u + 4u), ldf(C_SURF + k * 8u + 5u), ldf(C_SURF + k * 8u + 6u));
            var w = 0.0;
            if stamped {
                let fl = cp.way.xyz - normal * dot(cp.way.xyz, normal);
                var along = any_ortho(normal);
                if length(fl) > 1e-30 { along = normalize(fl); }
                // A mirrored copy (way.w set) flips the way across, so it lays the tip's mirror image.
                var across = cross(normal, along);
                if cp.way.w > 0.5 { across = -across; }
                w = stamp_sample(dot(off, along) / r, -dot(off, across) / r);
            } else if d < r {
                w = falloff(ragged(d / r, pos, r)) * grain(pos, r);
            }
            if tool != T_MASK { w = w * free; }
            if w <= 0.0 { continue; }
            if tool == T_MASK {
                let nw = clamp(old_mask + strength * MASK_RATE * sg * w, 0.0, 1.0);
                if nw != old_mask {
                    dsum.x += nw - old_mask;
                    wsum += w;
                    wmax = max(wmax, w);
                    add += slot_bits(u32(cp.m0.w)) * w;
                }
                continue;
            }
            var nw = pos;
            if tool == T_DRAW {
                nw = pos + normal * (reach * w * sg);
            } else if tool == T_INFLATE {
                nw = pos + nr * (reach * w * sg);
            } else if tool == T_CLAY {
                var base = pos;
                if indexed { base = start[v].xyz; }
                let tgt = plane + normal * (layer * sg);
                let h = dot(pos - tgt, normal);
                if h * sg >= 0.0 { continue; }
                // A merged dab goes as far as the dabs it stands for (brush::approach, the same sum).
                let rate = clamp(w * 0.5, 0.0, 1.0);
                let n = max(dab.h3.z, 1.0);
                nw = pos - normal * (h * select(clamp(rate * n * (1.0 - rate * (n - 1.0) * 0.5), rate, 1.0), rate, n == 1.0));
                let rise = dot(pos - base, normal) * sg;
                let over = dot(nw - base, normal) * sg - max(layer, rise);
                if over > 0.0 { nw = nw - normal * (over * sg); }
            } else if tool == T_FLATTEN {
                var pn = normal;
                if (dab.h0.w & F_LEAN) != 0u {
                    let l = cp.lean.xyz;
                    pn = unit_or(normal + (l - normal * dot(l, normal)) * PLANE_LEAN, normal);
                }
                let h = dot(pos - plane, pn);
                nw = pos - pn * (h * w * strength * 0.5);
            } else if tool == T_SMOOTH {
                let a = adj[v * 2u + 1u];
                let b = adj[(v + 1u) * 2u + 1u];
                if b > a {
                    var sum = vec3<f32>(0.0);
                    for (var j = a; j < b; j++) { sum += vpos(vn[j]); }
                    let avg = sum / f32(b - a);
                    nw = mix(pos, avg, min(w * max(strength, 0.05), 1.0));
                }
            }
            dsum += nw - pos;
            wsum += w;
            wmax = max(wmax, w);
            add += slot_bits(u32(cp.m0.w)) * w;
        }
        let unit = abs(strength);
        if wsum > 0.0 && (dab.h0.w & F_CAP) != 0u && unit > 0.0 {
            // A stroke is its mirror image's stroke too: a point goes up by what the most worked copy's sum goes up by, not by both (brush.rs, `cap_copies`).
            let had = start[v];
            let now = had + add * unit;
            start[v] = now;
            let was = max(max(had.x, had.y), max(had.z, had.w));
            let most = max(max(now.x, now.y), max(now.z, now.w));
            wmax = clamp((most - was) / unit, 0.0, wmax);
        }
        if wsum > 0.0 {
            let delta = dsum * (wmax / wsum);
            var got = vec4<f32>(pos + delta, 1.0);
            if tool == T_INFLATE {
                for (var i = 0u; i < u32(dab.h3.w); i++) { got = vec4<f32>(held_off_plane(dab.planes[i], pos, got.xyz, r), 1.0); }
            }
            if tool == T_MASK { got = vec4<f32>(pos, clamp(old_mask + delta.x, 0.0, 1.0)); }
            // A kept point's normal is the one it had as it first moved (as `Before::keep` takes it on the processor), not as its page was reached.
            if indexed && all(start[v].xyz == pos) { start[v].w = oct_pack(vnrm(v)); }
            if tool == T_SMOOTH { scratch[at] = got; } else { commit(v, got); }
        }
    }
}

// Smooth's: puts what apply1 found where it goes (it read its neighbours' old places, so it couldn't do it as it went).
@compute @workgroup_size(256)
fn apply2(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let slot = wid.x;
    if slot >= nlist() { return; }
    let p = ld(C_LIST + 1u + slot);
    for (var i = lid; i < PAGE; i += 256u) {
        let v = p * PAGE + i;
        if v >= dab.h1.x { break; }
        commit(v, scratch[slot * PAGE + i]);
    }
}

fn normal_at(v: u32) {
    if !alive(v) { return; }
    var sum = vec3<f32>(0.0);
    for (var j = adj[v * 2u]; j < adj[(v + 1u) * 2u]; j++) {
        let t = vt[j] * 3u;
        let a = vpos(tris[t]);
        let b = vpos(tris[t + 1u]);
        let c = vpos(tris[t + 2u]);
        sum += cross(b - a, c - a);
    }
    put_nrm(v, unit_or(sum, vec3<f32>(0.0, 1.0, 0.0)));
}

var<workgroup> shLo: array<vec4<f32>, 256>;
var<workgroup> shHi: array<vec4<f32>, 256>;

// The first LISTCAP workgroups take a listed page each: its normals and its bounds. The rest take the points past the pages whose normals
// a moved point touched.
@compute @workgroup_size(256)
fn finish(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    if wid.x >= LISTCAP {
        let i = (wid.x - LISTCAP) * 256u + lid;
        if i < nring() { normal_at(ld(C_RING + 1u + i)); }
        return;
    }
    let ok = wid.x < nlist();
    let p = select(0u, ld(C_LIST + 1u + wid.x), ok);
    var lo = vec3<f32>(1e30);
    var hi = vec3<f32>(-1e30);
    for (var i = lid; i < PAGE; i += 256u) {
        let v = p * PAGE + i;
        if v >= dab.h1.x || !ok { break; }
        normal_at(v);
        if !alive(v) { continue; }
        let q = vpos(v);
        lo = min(lo, q);
        hi = max(hi, q);
    }
    shLo[lid] = vec4<f32>(lo, 0.0);
    shHi[lid] = vec4<f32>(hi, 0.0);
    workgroupBarrier();
    for (var s = 128u; s > 0u; s = s >> 1u) {
        if lid < s {
            shLo[lid] = vec4<f32>(min(shLo[lid].xyz, shLo[lid + s].xyz), 0.0);
            shHi[lid] = vec4<f32>(max(shHi[lid].xyz, shHi[lid + s].xyz), 0.0);
        }
        workgroupBarrier();
    }
    if lid == 0u && ok {
        bounds[p * 2u] = shLo[0];
        bounds[p * 2u + 1u] = shHi[0];
    }
}

// Grab: each point it holds goes to where it stood as the stroke began plus the drag, turned each copy's way and held by how firmly
// the copies hold it.
@compute @workgroup_size(256)
fn grab_apply(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    if wid.x >= nlist() { return; }
    let p = ld(C_LIST + 1u + wid.x);
    let r = dab.h2.x;
    for (var i = lid; i < PAGE; i += 256u) {
        let v = p * PAGE + i;
        if v >= dab.h1.x { break; }
        if !alive(v) { continue; }
        let free = 1.0 - f32(mask_byte(v)) / 255.0;
        if free <= 0.0 { continue; }
        let base = start[v].xyz;
        var wsum = 0.0;
        var wmax = 0.0;
        var turn = mat3x3<f32>(vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0));
        for (var k = 0u; k < dab.h0.y; k++) {
            let cp = dab.copies[k];
            let d = distance(base, cp.c.xyz);
            if d < r {
                let w = falloff(d / r) * free;
                if w > 0.0 {
                    wsum += w;
                    wmax = max(wmax, w);
                    turn += mat3x3<f32>(cp.m0.xyz, cp.m1.xyz, cp.m2.xyz) * w;
                }
            }
        }
        if wsum > 0.0 {
            let q = base + (turn * dab.h4.xyz) * (wmax / wsum);
            put_pos(v, q);
            ring_of(v);
        }
    }
}

@compute @workgroup_size(1)
fn extract_args() {
    let cnt = ld(C_DIRTY);
    let taken = ld(C_DIRTY + 1u);
    var left = 0u;
    if cnt > taken { left = cnt - taken; }
    let n = min(left, dab.h1.z);
    st(C_EXT, n);
    st(C_EXT + 1u, taken);
    st(C_ARGS + 9u, n);
    st(C_ARGS + 10u, 1u);
    st(C_ARGS + 11u, 1u);
    outbuf[0] = n;
    outbuf[1] = left - n;
    if taken + n >= cnt {
        st(C_DIRTY, 0u);
        st(C_DIRTY + 1u, 0u);
    } else {
        st(C_DIRTY + 1u, taken + n);
    }
}

@compute @workgroup_size(256)
fn extract(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let i = wid.x;
    if i >= ld(C_EXT) { return; }
    let p = ld(C_DIRTY + 2u + (ld(C_EXT + 1u) + i) % dab.h1.y);
    if lid == 0u {
        outbuf[2u + i] = p;
        st(pbase() + p * 4u + 2u, 0u);
    }
    let words = dab.h1.x * 5u;
    for (var j = lid; j < PAGE_WORDS; j += 256u) {
        let src = p * PAGE_WORDS + j;
        var w = 0u;
        if src < words { w = verts[src]; }
        outbuf[2u + TAKEMAX + i * PAGE_WORDS + j] = w;
    }
}
