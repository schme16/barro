# What Blender does with a reply, without Barro: replies are written here by hand in the format io/reply.rs writes (and src/io/reply.rs's own tests read back),
# then brought back onto objects. Covers the shape key, moving the points, replacing the mesh, the mask and the face sets, and the ways it should refuse.
#
#   blender -b --factory-startup -P tools/blender/tests/replies.py        (a second or two, no GPU)
#
# Exits 0 when every check holds, 1 (with what failed printed) when not.

import json
import math
import os
import struct
import sys
import tempfile
import time

import bpy
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import barro_bridge  # noqa: E402

problems = []
WORK = tempfile.mkdtemp(prefix="barro-replies-")


def check(ok, text):
    print(("ok    " if ok else "FAIL  ") + text)
    if not ok:
        problems.append(text)


def write_reply(path, pos_gltf, tris, numbers=None, mask=None, face_sets=None, corner_uv=None, tri_material=None, names=None):
    """A reply as Barro writes it: positions in glTF's axes, the triangles, and the extras that were asked for."""
    n, m = len(pos_gltf), len(tris)
    parts, views, accessors, attrs = [], [], [], {}

    def add(array, kind, ctype, count, name=None, target=None):
        raw = np.ascontiguousarray(array).tobytes()
        offset = sum(len(p) for p in parts)
        view = {"buffer": 0, "byteOffset": offset, "byteLength": len(raw)}
        if target:
            view["target"] = target
        views.append(view)
        accessors.append({"bufferView": len(views) - 1, "componentType": ctype, "count": count, "type": kind})
        parts.append(raw + b"\0" * (-len(raw) % 4))
        if name:
            attrs[name] = len(accessors) - 1
        return len(accessors) - 1

    add(np.asarray(pos_gltf, dtype="<f4"), "VEC3", 5126, n, "POSITION", 34962)
    indices = add(np.asarray(tris, dtype="<u4"), "SCALAR", 5125, m * 3, None, 34963)
    if numbers is not None:
        add(np.asarray(numbers, dtype="<f4"), "SCALAR", 5126, n, "_BARRO_VID", 34962)
    if mask is not None:
        add(np.asarray(mask, dtype="<f4"), "SCALAR", 5126, n, "_BARRO_MASK", 34962)
    sets = add(np.asarray(face_sets, dtype="<u2"), "SCALAR", 5123, m) if face_sets is not None else None
    uv = add(np.asarray(corner_uv, dtype="<f4"), "VEC2", 5126, len(corner_uv)) if corner_uv is not None else None
    mat = add(np.asarray(tri_material, dtype="u1"), "SCALAR", 5121, m) if tri_material is not None else None
    blob = b"".join(parts)
    doc = {
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": attrs, "indices": indices, "mode": 4}]}],
        "buffers": [{"byteLength": len(blob)}],
        "bufferViews": views,
        "accessors": accessors,
        "extras": {"barro": {"version": 1, "orderKept": numbers is not None, "points": n, "triangles": m, "mask": mask is not None, "faceSets": sets, "cornerUv": uv, "triMaterial": mat, "materials": names}},
    }
    js = json.dumps(doc).encode()
    js += b" " * (-len(js) % 4)
    total = 12 + 8 + len(js) + 8 + len(blob)
    with open(path, "wb") as f:
        f.write(b"glTF" + struct.pack("<II", 2, total) + struct.pack("<I4s", len(js), b"JSON") + js + struct.pack("<I4s", len(blob), b"BIN\0") + blob)


def bring(how):
    """Bring back, with an error report (which raises in a script) read as a refusal."""
    try:
        return bpy.ops.barro.bring_back(how=how)
    except RuntimeError as e:
        print("      (said: %s)" % str(e).strip().splitlines()[-1])
        return {"CANCELLED"}


def to_gltf(world):
    """Blender's world axes (z up) as glTF's (y up)."""
    return np.stack([world[:, 0], world[:, 2], -world[:, 1]], axis=1)


def world_points(obj):
    a = np.empty(len(obj.data.vertices) * 3)
    obj.data.vertices.foreach_get("co", a)
    mw = np.array(obj.matrix_world)
    return (np.concatenate([a.reshape(-1, 3), np.ones((len(a) // 3, 1))], axis=1) @ mw.T)[:, :3]


def triangles(obj):
    mesh = obj.data
    mesh.calc_loop_triangles()
    t = np.empty(len(mesh.loop_triangles) * 3, dtype=np.int64)
    mesh.loop_triangles.foreach_get("vertices", t)
    return t.reshape(-1, 3)


def triangles_of_evaluated(obj):
    """The triangles of the mesh as it looks with its modifiers (what was sent when the modifiers were applied)."""
    graph = bpy.context.evaluated_depsgraph_get()
    mesh = obj.evaluated_get(graph).data
    mesh.calc_loop_triangles()
    t = np.empty(len(mesh.loop_triangles) * 3, dtype=np.int64)
    mesh.loop_triangles.foreach_get("vertices", t)
    return t.reshape(-1, 3)


def new_object(name, modifiers=False):
    bpy.ops.mesh.primitive_cube_add(size=2.0, location=(1.0, 2.0, 3.0), rotation=(0.2, 0.4, 0.6))
    obj = bpy.context.active_object
    obj.name = name
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.subdivide(number_cuts=3)
    bpy.ops.object.mode_set(mode="OBJECT")
    obj.data.materials.append(bpy.data.materials.new(name + "Mat"))
    if modifiers:
        obj.modifiers.new("Bevel", "BEVEL")
    bpy.context.view_layer.update()
    return obj


def sent(obj, apply_modifiers=False):
    """What Send to Barro leaves on the object, without a Barro to send to (nothing runs: the file is the reply's to make)."""
    path, reply = barro_bridge.exchange_paths(obj)
    obj[barro_bridge.RECORD] = json.dumps({"sent": path, "reply": reply, "verts": len(obj.data.vertices), "polys": len(obj.data.polygons), "applied": apply_modifiers, "modifiers": [m.name for m in obj.modifiers] if apply_modifiers else [], "sent_at": time.time() - 5})
    try:
        os.remove(reply)
    except OSError:
        pass
    return reply


def main():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    barro_bridge.register()

    # --- the way the axes and places line up: one point moved a known way
    obj = new_object("Cube")
    reply = sent(obj)
    check(bring("AUTO") == {"CANCELLED"}, "nothing to bring back before Barro has sent anything")
    n = len(obj.data.vertices)
    basis = np.empty(n * 3, dtype=np.float32)
    obj.data.vertices.foreach_get("co", basis)
    basis = basis.reshape(-1, 3).copy()
    world = world_points(obj)
    moved_world = world.copy()
    moved_world[5] += np.array([0.5, -0.25, 0.75])
    tris = triangles(obj)
    # Barro lists the points in its own order (here reversed), with each one's number
    order = np.arange(n)[::-1]
    mask = np.linspace(0.0, 1.0, n).astype(np.float32)
    face_set_of_tri = (np.arange(len(tris)) % 4).astype(np.uint16)
    write_reply(reply, to_gltf(moved_world[order]), (n - 1 - tris), numbers=order, mask=mask[order], face_sets=face_set_of_tri)
    time.sleep(0.05)
    check(barro_bridge.reply_state(obj)[0] == "new", "a reply newer than the send is noticed")
    check(bring("AUTO") == {"FINISHED"}, "the reply comes back")
    mesh = obj.data
    key = mesh.shape_keys.key_blocks["Barro"]
    got = np.empty(n * 3, dtype=np.float32)
    key.data.foreach_get("co", got)
    got = got.reshape(-1, 3)
    delta = got - basis
    check(np.allclose(np.linalg.norm(delta[5]), np.linalg.norm(np.linalg.inv(np.array(obj.matrix_world)[:3, :3]) @ np.array([0.5, -0.25, 0.75])), atol=1e-5), "the point moved by what it was moved, in the object's own axes")
    others = np.delete(np.arange(n), 5)
    check(float(np.abs(delta[others]).max()) < 1e-5, "and no other point moved")
    check(np.allclose((np.concatenate([got, np.ones((n, 1))], axis=1) @ np.array(obj.matrix_world).T)[:, :3], moved_world, atol=1e-4), "in the world the shape key is exactly what Barro sent")
    check(len(mesh.vertices) == n and np.array_equal(np.array([v.co[:] for v in mesh.vertices], dtype=np.float32), basis), "the basis is as it was")
    attr = mesh.attributes.get("barro_mask")
    check(attr is not None and attr.domain == "POINT" and np.allclose([d.value for d in attr.data], mask, atol=1e-6), "the mask came back on the points it belongs to")
    fs = mesh.attributes.get("barro_face_set")
    check(fs is not None and fs.domain == "FACE" and len(fs.data) == len(mesh.polygons), "the face sets came back as a face attribute")
    # A face is in the set of its triangles; Barro's sets here go 0 1 2 3 around the triangles, so each face has one of them
    tri_face = np.empty(len(tris), dtype=np.int64)
    mesh.loop_triangles.foreach_get("polygon_index", tri_face)
    ok = all(fs.data[tri_face[t]].value in {int(face_set_of_tri[u]) for u in range(len(tris)) if tri_face[u] == tri_face[t]} for t in range(len(tris)))
    check(ok, "each face got the set of one of its own triangles")
    check(obj.get(barro_bridge.RECORD) and json.loads(obj[barro_bridge.RECORD]).get("brought_at"), "the object remembers it was brought back")
    check(bring("AUTO") == {"FINISHED"} and len(mesh.shape_keys.key_blocks) == 2, "bringing it back again updates the same shape key")

    # --- move the points instead of a shape key
    obj = new_object("Mover")
    reply = sent(obj)
    n = len(obj.data.vertices)
    world = world_points(obj) + np.array([0.0, 0.0, 1.0])
    write_reply(reply, to_gltf(world), triangles(obj), numbers=np.arange(n))
    check(bring("MOVE") == {"FINISHED"}, "the points can be moved with no shape key")
    check(obj.data.shape_keys is None and np.allclose(world_points(obj), world, atol=1e-4), "and they are where Barro put them")

    # --- the triangles changed: the mesh is replaced, the object stays
    obj = new_object("Remeshed", modifiers=True)
    material = obj.data.materials[0]
    matrix = np.array(obj.matrix_world).copy()
    old_mesh = obj.data
    old_mesh_name = old_mesh.name
    bpy.ops.mesh.primitive_uv_sphere_add(segments=12, ring_count=6, radius=1.0)
    donor = bpy.context.active_object
    pos_world = world_points(donor)
    tris = triangles(donor)
    bpy.data.objects.remove(donor)
    bpy.context.view_layer.objects.active = obj
    obj.select_set(True)
    reply = sent(obj, apply_modifiers=True)
    write_reply(reply, to_gltf(pos_world), tris, mask=np.full(len(pos_world), 0.5), face_sets=np.arange(len(tris)) % 5)
    check(bring("SHAPE_KEY") == {"CANCELLED"}, "a shape key is refused when the points didn't keep their order")
    check(bring("AUTO") == {"FINISHED"}, "the mesh is replaced instead")
    mesh = obj.data
    check(mesh is not old_mesh and mesh.name == old_mesh_name, "the object has a new mesh, with the old one's name")
    check(len(mesh.vertices) == len(pos_world) and len(mesh.polygons) == len(tris), "with Barro's points and triangles (%d and %d)" % (len(mesh.vertices), len(mesh.polygons)))
    check(np.allclose(np.array(obj.matrix_world), matrix, atol=1e-6) and obj.name == "Remeshed", "the object kept its name and its place")
    check(np.allclose(np.sort(world_points(obj), axis=0), np.sort(pos_world, axis=0), atol=1e-4), "the points stand where Barro put them in the world")
    check(len(mesh.materials) == 1 and mesh.materials[0] == material, "and its material slot")
    check(len(obj.modifiers) == 0, "the modifiers that were applied on the way out are off (they're in the mesh now)")
    check(mesh.attributes.get("barro_mask") is not None and mesh.attributes.get("barro_face_set") is not None, "mask and face sets are there")
    check(abs(sum(d.value for d in mesh.attributes["barro_mask"].data) / len(pos_world) - 0.5) < 1e-6, "with the mask's values")
    check(all(mesh.attributes["barro_face_set"].data[i].value == i % 5 for i in range(len(tris))), "and each triangle's face set")

    # --- the triangles changed and Barro carried the UVs and the materials over: they come back with the mesh
    obj = new_object("Painted")
    second = bpy.data.materials.new("Second")
    obj.data.materials.append(second)
    first_mat = obj.data.materials[0]
    while len(obj.data.uv_layers):
        obj.data.uv_layers.remove(obj.data.uv_layers[0])
    obj.data.uv_layers.new(name="Skin")
    bpy.ops.mesh.primitive_uv_sphere_add(segments=12, ring_count=6, radius=1.0)
    donor = bpy.context.active_object
    pos_world = world_points(donor)
    tris = triangles(donor)
    bpy.data.objects.remove(donor)
    bpy.context.view_layer.objects.active = obj
    obj.select_set(True)
    reply = sent(obj)
    rng = np.random.default_rng(7)
    corner_uv = rng.random((len(tris) * 3, 2)).astype(np.float32)
    # Barro numbered the materials as they came up in the file: here "Second" is its 0 and the first material its 1
    tri_mat = (np.arange(len(tris)) % 2).astype(np.uint8)
    write_reply(reply, to_gltf(pos_world), tris, corner_uv=corner_uv, tri_material=tri_mat, names=["Second", first_mat.name])
    check(bring("REPLACE") == {"FINISHED"}, "a reply with UVs and materials replaces the mesh")
    mesh = obj.data
    check([u.name for u in mesh.uv_layers] == ["Skin"], "the UV map keeps its name")
    got = np.empty(len(mesh.loops) * 2, dtype=np.float32)
    mesh.uv_layers["Skin"].data.foreach_get("uv", got)
    got = got.reshape(-1, 2)
    check(len(got) == len(corner_uv) and np.allclose(got[:, 0], corner_uv[:, 0], atol=1e-6) and np.allclose(got[:, 1], 1.0 - corner_uv[:, 1], atol=1e-6), "each corner has its UV (v counted up from the bottom, as Blender does)")
    index = np.empty(len(mesh.polygons), dtype=np.int32)
    mesh.polygons.foreach_get("material_index", index)
    check(np.array_equal(index, 1 - tri_mat), "each face has its material, by name: Barro's 0 is the second slot, its 1 the first")

    # --- a reply with no UVs (Barro had none to give) says so and still replaces
    obj = new_object("Bare")
    reply = sent(obj)
    write_reply(reply, to_gltf(pos_world), tris)
    check(bring("REPLACE") == {"FINISHED"} and len(obj.data.uv_layers) == 0, "with no UVs in the reply the new mesh has none, and it still comes back")

    # --- the sculpt of a Subdivision Surface mesh comes back as a Multires level, the base mesh as it was
    obj = new_object("Multi")
    for m in list(obj.modifiers):
        obj.modifiers.remove(m)
    base_count = len(obj.data.vertices)
    base_co = np.array([v.co[:] for v in obj.data.vertices], dtype=np.float32)
    sub = obj.modifiers.new("Subdivision", "SUBSURF")
    sub.levels = 2
    sub.render_levels = 2
    bpy.context.view_layer.update()
    graph = bpy.context.evaluated_depsgraph_get()
    evaluated = obj.evaluated_get(graph).data
    top = len(evaluated.vertices)
    flat = np.empty(top * 3, dtype=np.float64)
    evaluated.vertices.foreach_get("co", flat)
    local = flat.reshape(-1, 3)
    # the sculpt: a bump, in the object's own axes
    centre = local.mean(axis=0)
    bump = local + np.array([0.0, 0.0, 0.3]) * np.exp(-np.sum((local - centre - np.array([0.5, 0.0, 0.0])) ** 2, axis=1) * 4.0)[:, None]
    mw = np.array(obj.matrix_world)
    world = (np.concatenate([bump, np.ones((top, 1))], axis=1) @ mw.T)[:, :3]
    reply = sent(obj, apply_modifiers=True)
    write_reply(reply, to_gltf(world), triangles_of_evaluated(obj), numbers=np.arange(top))
    check(top > base_count * 4, "the subdivided mesh has %d points, from a base of %d" % (top, base_count))
    check(bring("MULTIRES") == {"FINISHED"}, "the sculpt comes back as a Multires level")
    mods = {m.type: m for m in obj.modifiers}
    check("MULTIRES" in mods and "SUBSURF" not in mods, "there is a Multires modifier and the Subdivision Surface is gone")
    check("MULTIRES" in mods and mods["MULTIRES"].total_levels == 2, "with the two levels the subdivision had")
    check(len(obj.data.vertices) == base_count and np.allclose(np.array([v.co[:] for v in obj.data.vertices], dtype=np.float32), base_co), "the base mesh is exactly as it was")
    bpy.context.view_layer.update()
    graph = bpy.context.evaluated_depsgraph_get()
    after = obj.evaluated_get(graph).data
    got = np.empty(len(after.vertices) * 3, dtype=np.float64)
    after.vertices.foreach_get("co", got)
    err = float(np.abs(got.reshape(-1, 3) - bump).max()) if len(after.vertices) == top else 99.0
    check(len(after.vertices) == top and err < 2e-3, "and the Multires shows Barro's sculpt (furthest point off by %.5f)" % err)
    check(obj.data.shape_keys is None, "with no shape key")

    # --- a Multires the object already has takes the sculpt as its top level
    obj = new_object("Multi2")
    mod = obj.modifiers.new("Multires", "MULTIRES")
    with bpy.context.temp_override(active_object=obj, object=obj):
        bpy.ops.object.multires_subdivide(modifier=mod.name, mode="CATMULL_CLARK")
    bpy.context.view_layer.update()
    graph = bpy.context.evaluated_depsgraph_get()
    evaluated = obj.evaluated_get(graph).data
    top = len(evaluated.vertices)
    flat = np.empty(top * 3, dtype=np.float64)
    evaluated.vertices.foreach_get("co", flat)
    local = flat.reshape(-1, 3)
    raised = local + np.array([0.0, 0.0, 0.2]) * (local[:, 0:1] > local[:, 0].mean())
    mw = np.array(obj.matrix_world)
    reply = sent(obj, apply_modifiers=True)
    write_reply(reply, to_gltf((np.concatenate([raised, np.ones((top, 1))], axis=1) @ mw.T)[:, :3]), triangles_of_evaluated(obj), numbers=np.arange(top))
    check(bring("MULTIRES") == {"FINISHED"}, "a Multires the object already has takes the sculpt")
    bpy.context.view_layer.update()
    graph = bpy.context.evaluated_depsgraph_get()
    after = obj.evaluated_get(graph).data
    got = np.empty(len(after.vertices) * 3, dtype=np.float64)
    after.vertices.foreach_get("co", got)
    err = float(np.abs(got.reshape(-1, 3) - raised).max()) if len(after.vertices) == top else 99.0
    check(len([m for m in obj.modifiers if m.type == "MULTIRES"]) == 1 and err < 2e-3, "as the level it has, with no second Multires (furthest point off by %.5f)" % err)

    # --- a mesh sent without its modifiers can't come back that way
    obj = new_object("Plain")
    reply = sent(obj)
    write_reply(reply, to_gltf(world_points(obj)), triangles(obj), numbers=np.arange(len(obj.data.vertices)))
    check(bring("MULTIRES") == {"CANCELLED"}, "Into a Multires level is refused for a mesh sent as it was")
    check(len(obj.modifiers) == 0, "and nothing was added to it")

    # --- a reply written by Barro itself (cargo test writes one: target/blender-sample-reply.glb), read by this reader
    sample = os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(HERE))), "target", "blender-sample-reply.glb")
    if os.path.isfile(sample):
        got = barro_bridge.barro_reply.read(sample)
        check(got.corner_uv is not None and len(got.corner_uv) == len(got.tris) * 3, "Barro's own reply: %d corner UVs for %d triangles" % (0 if got.corner_uv is None else len(got.corner_uv), len(got.tris)))
        check(got.tri_material is not None and len(got.tri_material) == len(got.tris) and set(got.tri_material.tolist()) == {0, 1}, "and a material for each triangle, both of them used")
        check(got.material_names == ["Lower", "Upper"], "and the names of the materials")
        check(float(got.corner_uv.min()) >= -0.01 and float(got.corner_uv.max()) <= 1.01, "the UVs are in the picture")
    else:
        print("skip  no reply from Barro to read (run cargo test first)")

    # --- the mesh was edited after the send, so the numbers mean nothing any more
    obj = new_object("Edited")
    reply = sent(obj)
    n = len(obj.data.vertices)
    write_reply(reply, to_gltf(world_points(obj)), triangles(obj), numbers=np.arange(n))
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.subdivide(number_cuts=1)
    bpy.ops.object.mode_set(mode="OBJECT")
    check(bring("MOVE") == {"CANCELLED"}, "points aren't moved onto a mesh that was edited since it was sent")
    check(bring("AUTO") == {"FINISHED"} and obj.data.shape_keys is None and len(obj.data.vertices) == n, "automatic replaces it with the sculpt instead")

    # --- a file that isn't a reply
    obj = new_object("Broken")
    reply = sent(obj)
    with open(reply, "wb") as f:
        f.write(b"not a glb at all")
    check(bring("AUTO") == {"CANCELLED"}, "a reply that can't be read says so and changes nothing")

    # --- the exchange folder and the note for a running Barro
    folder = os.path.join(WORK, "bridge")
    os.makedirs(folder)
    check(not barro_bridge.barro_running(folder), "no pid file, no Barro")
    with open(os.path.join(folder, "barro.pid"), "w") as f:
        f.write(str(os.getpid()))
    check(barro_bridge.barro_running(folder), "a pid file of a live process is a running Barro")
    barro_bridge.leave_note(folder, "/tmp/model.glb", "/tmp/model-back.glb")
    notes = [n for n in os.listdir(os.path.join(folder, "inbox")) if n.endswith(".json")]
    note = json.load(open(os.path.join(folder, "inbox", notes[0]))) if notes else {}
    check(len(notes) == 1 and note == {"file": "/tmp/model.glb", "reply": "/tmp/model-back.glb"}, "the note names the model and where the reply goes")

    barro_bridge.unregister()


try:
    main()
except Exception as e:
    import traceback

    traceback.print_exc()
    problems.append("the script stopped: %s" % e)

print("\n%s" % ("every check held" if not problems else "%d checks failed" % len(problems)))
sys.stdout.flush()
os._exit(0 if not problems else 1)
