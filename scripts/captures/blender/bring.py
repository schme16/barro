# blender -b <folder>/suzanne.blend -P bring.py -- <folder>: brings back what Barro sent and renders her again, with the shape key on.
import os
import sys

import bpy

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common  # noqa: E402

out = sys.argv[sys.argv.index("--") + 1]
common.barro_bridge.register()
bpy.context.view_layer.objects.active = bpy.data.objects["Suzanne"]
print(bpy.ops.barro.bring_back(how="AUTO"))
common.render(os.path.join(out, "blender-after.png"), shape_key=1.0)
