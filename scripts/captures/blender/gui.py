# For a picture of the add-on's panel: blender (with a window, on a hidden display) -P gui.py. Sets up Suzanne sent to Barro, and the sidebar open.
import json
import os
import sys
import time

import bpy

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "tools", "blender"))
import barro_bridge  # noqa: E402

barro_bridge.register()
bpy.ops.object.select_all(action="SELECT")
bpy.ops.object.delete()
bpy.ops.mesh.primitive_monkey_add(size=2.0, location=(0, 0, 0))
obj = bpy.context.active_object
obj.name = "Suzanne"
bpy.ops.object.shade_smooth()
path, reply = barro_bridge.exchange_paths(obj)
state = os.environ.get("BARRO_PANEL_STATE", "waiting")
if state != "none":
    now = time.time()
    obj[barro_bridge.RECORD] = json.dumps({"sent": path, "reply": reply, "verts": len(obj.data.vertices), "polys": len(obj.data.polygons), "applied": False, "modifiers": [], "sent_at": now - 40})
    if state in ("new", "brought"):
        with open(reply, "wb") as f:
            f.write(b"glTF")
        os.utime(reply, (now - 5, now - 5))
    if state == "brought":
        rec = json.loads(obj[barro_bridge.RECORD])
        rec["brought_at"] = now
        obj[barro_bridge.RECORD] = json.dumps(rec)


def open_sidebar():
    for window in bpy.context.window_manager.windows:
        for area in window.screen.areas:
            if area.type == "VIEW_3D":
                area.spaces[0].show_region_ui = True
                area.tag_redraw()
    return None


bpy.app.timers.register(open_sidebar, first_interval=1.0)
