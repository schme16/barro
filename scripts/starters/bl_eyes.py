# Run inside Blender (background): the eyeballs, in the space of the body or head they belong to (its own scale applied, not where it was parked).
import bpy, numpy as np, sys, os
out = sys.argv[sys.argv.index('--')+1]
jobs = [
    ("male_real", "GEO-body_male_realistic", "GEO-body_male_realistic.eye.L"),
    ("female_real", "GEO-body_female_realistic", "GEO-body_female_realistic.eye.L"),
    ("male_styl", "GEO-body_male_stylized", "GEO-body_male_stylized.eye.L"),
    ("female_styl", "GEO-body_female_stylized", "GEO-body_female_stylized.eye.L"),
    ("head_real", "GEO-head_sculpting_realistic", "GEO-head_sculpting_realistic.sclera.L"),
]
dg = bpy.context.evaluated_depsgraph_get()
for name, parent, eye in jobs:
    p = bpy.data.objects[parent]; e = bpy.data.objects[eye]
    ev = e.evaluated_get(dg); me = ev.to_mesh()
    n = len(me.vertices)
    co = np.empty(n*3); me.vertices.foreach_get('co', co); co = co.reshape(-1, 3)
    M = np.array(p.matrix_world.inverted() @ e.matrix_world)
    co = (co @ M[:3, :3].T) + M[:3, 3]
    co = co @ np.array(p.matrix_basis)[:3, :3].T
    nf = len(me.polygons)
    tot = np.empty(nf, dtype=np.int32); me.polygons.foreach_get('loop_total', tot)
    start = np.empty(nf, dtype=np.int32); me.polygons.foreach_get('loop_start', start)
    lv = np.empty(len(me.loops), dtype=np.int32); me.loops.foreach_get('vertex_index', lv)
    np.savez_compressed(os.path.join(out, name + '_eye.npz'), co=co, start=start, tot=tot, lv=lv)
    print("EYE", name, n, nf, np.bincount(tot), co.min(0), co.max(0), flush=True)
    ev.to_mesh_clear()
