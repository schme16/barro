"""Builds the three animal starters from the Blender exports: python3 -I build_animals.py <raw dir> <out dir>.

Face set numbers: dog and cat 1 head, 2 torso, 3 legs, 4 tail; bird 1 head, 2 torso, 3 wings, 4 legs, 5 tail (src/starters.rs lists them).
The Blender step (bl_animal_export.py) has welded, smoothed and subdivided each animal; this one turns it to Barro's axes (y up, nose to
+Z), cuts it on the middle plane and mirrors it so both sides match to the last digit, names the parts, sizes it and packs it.
"""
import sys, os
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import numpy as np
import starterlib as L

RAW, OUT = sys.argv[1], sys.argv[2]

PASSES = 8

def to_barro(p):
    return np.stack([p[:, 0], p[:, 2], -p[:, 1]], 1)   # the files are Z up and face -Y

def components(n, tris):
    parent = np.arange(n)
    def find(x):
        while parent[x] != x:
            parent[x] = parent[parent[x]]; x = parent[x]
        return x
    for a, b in np.concatenate([tris[:, [0, 1]], tris[:, [1, 2]]]).tolist():
        ra, rb = find(a), find(b)
        if ra != rb: parent[ra] = rb
    return np.array([find(i) for i in range(n)])

def nearest(src, pts, chunk=None):
    """The index of the nearest source point for each of pts."""
    chunk = chunk or max(16, int(2.5e7 // (len(src) * 3)))
    out = np.empty(len(pts), np.int64)
    for i in range(0, len(pts), chunk):
        d = ((pts[i:i + chunk, None, :] - src[None, :, :]) ** 2).sum(2)
        out[i:i + chunk] = d.argmin(1)
    return out

def surface_samples(sp, tris, n=4):
    """Points all over the source's triangles (a grid of barycentric weights on each), and the triangle each came from: a coarse model's
    corners are far apart, and the nearest corner alone draws ragged borders."""
    w = [(i / n, j / n, (n - i - j) / n) for i in range(n + 1) for j in range(n + 1 - i)]
    pts = np.concatenate([sp[tris[:, 0]] * a + sp[tris[:, 1]] * b + sp[tris[:, 2]] * c for a, b, c in w])
    return pts, np.tile(np.arange(len(tris)), len(w))

# -- naming the parts ---------------------------------------------------------------------------------------------------------------

def dog_labels(sp, bone, p, tris):
    """The Quaternius rig names its bones for the part they move: the head, ears and the neck up from its base are the head, the legs and feet the legs, the tail from its second bone on the tail (the root is rump)."""
    lab = np.zeros(len(sp), np.int64)
    for i, b in enumerate(bone.tolist()):
        if b.startswith(('Head', 'Ear', 'Neck2', 'Neck3')): lab[i] = 1
        elif b.startswith('Tail') and b != 'Tail1': lab[i] = 4
        elif ('Leg' in b and 'Shoulder' not in b) or b.startswith(('FF', 'IK')): lab[i] = 3
        else: lab[i] = 2
    return lab[nearest(sp, p)]

def cat_labels(sp, bone, p, tris):
    """Empire's cat has no rig, so the parts are cut by where they sit in the side view, in shares of the box (found by looking at it, with the
    nose to the left): the head is what stands in front of the neck and above the line from the withers down to the throat, the legs are
    everything below the belly line and the haunch down to the hind leg, and the tail is what trails behind the rump."""
    lo, hi = p.min(0), p.max(0)
    x = (1 - (p[:, 2] - lo[2]) / (hi[2] - lo[2])) * 827.0   # along the cat from the nose, in the pixels of the side view this was cut by
    y = (1 - (p[:, 1] - lo[1]) / (hi[1] - lo[1])) * 511.0   # down from the ear tips
    lab = np.full(len(p), 2, np.int64)
    lab[(y > 335) | ((x > 440) & (y > 290))] = 3
    lab[(x >= 537) & (y < 270)] = 4
    lab[(x < 215) & (y < 130 + (215 - x) * 0.35)] = 1
    return lab

def bird_labels(sp, bone, p, tris):
    """The model is loose shells: the body ball, a wing each side, a foot each, a beak, a crest and a tail. A shell's name comes from where it
    sits; the head is the beak, the crest and the front and top of the ball."""
    comp = components(len(sp), tris)
    ids, cnt = np.unique(comp, return_counts=True)
    body = ids[cnt.argmax()]
    lo, hi = sp.min(0), sp.max(0)
    names = {int(body): 2}
    for c in ids:
        if c == body: continue
        ctr = sp[comp == c].mean(0)
        u = (ctr[1] - lo[1]) / (hi[1] - lo[1]); w = (ctr[2] - lo[2]) / (hi[2] - lo[2]); side = abs(ctr[0]) / (hi[0] - lo[0])
        if side > 0.25 and u > 0.15: names[int(c)] = 3     # wings
        elif u < 0.15: names[int(c)] = 4                    # feet
        elif w < 0.25: names[int(c)] = 5                    # tail
        else: names[int(c)] = 1                             # beak and crest
    pts, owner = surface_samples(sp, tris)
    tri_lab = np.array([names[int(comp[t[0]])] for t in tris])
    lab = tri_lab[owner][nearest(pts, p)]
    lo, hi = p.min(0), p.max(0)
    u = (p[:, 1] - lo[1]) / (hi[1] - lo[1]); w = (p[:, 2] - lo[2]) / (hi[2] - lo[2])
    lab[(lab == 2) & (u > 0.66) & (w > 0.5)] = 1           # the front and top of the ball is the head
    return lab

# -- the file ------------------------------------------------------------------------------------------------------------------------

def build(name, raw, labeller, scale_by, size):
    d = np.load(f'{RAW}/{raw}.npz')
    co, q = L.load_quads(f'{RAW}/{raw}.npz')
    co, q, _, _ = L.weld(co, q)
    p, sp = to_barro(co), to_barro(d['src_co'])
    ext = p.max(0) - p.min(0)
    s = size / {'length': ext[2], 'height': ext[1], 'longest': ext.max()}[scale_by]
    p, sp = p * s, sp * s
    mid = (p.min(0) + p.max(0)) / 2     # the middle plane is the middle of its box (the files are modelled symmetric)
    p, sp = p - mid, sp - mid
    vlab = labeller(sp, d['src_bone'], p, d['src_tris'])
    finish(name, p, q, vlab)

def finish(name, p, q, vlab):
    nb = L.quad_neighbours(q)
    ql = L.quad_labels(vlab, q, nb, passes=PASSES, nlabels=8)   # a vote with the neighbours: it irons the ragged borders a nearest-point label draws
    hp, ht, srcq = L.cut_half(p, q)
    sets = ql[srcq]
    hp, ht, sets, _step, dropped, joined = L.quantise_weld(hp, ht, sets)
    if dropped or joined: print(f'  on the grid: {joined} points joined, {dropped} triangles collapsed')
    fp, ft, _ = L.mirror_full(hp, ht, np.zeros(len(ht), np.int64))
    vol = L.signed_volume(fp, ft)
    if vol < 0:
        ht = ht[:, [0, 2, 1]]; ft = ft[:, [0, 2, 1]]; vol = -vol
    rep = L.edge_report(ft); shells = L.components(len(fp), ft)
    size = L.pack(f'{OUT}/{name}.bstr', hp, ht, sets, True)
    cnt = {int(k): int((sets == k).sum()) * 2 for k in np.unique(sets)}
    ext = fp.max(0) - fp.min(0)
    print(f'{name}: {len(fp)} points, {len(ft)} triangles, {size/1024:.0f} KiB, box {ext[0]:.4f} x {ext[1]:.4f} x {ext[2]:.4f} m, half extent {ext[0]/2:.4f} {ext[1]/2:.4f} {ext[2]/2:.4f}, volume {vol:.5f} m3, edges(open,nonmanifold,flipped)={rep}, shells={shells}, sets={cnt}')
    np.savez_compressed(f'{OUT}/{name}_full.npz', p=fp, t=ft, s=np.concatenate([sets, sets]))


if __name__ == '__main__':
    which = set(sys.argv[3:])
    jobs = [
        # (name, export, labeller, what size measures, size in metres)
        ('dog', 'dog', dog_labels, 'length', 0.95),
        ('cat', 'cat', cat_labels, 'length', 0.709),
        ('bird', 'bird', bird_labels, 'length', 0.20),
    ]
    for name, raw, lab, by, size in jobs:
        if which and name not in which: continue
        build(name, raw, lab, by, size)
