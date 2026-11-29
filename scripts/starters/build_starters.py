"""Builds the starter files from the Blender exports: python3 -I build_starters.py <raw dir> <out dir>. Face set numbers: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes."""
import sys, os, json
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import numpy as np
import starterlib as L
import regions as R

RAW, OUT = sys.argv[1], sys.argv[2]
LMDIR = sys.argv[3] if len(sys.argv) > 3 else RAW + '/..'
to_set = {R.HEAD: 1, R.TORSO: 2, R.ARMS: 3, R.LEGS: 4, R.HANDS: 5, R.FEET: 6}
EYES = 7

EYE_SCALE = float(os.environ.get('EYE_SCALE', '0.88'))   # a little smaller about its middle: the lids in the scans wrap the eyeball's own size, so at full size it pokes through

def eye_tris(path, scale=None):
    d = np.load(path); co, start, tot, lv = d['co'], d['start'], d['tot'], d['lv']
    c = co.mean(0); co = c + (co - c) * (EYE_SCALE if scale is None else scale) + np.array([0.0, float(os.environ.get('EYE_SHIFT', '0')), 0.0])
    tris = []
    for s, t in zip(start.tolist(), tot.tolist()):
        v = lv[s:s + t]
        for i in range(1, t - 1): tris.append([v[0], v[i], v[i + 1]])
    return co.astype(np.float64), np.array(tris, np.int64)

def to_barro(p):
    return np.stack([p[:, 0], p[:, 2], -p[:, 1]], 1)

def body(name, raw, lm, height, eyes=True, warp=None, label_from=None):
    co, q = L.load_quads(f'{RAW}/{raw}.npz')
    co, q, _, _ = L.weld(co, q)
    nb = L.quad_neighbours(q)
    vlab = R.label_points(co, lm)
    vmap = np.zeros(8, np.int64)
    for a, b in to_set.items(): vmap[a] = b
    ql = quad_labels_to_sets(vmap[vlab], q, nb)
    hp, ht, src = L.cut_half(co, q)
    sets = ql[src]
    if eyes:
        eco, et = eye_tris(f'{RAW}/{name_to_eye(raw)}.npz')
        assert (eco[:, 0] > 0).all(), "the eye is on the far side"
        base = len(hp)
        hp = np.concatenate([hp, eco]); ht = np.concatenate([ht, et + base]); sets = np.concatenate([sets, np.full(len(et), EYES)])
    return finish(name, hp, ht, sets, height, warp)

def name_to_eye(raw):
    return {'male_real_l2': 'male_real_eye', 'female_real_l2': 'female_real_eye', 'male_styl': 'male_styl_eye', 'female_styl': 'female_styl_eye', 'head_real': 'head_real_eye'}[raw]

def quad_labels_to_sets(vlab, q, nb):
    return L.quad_labels(vlab, q, nb, passes=2, nlabels=8)

def finish(name, hp, ht, sets, height, warp=None, mirror=True):
    p = to_barro(hp)
    if warp is not None: p = warp(p)
    lo, hi = p.min(0), p.max(0)
    if height: s = height / (hi[1] - lo[1])
    else: s = 1.0
    p = p * s
    lo, hi = p.min(0), p.max(0)
    mid = (lo + hi) / 2; mid[0] = 0.0
    p = p - mid
    p, ht, sets, _step, dropped, joined = L.quantise_weld(p, ht, sets)
    if dropped or joined: print(f'  on the grid: {joined} points joined, {dropped} triangles collapsed')
    # the winding must still be outward after the turn: checked on the whole
    if mirror: fp, ft, _ = L.mirror_full(p, ht, np.zeros(len(ht), np.int64))
    else: fp, ft = p, ht
    vol = L.signed_volume(fp, ft)
    if vol < 0:
        ht = ht[:, [0, 2, 1]]; ft = ft[:, [0, 2, 1]]; vol = -vol
    rep = L.edge_report(ft)
    comps = L.components(len(fp), ft)
    size = L.pack(f'{OUT}/{name}.bstr', p, ht, sets, mirror)
    cnt = {int(k): int((sets == k).sum()) * (2 if mirror else 1) for k in np.unique(sets)}
    print(f'{name}: {len(fp)} points, {len(ft)} triangles, {size/1024:.0f} KiB, height {fp[:,1].max()-fp[:,1].min():.3f}, volume {vol:.4f} m3, edges(open,nonmanifold,flipped)={rep}, shells={comps}, sets={cnt}')
    np.savez_compressed(f'{OUT}/{name}_full.npz', p=fp, t=ft, s=np.concatenate([sets, sets]) if mirror else sets)
    return fp, ft

if __name__ == '__main__':
    lm = lambda k: json.load(open(f'{LMDIR}/lm_{k}.json'))
    which = set(sys.argv[4:]) if len(sys.argv) > 4 else None
    jobs = [
        ('male', 'male_real_l2', lm('male_real'), 1.80),
        ('female', 'female_real_l2', lm('female_real'), 1.68),
        ('male_stylised', 'male_styl', lm('male_styl'), 1.80),
        ('female_stylised', 'female_styl', lm('female_styl'), 1.68),
    ]
    for name, raw, l, h in jobs:
        if which and name not in which: continue
        body(name, raw, l, h)


# -- the child, the head and the hand -------------------------------------------------------------------------------------------------

def smoothstep(a, b, x):
    t = np.clip((x - a) / (b - a), 0, 1); return t * t * (3 - 2 * t)

def child_warp(p):
    """Stylised man to a child of about six: a big head, a little more depth and width through the body. p is in Barro axes (y up), feet at the lowest."""
    p = p.copy()
    foot = p[:, 1].min()
    neck = foot + 1.50
    w = smoothstep(neck - 0.10, neck + 0.05, p[:, 1])            # 0 below the shoulders, 1 from the chin up
    sh = 1.28
    c = np.array([0.0, neck, 0.0])
    f = (1 + (sh - 1) * w)[:, None]
    p = c + (p - c) * f
    body = 1 - w
    p[:, 0] *= 1 + 0.10 * body
    p[:, 2] *= 1 + 0.12 * body
    return p

def head(name='head'):
    co, q = L.load_quads(f'{RAW}/head_real.npz')
    co, q, _, _ = L.weld(co, q)
    nb = L.quad_neighbours(q)
    vlab = np.ones(len(co), np.int64)
    ax = np.abs(co[:, 0])
    # the ears stand out of the side of the skull; the neck is whatever is under the line from the chin back to the base of the skull
    vlab[(ax > 0.074) & (co[:, 2] > 0.20) & (co[:, 2] < 0.29) & (co[:, 1] > -0.06) & (co[:, 1] < 0.005)] = 2
    jaw = np.minimum(0.15 + 0.7 * np.maximum(co[:, 1] + 0.10, 0.0), 0.215)
    vlab[co[:, 2] < jaw] = 3
    ql = L.quad_labels(vlab, q, nb, passes=2, nlabels=8)
    hp, ht, src = L.cut_half(co, q)
    sets = ql[src]
    eco, et = eye_tris(f'{RAW}/head_real_eye.npz', 0.78)   # the head's eyeballs sit tighter in their lids
    assert (eco[:, 0] > 0).all()
    hp = np.concatenate([hp, eco]); ht = np.concatenate([ht, et + len(hp) - len(eco)]); sets = np.concatenate([sets, np.full(len(et), 4)])
    return finish(name, hp, ht, sets, None)

FINGERS = {  # Blender axes, x across (thumb at +x), z up (fingers point down): (set number, bone start, bone end)
    3: ((0.042, -0.110), (0.053, -0.200)),   # index
    4: ((0.012, -0.110), (0.019, -0.210)),   # middle
    5: ((-0.0125, -0.110), (-0.012, -0.205)),  # ring
    6: ((-0.040, -0.110), (-0.051, -0.180)),  # little
}
THUMB = ((0.050, -0.040), (0.088, -0.108))

def hand(name='hand'):
    co, q = L.load_quads(f'{RAW}/hand_real.npz')
    co, q, _, _ = L.weld(co, q)
    nb = L.quad_neighbours(q)
    xz = co[:, [0, 2]]
    def segd(p, a, b):
        a = np.array(a); b = np.array(b); ab = b - a
        t = np.clip(((p - a) @ ab) / (ab @ ab), 0, 1)
        return np.linalg.norm(p - (a + t[:, None] * ab), axis=1)
    vlab = np.ones(len(co), np.int64)
    below = co[:, 2] < -0.118
    best = np.full(len(co), np.inf)
    for s, (a, b) in FINGERS.items():
        d = segd(xz, a, b)
        sel = below & (d < best)
        vlab[sel] = s; best = np.where(sel, d, best)
    dt = segd(xz, *THUMB)
    vlab[(dt < 0.026) & (co[:, 2] < -0.015) & (co[:, 0] > 0.04)] = 2
    ql = L.quad_labels(vlab, q, nb, passes=2, nlabels=8)
    # the points as they will stand: fingers up, the hand turned a quarter about X
    p = np.stack([co[:, 0], -co[:, 2], co[:, 1]], 1)
    lo, hi = p.min(0), p.max(0)
    mid = (lo + hi) / 2
    p = p - mid
    ht = L.quads_to_tris(p, q); sets = np.repeat(ql, 2)
    p, ht, sets, _step, dropped, joined = L.quantise_weld(p, ht, sets)
    if dropped or joined: print(f'  on the grid: {joined} points joined, {dropped} triangles collapsed')
    vol = L.signed_volume(p, ht)
    if vol < 0: ht = ht[:, [0, 2, 1]]; vol = -vol
    rep = L.edge_report(ht)
    size = L.pack(f'{OUT}/{name}.bstr', p, ht, sets, False)
    print(f'{name}: {len(p)} points, {len(ht)} triangles, {size/1024:.0f} KiB, size {p.max(0)-p.min(0)}, volume {vol:.5f}, edges={rep}, shells={L.components(len(p), ht)}, sets={ {int(k): int((sets==k).sum()) for k in np.unique(sets)} }')
    np.savez_compressed(f'{OUT}/{name}_full.npz', p=p, t=ht, s=sets)

if __name__ == '__main__':
    if not which or 'child' in which:
        body('child', 'male_styl', lm('male_styl'), 1.15, warp=child_warp)
    if not which or 'head' in which: head()
    if not which or 'hand' in which: hand()
