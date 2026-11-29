"""Opens a rigged .glb from Barro in Blender (background) and checks it came in rigged: an armature with the bones, every point weighted
(at most four), a bone turned and the clay following it. Optionally draws a picture of the model posed.

    blender --background --python scripts/blender_check_rig.py -- model.glb [posed.png [rest.png]]

Prints lines starting RIG; the last is RIG OK or RIG FAIL with why. Exit code 1 on a failure."""
import sys
import bpy
import mathutils

args = sys.argv[sys.argv.index("--") + 1:]
path = args[0]
picture = args[1] if len(args) > 1 else None
rest_picture = args[2] if len(args) > 2 else None
fails = []


def check(ok, what):
    print("RIG", "ok  " if ok else "FAIL", what)
    if not ok:
        fails.append(what)


bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.import_scene.gltf(filepath=path)
arms = [o for o in bpy.data.objects if o.type == "ARMATURE"]
# The importer also makes small bone-shape meshes of its own; the model is the one with the points.
meshes = sorted((o for o in bpy.data.objects if o.type == "MESH"), key=lambda o: -len(o.data.vertices))[:1]
check(len(arms) == 1, f"one armature came in ({len(arms)})")
check(len(meshes) == 1, f"one mesh came in ({len(meshes)})")
if fails:
    print("RIG FAIL", "; ".join(fails))
    sys.exit(1)
arm, mesh = arms[0], meshes[0]
bones = arm.data.bones
print("RIG bones", len(bones), ", ".join(b.name for b in bones))
check(len(bones) >= 10, "the bones came in")
mods = [m for m in mesh.modifiers if m.type == "ARMATURE"]
check(len(mods) == 1 and mods[0].object == arm, "the mesh follows the armature")
check(len(mesh.vertex_groups) >= len(bones) - 2, f"a weight group for each bone ({len(mesh.vertex_groups)})")
# Every point has weights, none more than four, and they add to one.
bad_sum, more_than_four, none = 0, 0, 0
for v in mesh.data.vertices:
    gs = [g.weight for g in v.groups if g.weight > 1e-6]
    if not gs:
        none += 1
    if len(gs) > 4:
        more_than_four += 1
    if gs and abs(sum(gs) - 1.0) > 0.02:
        bad_sum += 1
n = len(mesh.data.vertices)
print("RIG points", n)
check(none == 0, f"every point is held by a bone ({none} are not)")
check(more_than_four == 0, f"no point has more than four ({more_than_four})")
check(bad_sum < n * 0.01, f"weights add to one ({bad_sum} do not)")
# Height of the model, so it is plain it came in at a person's size.
zs = [(mesh.matrix_world @ v.co).z for v in mesh.data.vertices]
print("RIG height %.3f m" % (max(zs) - min(zs)))



def draw(path):
    bpy.ops.object.mode_set(mode="OBJECT")
    scene = bpy.context.scene
    scene.render.engine = "BLENDER_WORKBENCH"
    scene.render.resolution_x, scene.render.resolution_y = 900, 900
    scene.render.filepath = path
    dg = bpy.context.evaluated_depsgraph_get()
    ev = mesh.evaluated_get(dg)
    pts = [mesh.matrix_world @ w.co for w in ev.data.vertices]
    c = sum(pts, mathutils.Vector()) / len(pts)
    size = max(max(p[i] for p in pts) - min(p[i] for p in pts) for i in range(3))
    if "cam" not in bpy.data.objects:
        cam = bpy.data.objects.new("cam", bpy.data.cameras.new("cam"))
        scene.collection.objects.link(cam)
    cam = bpy.data.objects["cam"]
    scene.camera = cam
    cam.data.type = "ORTHO"
    cam.data.ortho_scale = size * 1.4
    # From the front and a little to the left (the model faces -Y here), looking at its middle.
    cam.location = c + mathutils.Vector((-size * 1.2, -size * 2.6, size * 0.15))
    for old in list(cam.constraints):
        cam.constraints.remove(old)
    if "aim" not in bpy.data.objects:
        aim = bpy.data.objects.new("aim", None)
        scene.collection.objects.link(aim)
    bpy.data.objects["aim"].location = c
    track = cam.constraints.new("TRACK_TO")
    track.target = bpy.data.objects["aim"]
    track.track_axis = "TRACK_NEGATIVE_Z"
    track.up_axis = "UP_Y"
    scene.display.shading.light = "MATCAP"
    arm.show_in_front = True
    arm.data.display_type = "OCTAHEDRAL"
    bpy.ops.render.render(write_still=True)
    print("RIG picture", path)

# Turn a forearm (or the second bone of the first limb) and see the clay move with it.
bpy.context.view_layer.objects.active = arm
pick = next((b for b in bones if b.name.startswith("Forearm.L") or b.name.startswith("Front lower leg.L") or b.name.startswith("Wing upper.L")), None) or bones[-1]
before = {i: (mesh.matrix_world @ mesh.evaluated_get(bpy.context.evaluated_depsgraph_get()).data.vertices[i].co).copy() for i in range(0, n, max(1, n // 400))}
if rest_picture:
    draw(rest_picture)
bpy.context.view_layer.objects.active = arm
bpy.ops.object.mode_set(mode="POSE")
pb = arm.pose.bones[pick.name]
pb.rotation_mode = "XYZ"
pb.rotation_euler = (-1.3, 0.0, 0.0)
bpy.context.view_layer.update()
dg = bpy.context.evaluated_depsgraph_get()
ev = mesh.evaluated_get(dg)
moved = 0
for i, p in before.items():
    q = mesh.matrix_world @ ev.data.vertices[i].co
    if (q - p).length > 1e-3:
        moved += 1
print("RIG turned", pick.name, "and", moved, "of", len(before), "sampled points moved")
check(moved > 5, "turning a bone moves the clay")
check(moved < len(before) * 0.6, "and only part of it")
if picture:
    draw(picture)
print("RIG", "FAIL " + "; ".join(fails) if fails else "OK")
sys.exit(1 if fails else 0)
