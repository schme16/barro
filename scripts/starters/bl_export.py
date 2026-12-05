# Run inside Blender (background): evaluates each wanted object with its modifiers and writes points and polygons to .npz files.
import bpy, numpy as np, sys, os
out = sys.argv[sys.argv.index('--')+1]
jobs = [
    # (file name, object, multires level or None, extra subsurf levels)
    ("male_real_l2", "GEO-body_male_realistic", 2, 0),
    ("female_real_l2", "GEO-body_female_realistic", 2, 0),
    ("male_styl", "GEO-body_male_stylized", None, 1),
    ("female_styl", "GEO-body_female_stylized", None, 1),
    ("head_real", "GEO-head_sculpting_realistic", 1, 1),
    ("hand_real", "Hand  - Realistic", 1, 2),
]
dg = bpy.context.evaluated_depsgraph_get()
for name, obj, ml, sub in jobs:
    o = bpy.data.objects[obj]
    for m in list(o.modifiers):
        if m.type == 'MULTIRES' and ml is not None:
            m.levels = ml; m.render_levels = ml; m.sculpt_levels = ml
    if sub:
        s = o.modifiers.new("starter_sub", 'SUBSURF'); s.levels = sub; s.render_levels = sub; s.use_creases = True
    dg.update()
    ev = o.evaluated_get(dg)
    me = ev.to_mesh()
    n = len(me.vertices)
    co = np.empty(n*3, dtype=np.float64); me.vertices.foreach_get('co', co); co = co.reshape(-1, 3)
    # the object's own scale and rotation (not where it was parked in the file)
    M = np.array(o.matrix_basis)[:3, :3]
    co = co @ M.T
    nl = len(me.loops); nf = len(me.polygons)
    start = np.empty(nf, dtype=np.int32); me.polygons.foreach_get('loop_start', start)
    tot = np.empty(nf, dtype=np.int32); me.polygons.foreach_get('loop_total', tot)
    lv = np.empty(nl, dtype=np.int32); me.loops.foreach_get('vertex_index', lv)
    np.savez_compressed(os.path.join(out, name + '.npz'), co=co, start=start, tot=tot, lv=lv)
    print("EXPORT", name, n, nf, np.bincount(tot), co.min(0), co.max(0), flush=True)
    ev.to_mesh_clear()
    if sub:
        o.modifiers.remove(s)
