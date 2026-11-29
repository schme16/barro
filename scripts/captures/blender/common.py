# Shared by send.py and bring.py: the add-on, and the same plain render of the model each time, so a before and an after can sit side by side.
import math
import os
import sys

import bpy
from mathutils import Vector

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "tools", "blender"))
import barro_bridge  # noqa: E402


def render(path, shape_key=None, size=640):
    """A flat clay render (Workbench, no GPU wanted) of the scene from the front."""
    scene = bpy.context.scene
    scene.render.engine = "BLENDER_WORKBENCH"
    scene.render.resolution_x = scene.render.resolution_y = size
    scene.render.film_transparent = False
    shading = scene.display.shading
    shading.light = "STUDIO"
    shading.color_type = "SINGLE"
    shading.single_color = (0.80, 0.50, 0.36)
    shading.show_cavity = True
    world = scene.world or bpy.data.worlds.new("World")
    scene.world = world
    world.color = (0.16, 0.17, 0.19)
    if "Camera" not in bpy.data.objects:
        cam = bpy.data.objects.new("Camera", bpy.data.cameras.new("Camera"))
        scene.collection.objects.link(cam)
    cam = bpy.data.objects["Camera"]
    cam.location = (0.0, -6.5, 1.2)
    cam.rotation_euler = (math.radians(86), 0.0, 0.0)
    cam.data.lens = 70
    scene.camera = cam
    obj = bpy.data.objects["Suzanne"]
    if shape_key is not None and obj.data.shape_keys:
        obj.data.shape_keys.key_blocks["Barro"].value = shape_key
    scene.render.filepath = path
    bpy.ops.render.render(write_still=True)
