"""Helpers for turning Blender's base meshes into Barro starters. Pure numpy; reads only the .npz files the export script wrote."""
import numpy as np

def load_quads(path):
    d = np.load(path)
    co, start, tot, lv = d['co'], d['start'], d['tot'], d['lv']
    assert (tot == 4).all(), "only quads expected here"
    return co.astype(np.float64), lv.reshape(-1, 4).astype(np.int64)

def weld(co, quads, tol=1e-7):
    key = np.round(co / tol).astype(np.int64)
    _, first, inv = np.unique(key, axis=0, return_index=True, return_inverse=True)
    inv = inv.reshape(-1)
    co2 = co[first]
    q = inv[quads]
    # drop quads that collapsed to fewer than three distinct corners
    ok = np.array([len(set(r)) >= 3 for r in q.tolist()])
    q = q[ok]
    used = np.zeros(len(co2), bool); used[q.ravel()] = True
    remap = -np.ones(len(co2), np.int64); remap[used] = np.arange(used.sum())
    return co2[used], remap[q], len(co) - len(co2), int((~ok).sum())

def quads_to_tris(co, quads):
    """Splits each quad along its shorter diagonal (ties go to the 0-2 diagonal), keeping the winding."""
    a, b, c, d = (co[quads[:, i]] for i in range(4))
    d02 = ((a - c) ** 2).sum(1); d13 = ((b - d) ** 2).sum(1)
    use02 = d02 <= d13 * (1 + 1e-9)
    q = quads
    t1 = np.where(use02[:, None], q[:, [0, 1, 2]], q[:, [0, 1, 3]])
    t2 = np.where(use02[:, None], q[:, [0, 2, 3]], q[:, [1, 2, 3]])
    out = np.empty((len(q) * 2, 3), np.int64); out[0::2] = t1; out[1::2] = t2
    return out

def edge_report(tris):
    """(open edges, non-manifold edges, edges whose two triangles disagree on direction)."""
    e = np.concatenate([tris[:, [0, 1]], tris[:, [1, 2]], tris[:, [2, 0]]])
    lo = np.minimum(e[:, 0], e[:, 1]); hi = np.maximum(e[:, 0], e[:, 1])
    key = lo * (tris.max() + 1) + hi
    fwd = (e[:, 0] < e[:, 1]).astype(np.int64)
    order = np.argsort(key, kind='stable'); k = key[order]; f = fwd[order]
    brk = np.flatnonzero(np.diff(k)) + 1
    starts = np.concatenate([[0], brk]); ends = np.concatenate([brk, [len(k)]])
    cnt = ends - starts
    fsum = np.add.reduceat(f, starts)
    open_ = int((cnt == 1).sum()); nonman = int((cnt > 2).sum())
    flipped = int(((cnt == 2) & (fsum != 1)).sum())
    return open_, nonman, flipped

def signed_volume(co, tris):
    a, b, c = co[tris[:, 0]], co[tris[:, 1]], co[tris[:, 2]]
    return float(np.einsum('ij,ij->i', a, np.cross(b, c)).sum() / 6.0)

def components(n, tris):
    parent = np.arange(n)
    def find(x):
        while parent[x] != x:
            parent[x] = parent[parent[x]]; x = parent[x]
        return x
    for a, b in np.concatenate([tris[:, [0, 1]], tris[:, [1, 2]]]).tolist():
        ra, rb = find(a), find(b)
        if ra != rb: parent[ra] = rb
    return len({find(i) for i in range(n)})

def mirror_partner(co, cell=0.004):
    """For every point, the point nearest its mirror image in X (itself on the middle plane)."""
    n = len(co)
    mir = co * np.array([-1, 1, 1.0])
    key3 = np.floor(co / cell).astype(np.int64)
    off = 1 << 20
    def pack(k): return ((k[:, 0] + off) << 42) | ((k[:, 1] + off) << 21) | (k[:, 2] + off)
    keys = pack(key3); order = np.argsort(keys, kind='stable'); ks = keys[order]
    best = np.full(n, -1, np.int64); bd = np.full(n, np.inf)
    mk = np.floor(mir / cell).astype(np.int64)
    for dx in (-1, 0, 1):
        for dy in (-1, 0, 1):
            for dz in (-1, 0, 1):
                q = pack(mk + np.array([dx, dy, dz]))
                lo = np.searchsorted(ks, q, 'left'); hi = np.searchsorted(ks, q, 'right')
                for k in range(int((hi - lo).max())):
                    idx = lo + k; ok = idx < hi
                    cand = order[np.minimum(idx, n - 1)]
                    dd = ((co[cand] - mir) ** 2).sum(1)
                    better = ok & (dd < bd)
                    best[better] = cand[better]; bd[better] = dd[better]
    return best, np.sqrt(bd)

def symmetrise(co, quads, report=print):
    """Makes the point set exactly symmetric in X: each point goes halfway to its partner's reflection. Returns the new points, and whether it worked."""
    p, d = mirror_partner(co)
    inv = p[p] == np.arange(len(co))
    report(f"  mirror partners: {int(inv.sum())}/{len(co)} mutual, worst distance {d.max()*1000:.2f} mm, mean {d.mean()*1000:.3f} mm, self-partnered {int((p==np.arange(len(co))).sum())}")
    return p, inv

# -- cutting at the middle plane and mirroring -----------------------------------------------------------------------------------------

def cut_half(co, quads):
    """Keeps the x >= 0 half of the surface, cut exactly on the plane. Returns (points, triangles, source quad of each triangle)."""
    co = co.copy()
    co[np.abs(co[:, 0]) < 1e-4, 0] = 0.0
    xs = co[quads][:, :, 0]
    keep = (xs.max(1) > 0)           # some corner is strictly on the right
    allr = keep & (xs.min(1) >= 0)   # every corner is right of the plane or on it
    mixed = keep & ~allr
    pts = [co]; npts = len(co)
    cutpt = {}
    def cut_vertex(a, b):
        nonlocal npts
        k = (a, b) if a < b else (b, a)
        v = cutpt.get(k)
        if v is None:
            pa, pb = co[k[0]], co[k[1]]
            t = pa[0] / (pa[0] - pb[0])
            p = pa + (pb - pa) * t; p[0] = 0.0
            pts.append(p[None, :]); cutpt[k] = npts; v = npts; npts += 1
        return v
    tris = []; src = []
    qa = np.flatnonzero(allr)
    t = quads_to_tris(co, quads[qa])
    tris.append(t); src.append(np.repeat(qa, 2))
    # the quads the plane goes through: clip the polygon, then fan it
    extra = []; esrc = []
    for qi in np.flatnonzero(mixed).tolist():
        q = quads[qi].tolist(); poly = []
        for i in range(4):
            a, b = q[i], q[(i + 1) % 4]
            xa, xb = co[a, 0], co[b, 0]
            if xa >= 0: poly.append(a)
            if (xa > 0 and xb < 0) or (xa < 0 and xb > 0): poly.append(cut_vertex(a, b))
        # drop repeats (a corner on the plane next to its own cut)
        clean = []
        for v in poly:
            if not clean or clean[-1] != v: clean.append(v)
        if len(clean) > 1 and clean[0] == clean[-1]: clean.pop()
        if len(clean) < 3: continue
        for i in range(1, len(clean) - 1):
            extra.append([clean[0], clean[i], clean[i + 1]]); esrc.append(qi)
    if extra:
        tris.append(np.array(extra, np.int64)); src.append(np.array(esrc, np.int64))
    co2 = np.concatenate(pts); tris = np.concatenate(tris); src = np.concatenate(src)
    # drop triangles with no area, then renumber
    a, b, c = co2[tris[:, 0]], co2[tris[:, 1]], co2[tris[:, 2]]
    area = np.linalg.norm(np.cross(b - a, c - a), axis=1) * 0.5
    ok = area > 1e-12
    tris, src = tris[ok], src[ok]
    used = np.unique(tris.ravel()); remap = -np.ones(len(co2), np.int64); remap[used] = np.arange(len(used))
    co2 = co2[used]; tris = remap[tris]
    return co2, tris, src

def mirror_full(co2, tris, src):
    """The whole from its x >= 0 half: points on the plane are shared, the rest are copied with x negated and the winding turned."""
    onp = co2[:, 0] == 0.0
    new_id = np.where(onp, np.arange(len(co2)), len(co2) + np.cumsum(~onp) - 1)
    mirror_pts = co2[~onp] * np.array([-1.0, 1, 1])
    allp = np.concatenate([co2, mirror_pts])
    mt = new_id[tris][:, [0, 2, 1]]
    return allp, np.concatenate([tris, mt]), np.concatenate([src, src])

# -- labelling, packing -------------------------------------------------------------------------------------------------------------------------------

def quad_neighbours(quads):
    """For each quad, the quads sharing an edge (up to 4, -1 where there is none)."""
    n = len(quads)
    e = np.stack([quads[:, [i, (i + 1) % 4]] for i in range(4)], 1).reshape(-1, 2)
    lo = e.min(1); hi = e.max(1); key = lo * (quads.max() + 1) + hi
    owner = np.repeat(np.arange(n), 4)
    order = np.argsort(key, kind='stable'); k = key[order]; o = owner[order]
    same = np.flatnonzero(k[1:] == k[:-1])
    nb = -np.ones((n, 4), np.int64); fill = np.zeros(n, int)
    for i in same:
        a, b = o[i], o[i + 1]
        nb[a, fill[a]] = b; fill[a] += 1
        nb[b, fill[b]] = a; fill[b] += 1
    return nb

def quad_labels(vlab, quads, nb, passes=2, nlabels=8):
    """A label for each quad: the commonest among its corners, then smoothed by a vote with its neighbours."""
    votes = np.zeros((len(quads), nlabels), np.int32)
    for i in range(4): np.add.at(votes, (np.arange(len(quads)), vlab[quads[:, i]]), 1)
    lab = votes.argmax(1)
    for _ in range(passes):
        v = np.zeros((len(quads), nlabels), np.int32)
        v[np.arange(len(quads)), lab] += 2
        for k in range(4):
            ok = nb[:, k] >= 0
            np.add.at(v, (np.flatnonzero(ok), lab[nb[ok, k]]), 1)
        lab = v.argmax(1)
    return lab

STEP = 2.0 ** -19   # about 1.9 micrometres: fine enough that two lids a hair apart stay two lids, and a power of two so halving and mirroring are exact

def pack(path, half_pts, half_tris, sets, mirror):
    """The starter file: the points as 24-bit numbers on a grid, the triangles as differences, the sets, then deflated. If , only the x >= 0 half is stored."""
    import zlib, struct
    q = np.rint(np.asarray(half_pts, np.float64) / STEP).astype(np.int64)
    assert np.abs(q).max() < (1 << 23)
    planes = np.stack([(q >> (8 * b)) & 0xFF for b in range(3)], 1)    # [n, byte, axis]  (two's complement: the low 24 bits)
    planes = planes.transpose(2, 1, 0).astype(np.uint8)                  # [axis, byte, n]
    flat = np.asarray(half_tris, np.int64).ravel()
    d = np.diff(flat, prepend=0)
    zz = ((d << 1) ^ (d >> 63)).astype(np.uint32)   # zigzag
    tb = zz.view(np.uint8).reshape(-1, 4).T.copy()
    body = planes.tobytes() + tb.tobytes() + np.asarray(sets, np.uint8).tobytes()
    z = zlib.compress(body, 9)
    head = b'BSTR' + struct.pack('<BBHIIf', 2, 1 if mirror else 0, 0, len(half_pts), len(half_tris), STEP)
    open(path, 'wb').write(head + z)
    return len(head) + len(z)


def quantise_weld(pts, tris, sets):
    """Puts the points on the grid the file will use, joins any that land on the same grid point, and drops the triangles that collapse."""
    q = np.rint(pts / STEP).astype(np.int64)
    u, first, inv = np.unique(q, axis=0, return_index=True, return_inverse=True)
    inv = inv.reshape(-1)
    t = inv[tris]
    ok = (t[:, 0] != t[:, 1]) & (t[:, 1] != t[:, 2]) & (t[:, 0] != t[:, 2])
    order = np.argsort(first)      # first-seen order keeps the file's differences small
    rank = np.empty(len(order), np.int64); rank[order] = np.arange(len(order))
    t = rank[t[ok]]
    return u[order].astype(np.float64) * STEP, t, np.asarray(sets)[ok], STEP, int((~ok).sum()), len(pts) - len(u)
