# The whole trip, with the real Barro: Blender sends a mesh, Barro opens it, sculpts it with its scripted strokes (the bench) and writes its reply,
# and Blender brings it back as a shape key. Run by scripts/blender-roundtrip.sh, which sets Barro up to do that on a hidden display:
#
#   blender -b --factory-startup -P tools/blender/tests/roundtrip.py
#
# Needs BARRO_EXECUTABLE (the program), BARRO_CONFIG_DIR (a folder of its own, so no Barro of yours is ever spoken to) and BARRO_BENCH in the environment.
# Exits 0 when every check holds, 1 (with what failed printed) when not.

import math
import os
import sys
import time

import bpy
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import barro_bridge  # noqa: E402

WAIT = float(os.environ.get("BARRO_TEST_WAIT", "300"))
problems = []


def check(ok, text):
    print(("ok    " if ok else "FAIL  ") + text)
    if not ok:
        problems.append(text)


def coords(thing):
    """The points of a mesh, or of one of its shape keys, as (n, 3)."""
    points = thing.vertices if hasattr(thing, "vertices") else thing.data
    a = np.empty(len(points) * 3, dtype=np.float32)
    (points.foreach_get("co", a) if hasattr(thing, "vertices") else thing.data.foreach_get("co", a))
    return a.reshape(-1, 3)


def render(obj, path):
    """A picture of the object with a UV grid on it (Workbench, no GPU needed), when BARRO_TEST_SHOTS names a folder: what shows whether the UVs came through."""
    scene = bpy.context.scene
    scene.render.engine = "BLENDER_WORKBENCH"
    scene.display.shading.light = "FLAT"
    scene.display.shading.color_type = "TEXTURE"
    scene.render.resolution_x = scene.render.resolution_y = 480
    scene.render.film_transparent = False
    world = bpy.data.worlds.new("Grey") if not scene.world else scene.world
    scene.world = world
    world.color = (0.12, 0.12, 0.13)
    camera = bpy.data.objects.get("ShotCamera")
    if camera is None:
        camera = bpy.data.objects.new("ShotCamera", bpy.data.cameras.new("ShotCamera"))
        scene.collection.objects.link(camera)
        camera.location = obj.location + __import__("mathutils").Vector((0.0, -6.0, 1.5))
        camera.rotation_euler = (math.radians(80), 0.0, 0.0)
    scene.camera = camera
    scene.render.filepath = path
    bpy.ops.render.render(write_still=True)


def grid_material(mat):
    """The material shows a UV grid picture, so a render shows the UVs."""
    mat.use_nodes = True
    nodes = mat.node_tree.nodes
    image = bpy.data.images.new("Grid", 512, 512)
    image.generated_type = "UV_GRID"
    tex = nodes.new("ShaderNodeTexImage")
    tex.image = image
    mat.node_tree.links.new(tex.outputs["Color"], nodes["Principled BSDF"].inputs["Base Color"])


def check_replaced(obj, before):
    """The mesh was replaced by Barro's thinned one: the object kept what it had, and the new triangles carry Blender's UVs over (by where they sit)."""
    from mathutils import kdtree

    old_uv = np.empty(len(obj.data.loops) * 2, dtype=np.float32)
    obj.data.uv_layers[0].data.foreach_get("uv", old_uv)
    old_uv = old_uv.reshape(-1, 2)
    loop_vertex = np.empty(len(obj.data.loops), dtype=np.int64)
    obj.data.loops.foreach_get("vertex_index", loop_vertex)
    old_co = before["co"][loop_vertex]
    tree = kdtree.KDTree(len(old_co))
    for i, p in enumerate(old_co):
        tree.insert(tuple(p), i)
    tree.balance()
    old_mesh = obj.data
    result = bpy.ops.barro.bring_back(how="AUTO")
    check(result == {"FINISHED"}, "Bring back from Barro finished (%s)" % result)
    mesh = obj.data
    check(mesh is not old_mesh and mesh.name == before["mesh_name"], "the object has a new mesh with the old one's name")
    shots = os.environ.get("BARRO_TEST_SHOTS")
    if shots:
        render(obj, os.path.join(shots, "blender_uv_after.png"))
    check(len(mesh.polygons) < before["polys"], "with fewer faces (%d, from %d)" % (len(mesh.polygons), before["polys"]))
    check([u.name for u in mesh.uv_layers] == before["uv_layers"], "and the UV map is still there under its name")
    check(len(mesh.materials) == 1 and mesh.materials[0].name == "Clay", "and its material")
    check(bool(np.all([p.material_index == 0 for p in mesh.polygons])), "every face has the material")
    check(np.allclose(np.array(obj.matrix_world), np.array(before["matrix"]), atol=1e-6), "and its place")
    new_uv = np.empty(len(mesh.loops) * 2, dtype=np.float32)
    mesh.uv_layers[0].data.foreach_get("uv", new_uv)
    new_uv = new_uv.reshape(-1, 2)
    loop_vertex = np.empty(len(mesh.loops), dtype=np.int64)
    mesh.loops.foreach_get("vertex_index", loop_vertex)
    co = coords(mesh)[loop_vertex]
    near = np.array([tree.find(tuple(p))[1] for p in co])
    off = np.abs(new_uv - old_uv[near]).max(axis=1)
    # Across the seam of the sphere the nearest corner can be on the other side, a whole picture away: those don't count.
    ok = off < 0.5
    check(int(ok.sum()) > 0.9 * len(ok), "%d of %d corners have the UV of the original corner nearest them" % (int(ok.sum()), len(ok)))
    check(float((off[ok] < 0.05).mean()) > 0.8, "most of those within 0.05 of it (%.0f%%)" % (100 * float((off[ok] < 0.05).mean())))


def main():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    barro_bridge.register()
    bpy.ops.mesh.primitive_uv_sphere_add(segments=64, ring_count=32, radius=1.0, location=(2.0, -1.0, 0.5))
    obj = bpy.context.active_object
    obj.name = "Statue"
    obj.rotation_euler = (0.3, 0.0, math.radians(30))
    obj.scale = (1.0, 1.0, 1.4)
    material = bpy.data.materials.new("Clay")
    obj.data.materials.append(material)
    shots = os.environ.get("BARRO_TEST_SHOTS")
    if shots:
        grid_material(material)
    obj.modifiers.new("Smooth", "SUBSURF").levels = 1
    obj.data.name = "StatueMesh"
    bpy.context.view_layer.update()
    before = {
        "verts": len(obj.data.vertices),
        "polys": len(obj.data.polygons),
        "co": coords(obj.data).copy(),
        "matrix": [list(r) for r in obj.matrix_world],
        "mesh_name": obj.data.name,
        "modifiers": [m.name for m in obj.modifiers],
        "uv_layers": [u.name for u in obj.data.uv_layers],
    }

    try:
        result = bpy.ops.barro.send(apply_modifiers=False)
        check(result == {"FINISHED"}, "Send to Barro finished (%s)" % result)
        if result != {"FINISHED"}:
            return
        rec = barro_bridge.record_of(obj)
        check(rec is not None and rec["verts"] == before["verts"], "the object remembers what was sent")
        check(os.path.getsize(rec["sent"]) > 1000, "the .glb is there (%d bytes)" % os.path.getsize(rec["sent"]))

        started = time.time()
        while time.time() - started < WAIT and not (os.path.isfile(rec["reply"]) and barro_bridge.reply_state(obj)[0] == "new"):
            if barro_bridge.started is not None and barro_bridge.started.poll() not in (None, 0):
                break
            time.sleep(0.5)
        state = barro_bridge.reply_state(obj)[0]
        check(state == "new", "Barro's reply arrived after %.0f s (panel says '%s')" % (time.time() - started, state))
        if state != "new":
            return

        reply = barro_bridge.barro_reply.read(rec["reply"])
        if shots:
            render(obj, os.path.join(shots, "blender_uv_before.png"))
        if os.environ.get("BARRO_BENCH_DECIMATE"):
            # Barro thinned the model, so the triangles changed: the mesh is replaced, and keeps its UVs and its material.
            check(not reply.order_kept, "the reply says the points did not keep their order (Barro thinned the model)")
            check(reply.corner_uv is not None and len(reply.corner_uv) == len(reply.tris) * 3, "and carries a UV for each corner of its %d triangles" % len(reply.tris))
            check_replaced(obj, before)
            return
        check(reply.order_kept, "the reply says the points kept their order")
        check(len(reply.pos) == before["verts"], "the same number of points: %d came back for %d sent" % (len(reply.pos), before["verts"]))
        check(sorted(reply.numbers.tolist()) == list(range(before["verts"])), "every point number comes back once")

        result = bpy.ops.barro.bring_back(how="AUTO")
        check(result == {"FINISHED"}, "Bring back from Barro finished (%s)" % result)
        mesh = obj.data
        check(mesh.shape_keys is not None and "Barro" in mesh.shape_keys.key_blocks, "a shape key named Barro was made")
        check(len(mesh.vertices) == before["verts"] and len(mesh.polygons) == before["polys"], "vertex and face counts held")
        check(np.array_equal(coords(mesh), before["co"]), "the mesh's own points are exactly as they were")
        key = mesh.shape_keys.key_blocks["Barro"]
        moved = np.linalg.norm(coords(key) - before["co"], axis=1)
        check(bool(np.all(np.isfinite(moved))), "no point came back as nothing or infinity")
        check(int((moved > 1e-4).sum()) > 20 and float(moved.max()) > 1e-3, "the stroke landed: %d points moved, the furthest by %.4f" % (int((moved > 1e-4).sum()), float(moved.max())))
        check(float(moved.max()) < 10.0, "and nothing flew off (furthest %.4f)" % float(moved.max()))
        check(int((moved <= 1e-6).sum()) > before["verts"] // 4, "most of the sphere, away from the strokes, stayed where it was")
        check(abs(key.value - 1.0) < 1e-6, "the shape key is on")
        bpy.context.view_layer.update()
        check(np.allclose(np.array(obj.matrix_world), np.array(before["matrix"]), atol=1e-6), "the object kept its place, turn and scale")
        check(obj.name == "Statue" and mesh.name == before["mesh_name"], "and its name, and its mesh's")
        check([m.name for m in obj.modifiers] == before["modifiers"], "and its modifiers")
        check([u.name for u in mesh.uv_layers] == before["uv_layers"], "and its UVs")
        check(len(mesh.materials) == 1 and mesh.materials[0] == material, "and its material")
        check(barro_bridge.reply_state(obj)[0] == "brought", "the panel says it was brought back")
    finally:
        if barro_bridge.started is not None and barro_bridge.started.poll() is None:
            barro_bridge.started.kill()
        barro_bridge.unregister()


try:
    main()
except Exception as e:  # a failure of the script itself counts as a failure of the trip
    import traceback

    traceback.print_exc()
    problems.append("the script stopped: %s" % e)

print("\n%s" % ("every check held" if not problems else "%d checks failed" % len(problems)))
sys.stdout.flush()
os._exit(0 if not problems else 1)
