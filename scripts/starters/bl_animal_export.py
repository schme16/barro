"""Runs inside Blender (background mode): reads one animal (.glb, .gltf or .fbx), cleans it and writes the result as an .npz for build_animals.py.

    blender -b --factory-startup --disable-autoexec -noaudio --python bl_animal_export.py -- in.glb out.npz [voxel size in m] [subdivision levels] [smoothing passes] [levels before the remesh]

glTF and FBX hold data and no script, and nothing in the file runs. The model is read as it stands (no armature pose is applied), every mesh with
faces is joined in world space (the stray helper sphere some Quaternius files carry is skipped; a mesh of quads keeps its quads), and points on top of each other are welded.
Then, if you ask for levels before the remesh, each shell is smoothed by Catmull-Clark first, so the remesh doesn't copy the input's flat faces. Then, if you give a voxel size, the shell is rebuilt as one skin (the Remesh modifier, so shells that cross each other become one and
small gaps close), the stair steps that leaves are smoothed away (Smooth modifier, one pass each), and each subdivision level smooths it with Catmull-Clark (a triangle becomes three quads, a quad four).

Written: co/quads (the result), src_co/src_tris/src_bone (the welded input and, for each of its points, the name of the bone that weighs most on it,
so the builder can name the parts from the rig's own bone names, or from which loose shell a point sits on).
"""
import sys, bpy, bmesh, numpy as np

args = sys.argv[sys.argv.index('--') + 1:]
src, dst = args[0], args[1]
voxel = float(args[2]) if len(args) > 2 else 0.0
levels = int(args[3]) if len(args) > 3 else 0
smooth = int(args[4]) if len(args) > 4 else 0
pre = int(args[5]) if len(args) > 5 else 0
bpy.ops.wm.read_factory_settings(use_empty=True)
if src.lower().endswith('.fbx'): bpy.ops.import_scene.fbx(filepath=src)
else: bpy.ops.import_scene.gltf(filepath=src)
cos, tris, bones, polys = [], [], [], []
base = 0
for o in bpy.data.objects:
    if o.type != 'MESH' or o.name.startswith('Icosphere') or len(o.data.polygons) == 0:
        continue
    me = o.data
    me.calc_loop_triangles()
    mw = np.array(o.matrix_world)
    co = np.empty(len(me.vertices) * 3); me.vertices.foreach_get('co', co); co = co.reshape(-1, 3)
    co = co @ mw[:3, :3].T + mw[:3, 3]
    tv = np.empty(len(me.loop_triangles) * 3, np.int64); me.loop_triangles.foreach_get('vertices', tv)
    ps = np.empty(len(me.polygons), np.int32); me.polygons.foreach_get('loop_start', ps)
    pt = np.empty(len(me.polygons), np.int32); me.polygons.foreach_get('loop_total', pt)
    pl = np.empty(len(me.loops), np.int64); me.loops.foreach_get('vertex_index', pl)
    polys += [(pl[a:a + n] + base).tolist() for a, n in zip(ps, pt)]
    gname = [g.name for g in o.vertex_groups]
    vb = []
    for v in me.vertices:
        best, bw = '', 0.0
        for g in v.groups:
            if g.weight > bw: best, bw = gname[g.group], g.weight
        vb.append(best)
    cos.append(co); tris.append(tv.reshape(-1, 3) + base); bones.append(np.array(vb, dtype='U40')); base += len(co)
co = np.concatenate(cos); tr = np.concatenate(tris); bone = np.concatenate(bones)

me = bpy.data.meshes.new('animal')
# a model made of quads (Empire's cat) keeps them, so a level of smoothing isn't asked for just to get quads; triangles stay as they were
me.from_pydata(co.tolist(), [], polys if any(len(f) > 3 for f in polys) else tr.tolist())
bm = bmesh.new(); bm.from_mesh(me)
bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=1e-5)
bmesh.ops.delete(bm, geom=[f for f in bm.faces if len({v.index for v in f.verts}) < 3], context='FACES')
bm.to_mesh(me); bm.free()
# the welded input, for naming parts: the point each welded one came from is the nearest
w = np.empty(len(me.vertices) * 3); me.vertices.foreach_get('co', w); w = w.reshape(-1, 3)
d2 = ((w[:, None, :] - co[None, ::1, :]) ** 2).sum(2) if len(w) * len(co) < 4e7 else None
wb = bone[d2.argmin(1)] if d2 is not None else np.array([''] * len(w), dtype='U40')
ob = bpy.data.objects.new('animal', me); bpy.context.scene.collection.objects.link(ob)
bpy.context.view_layer.objects.active = ob
if pre > 0:
    m = ob.modifiers.new('presmooth', 'SUBSURF'); m.levels = pre; m.render_levels = pre
if voxel > 0:
    m = ob.modifiers.new('remesh', 'REMESH'); m.mode = 'VOXEL'; m.voxel_size = voxel; m.adaptivity = 0.0; m.use_smooth_shade = True
if smooth > 0:
    m = ob.modifiers.new('smooth', 'SMOOTH'); m.factor = 0.5; m.iterations = smooth
if levels > 0:
    m = ob.modifiers.new('subsurf', 'SUBSURF'); m.levels = levels; m.render_levels = levels; m.subdivision_type = 'CATMULL_CLARK'
ev = ob.evaluated_get(bpy.context.evaluated_depsgraph_get()); em = ev.to_mesh()
n = len(em.vertices)
oc = np.empty(n * 3); em.vertices.foreach_get('co', oc); oc = oc.reshape(-1, 3)
start = np.empty(len(em.polygons), np.int32); em.polygons.foreach_get('loop_start', start)
tot = np.empty(len(em.polygons), np.int32); em.polygons.foreach_get('loop_total', tot)
lv = np.empty(len(em.loops), np.int32); em.loops.foreach_get('vertex_index', lv)
st = np.empty(len(me.loop_triangles) * 3, np.int64)
me.calc_loop_triangles(); me.loop_triangles.foreach_get('vertices', st)
np.savez_compressed(dst, co=oc, start=start, tot=tot, lv=lv, src_co=w, src_bone=wb, src_tris=st.reshape(-1, 3))
print('animal export', src, len(w), 'points in', n, 'out', np.bincount(tot))
