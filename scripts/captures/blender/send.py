# blender -b -P send.py -- <folder>: makes Suzanne, sends her to the Barro whose settings folder is $BARRO_CONFIG_DIR, and saves the scene beside the render of her as she is.
import os
import sys

import bpy

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common  # noqa: E402

out = sys.argv[sys.argv.index("--") + 1]
barro_bridge = common.barro_bridge
bpy.ops.wm.read_factory_settings(use_empty=True)
barro_bridge.register()
bpy.ops.mesh.primitive_monkey_add(size=2.0, location=(0, 0, 0.3), rotation=(0.0, 0.0, 0.0))
obj = bpy.context.active_object
obj.name = "Suzanne"
obj.data.materials.append(bpy.data.materials.new("Clay"))
# Two levels of subdivision, applied: a mesh with room for strokes.
mod = obj.modifiers.new("Subdivide", "SUBSURF")
mod.levels = 2
bpy.ops.object.modifier_apply(modifier="Subdivide")
bpy.ops.object.shade_smooth()
bpy.context.view_layer.update()
bpy.ops.wm.save_as_mainfile(filepath=os.path.join(out, "suzanne.blend"))
common.render(os.path.join(out, "blender-before.png"))
# Blender writes its temporary files under the exchange folder, as it does for anyone; the note goes to the Barro that's running.
path, reply = barro_bridge.exchange_paths(obj)
barro_bridge.export_object(bpy.context, obj, path, False)
import json, time  # noqa: E401,E402
obj[barro_bridge.RECORD] = json.dumps({"sent": path, "reply": reply, "verts": len(obj.data.vertices), "polys": len(obj.data.polygons), "applied": False, "modifiers": [], "sent_at": time.time()})
bpy.ops.wm.save_as_mainfile(filepath=os.path.join(out, "suzanne.blend"))
barro_bridge.leave_note(barro_bridge.bridge_folder(None), path, reply)
print("sent", path)
