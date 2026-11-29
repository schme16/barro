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
