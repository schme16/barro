# Send to Barro: sends the active mesh from Blender to Barro as a glTF, and brings the sculpt back over the same object.
#
# MIT License. Copyright (c) 2026 Shane Gadsby. See LICENSE in this folder.
#
# How it talks to Barro: the mesh is exported to a .glb in your temporary folder, with a number on each point (Blender's own point numbers), and
# Barro is told about it. If Barro is running, a small JSON note naming the file and where the reply goes is left in its bridge folder
# (<Barro's config folder>/bridge/inbox) and it opens the model at once; if it isn't, Blender starts it with
# `barro --from-blender model.glb --reply back.glb`. In Barro, File > Send back to Blender writes the reply, and Bring back from Barro reads it.
#
# When the sculpt still has the points Blender sent, in the order it sent them (strokes only move points), the reply says so and the points are laid
# over your mesh as a shape key (or moved onto it): its faces, UVs, materials and modifiers stay exactly as they were. When Barro has changed the
# triangles (a remesh, a decimate, a cut), the mesh is replaced instead, keeping the object, its place, its name and its material slots.
# The mask and the face sets come back as attributes on the mesh: barro_mask (a point attribute) and barro_face_set (a face attribute).

bl_info = {
    "name": "Send to Barro",
    "author": "Shane Gadsby",
    "version": (1, 0, 0),
    "blender": (4, 2, 0),
    "location": "File > Export, Object menu, and the Barro tab of the 3D View sidebar",
    "description": "Sculpt the active mesh in Barro and bring it back, as a shape key when its points kept their order",
    "category": "Import-Export",
}

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

import bpy
import numpy as np
from bpy.props import BoolProperty, EnumProperty, StringProperty
from bpy.types import AddonPreferences, Operator, Panel

from . import reply as barro_reply

RECORD = "barro_bridge"  # the custom property each sent object keeps: what was sent, and where the reply will be
NUMBER_ATTRIBUTE = "_barro_vid"  # becomes _BARRO_VID in the file; the exporter writes custom attributes that start with an underscore
SHAPE_KEY_NAME = "Barro"


# ---------------------------------------------------------------- finding Barro


def config_folder():
    """Where Barro keeps its settings: the same place its own code looks."""
    override = os.environ.get("BARRO_CONFIG_DIR")
    if override:
        return override
    if sys.platform == "win32":
        base = os.environ.get("APPDATA")
        return os.path.join(base, "Barro") if base else None
    if sys.platform == "darwin":
        return os.path.join(os.path.expanduser("~"), "Library", "Application Support", "Barro")
    base = os.environ.get("XDG_CONFIG_HOME")
    if not base or not os.path.isabs(base):
        base = os.path.join(os.path.expanduser("~"), ".config")
    return os.path.join(base, "barro")


def bridge_folder(prefs=None):
    if prefs is not None and prefs.bridge_folder:
        return bpy.path.abspath(prefs.bridge_folder)
    base = config_folder()
    return os.path.join(base, "bridge") if base else None


def process_alive(pid):
    if sys.platform.startswith("linux"):
        return os.path.exists("/proc/%d" % pid)
    if sys.platform == "win32":
        # Nothing cheap to ask; assume a note left in the inbox gets answered.
        return True
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def barro_running(folder):
    """Whether a Barro is running that watches `folder`."""
    try:
        with open(os.path.join(folder, "barro.pid")) as f:
            return process_alive(int(f.read().strip()))
    except (OSError, ValueError):
        return False


def find_executable(prefs):
    if prefs is not None and prefs.executable:
        path = bpy.path.abspath(prefs.executable)
        if os.path.isfile(path):
            return path
    # For scripted runs (the tests): the program to start, named in the environment.
    named = os.environ.get("BARRO_EXECUTABLE")
    if named and os.path.isfile(named):
        return named
    return shutil.which("barro")


def leave_note(folder, path, reply_path):
    """Drop a note for the running Barro: which file to open, and where its reply goes."""
    inbox = os.path.join(folder, "inbox")
    os.makedirs(inbox, exist_ok=True)
    name = "%013d-blender-%d" % (int(time.time() * 1000), os.getpid())
    tmp = os.path.join(inbox, name + ".tmp")
    with open(tmp, "w") as f:
        json.dump({"file": os.path.abspath(path), "reply": os.path.abspath(reply_path)}, f)
    # Renamed once whole, so Barro never reads half a note.
    os.replace(tmp, os.path.join(inbox, name + ".json"))


started = None  # the Barro this add-on last started, so a test can stop it


def start_barro(exe, path, reply_path):
    global started
    kwargs = {}
    if sys.platform == "win32":
        kwargs["creationflags"] = 0x00000008 | 0x00000200  # detached, own process group
    else:
        kwargs["start_new_session"] = True
    # BARRO_BRIDGE_LOG names a file for Barro's own words, to see why a start went wrong; otherwise they go nowhere.
    log = os.environ.get("BARRO_BRIDGE_LOG")
    out = open(log, "ab") if log else subprocess.DEVNULL
    started = subprocess.Popen([exe, "--from-blender", path, "--reply", reply_path], stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT if log else subprocess.DEVNULL, **kwargs)


# ---------------------------------------------------------------- preferences


class BarroBridgePreferences(AddonPreferences):
    bl_idname = __package__ or __name__

    executable: StringProperty(
        name="Barro",
        description="Barro's program, used to start it when it isn't running. Left empty, Blender looks for 'barro' on your PATH",
        subtype="FILE_PATH",
        default="",
    )
    bridge_folder: StringProperty(
        name="Bridge folder",
        description="Where a running Barro listens. Leave empty unless Barro was started with its own BARRO_CONFIG_DIR",
        subtype="DIR_PATH",
        default="",
    )

    def draw(self, context):
        col = self.layout.column()
        col.prop(self, "executable")
        col.prop(self, "bridge_folder")
        col.label(text="A running Barro is found by its bridge folder, so Send works without the program's location set.", icon="INFO")


def preferences(context):
    entry = context.preferences.addons.get(__package__ or __name__)
    return entry.preferences if entry else None


# ---------------------------------------------------------------- what was sent


def exchange_folder():
    folder = os.path.join(tempfile.gettempdir(), "barro-bridge")
    os.makedirs(folder, exist_ok=True)
    return folder


def safe_name(text):
    return "".join(c if c.isalnum() or c in "-_ " else "_" for c in text).strip() or "mesh"


def exchange_paths(obj):
    """One pair of files for each object of each .blend, so sending again replaces what was sent before."""
    stem = bpy.path.display_name_from_filepath(bpy.data.filepath) if bpy.data.filepath else "unsaved"
    base = safe_name("%s-%s" % (stem, obj.name))
    folder = exchange_folder()
    return os.path.join(folder, base + ".glb"), os.path.join(folder, base + "-back.glb")


def record_of(obj):
    try:
        return json.loads(obj.get(RECORD, ""))
    except (TypeError, ValueError):
        return None


def reply_state(obj):
    """What the panel says about the object: 'none' (never sent), 'waiting' (Barro hasn't sent anything back), 'new' (a reply is ready), 'brought' (already brought back)."""
    rec = record_of(obj)
    if not rec:
        return "none", None
    try:
        made = os.path.getmtime(rec["reply"])
    except (OSError, KeyError):
        return "waiting", rec
    if made <= rec.get("sent_at", 0):
        return "waiting", rec
    if made <= rec.get("brought_at", 0):
        return "brought", rec
    return "new", rec


def ago(seconds):
    seconds = int(seconds)
    if seconds < 90:
        return "%d s ago" % seconds
    if seconds < 5400:
        return "%d min ago" % round(seconds / 60)
    return "%d h ago" % round(seconds / 3600)


# ---------------------------------------------------------------- the send


def mesh_for_export(context, obj, apply_modifiers):
    """A copy of the mesh to send, with Blender's own number on each point (the evaluated mesh's, when the modifiers are applied)."""
    if obj.mode == "EDIT":
        obj.update_from_editmode()
    if apply_modifiers:
        graph = context.evaluated_depsgraph_get()
        mesh = bpy.data.meshes.new_from_object(obj.evaluated_get(graph), preserve_all_data_layers=True, depsgraph=graph)
    else:
        mesh = obj.data.copy()
    # A mesh with quads and bigger faces is sent as the triangles Blender cuts them into.
    if NUMBER_ATTRIBUTE in mesh.attributes:
        mesh.attributes.remove(mesh.attributes[NUMBER_ATTRIBUTE])
    attr = mesh.attributes.new(NUMBER_ATTRIBUTE, "INT", "POINT")
    attr.data.foreach_set("value", np.arange(len(mesh.vertices), dtype=np.int32))
    return mesh


def export_object(context, obj, path, apply_modifiers):
    """Writes the object to `path` as a .glb, from a temporary copy so nothing in your scene is touched. Returns the number of points and faces sent."""
    mesh = mesh_for_export(context, obj, apply_modifiers)
    sent = (len(mesh.vertices), len(mesh.polygons))
    temp = bpy.data.objects.new(obj.name, mesh)
    temp.matrix_world = obj.matrix_world
    context.scene.collection.objects.link(temp)
    chosen = [o for o in context.view_layer.objects if o.select_get()]
    active = context.view_layer.objects.active
    try:
        for o in chosen:
            o.select_set(False)
        temp.select_set(True)
        bpy.ops.export_scene.gltf(
            filepath=path,
            export_format="GLB",
            use_selection=True,
            export_apply=False,
            export_attributes=True,
            export_yup=True,
        )
    finally:
        bpy.data.objects.remove(temp)
        bpy.data.meshes.remove(mesh)
        for o in chosen:
            o.select_set(True)
        context.view_layer.objects.active = active
    return sent


class BARRO_OT_send(Operator):
    """Send the active mesh to Barro, opening it there, and ready to be brought back after you sculpt it"""

    bl_idname = "barro.send"
    bl_label = "Send to Barro"
    bl_options = {"REGISTER"}

    apply_modifiers: BoolProperty(
        name="Apply modifiers",
        description="Send the mesh as it looks in the viewport, with its modifiers applied. Bringing it back then replaces the mesh and takes those modifiers off, since they're in it now",
        default=False,
    )

    @classmethod
    def poll(cls, context):
        obj = context.active_object
        return obj is not None and obj.type == "MESH"

    def invoke(self, context, event):
        self.apply_modifiers = context.scene.barro_bridge_apply_modifiers
        return self.execute(context)

    def execute(self, context):
        obj = context.active_object
        context.view_layer.update()
        prefs = preferences(context)
        path, reply_path = exchange_paths(obj)
        # A reply left from an earlier send is out of date now.
        try:
            os.remove(reply_path)
        except OSError:
            pass
        try:
            verts, polys = export_object(context, obj, path, self.apply_modifiers)
        except Exception as e:  # the glTF exporter reports its own problems
            self.report({"ERROR"}, "Couldn't export %s: %s" % (obj.name, e))
            return {"CANCELLED"}
        modifiers = [m.name for m in obj.modifiers] if self.apply_modifiers else []
        obj[RECORD] = json.dumps({"sent": path, "reply": reply_path, "verts": verts, "polys": polys, "applied": bool(self.apply_modifiers), "modifiers": modifiers, "sent_at": time.time()})

        folder = bridge_folder(prefs)
        if folder and barro_running(folder):
            leave_note(folder, path, reply_path)
            self.report({"INFO"}, "Sent %s to Barro" % obj.name)
            return {"FINISHED"}
        exe = find_executable(prefs)
        if not exe:
            self.report({"WARNING"}, "Exported %s, but Barro isn't running and its location isn't set (Preferences > Add-ons > Send to Barro)" % path)
            return {"CANCELLED"}
        try:
            start_barro(exe, path, reply_path)
        except OSError as e:
            self.report({"ERROR"}, "Couldn't start Barro: %s" % e)
            return {"CANCELLED"}
        self.report({"INFO"}, "Started Barro with %s" % obj.name)
        return {"FINISHED"}


# ---------------------------------------------------------------- the way back


def world_to_local(obj, pos):
    """Points in Blender's world axes (n, 3) as this object's own."""
    inverse = np.array(obj.matrix_world.inverted_safe(), dtype=np.float64)
    homogeneous = np.concatenate([pos, np.ones((len(pos), 1))], axis=1)
    return (homogeneous @ inverse.T)[:, :3]


def set_point_attribute(mesh, name, values):
    if name in mesh.attributes:
        mesh.attributes.remove(mesh.attributes[name])
    attr = mesh.attributes.new(name, "FLOAT", "POINT")
    attr.data.foreach_set("value", np.asarray(values, dtype=np.float32))


def set_face_attribute(mesh, name, values):
    if name in mesh.attributes:
        mesh.attributes.remove(mesh.attributes[name])
    attr = mesh.attributes.new(name, "INT", "FACE")
    attr.data.foreach_set("value", np.asarray(values, dtype=np.int32))


def face_sets_by_face(mesh, reply):
    """The reply's face sets for each of this mesh's own faces (they come by triangle). None when the triangles can't be matched up."""
    count = len(mesh.vertices)
    if reply.face_sets is None or count > 2_000_000:
        return None
    mesh.calc_loop_triangles()
    tri_verts = np.empty(len(mesh.loop_triangles) * 3, dtype=np.int64)
    mesh.loop_triangles.foreach_get("vertices", tri_verts)
    tri_face = np.empty(len(mesh.loop_triangles), dtype=np.int64)
    mesh.loop_triangles.foreach_get("polygon_index", tri_face)

    def keys(tris):
        s = np.sort(tris.reshape(-1, 3), axis=1)
        return (s[:, 0] * count + s[:, 1]) * count + s[:, 2]

    mine = keys(tri_verts)
    order = np.argsort(mine, kind="stable")
    theirs = keys(reply.numbers[reply.tris])
    at = np.searchsorted(mine[order], theirs)
    at = np.clip(at, 0, len(mine) - 1)
    found = mine[order][at] == theirs
    sets = np.zeros(len(mesh.polygons), dtype=np.int32)
    sets[tri_face[order[at[found]]]] = reply.face_sets[found]
    return sets


def move_points(obj, reply, how):
    """The reply's points laid over the mesh's own, by their numbers: a shape key, or the points themselves moved. Returns the shape key's name, if there is one."""
    mesh = obj.data
    count = len(mesh.vertices)
    flat = np.empty(count * 3, dtype=np.float64)
    mesh.vertices.foreach_get("co", flat)
    flat = flat.reshape(-1, 3)
    flat[reply.numbers] = world_to_local(obj, reply.pos)
    if how == "MOVE":
        mesh.vertices.foreach_set("co", flat.reshape(-1))
        mesh.update()
        key_name = None
    else:
        if mesh.shape_keys is None:
            obj.shape_key_add(name="Basis", from_mix=False)
        key = mesh.shape_keys.key_blocks.get(SHAPE_KEY_NAME) or obj.shape_key_add(name=SHAPE_KEY_NAME, from_mix=False)
        key.data.foreach_set("co", flat.reshape(-1).astype(np.float32))
        key.value = 1.0
        obj.active_shape_key_index = list(mesh.shape_keys.key_blocks).index(key)
        key_name = key.name
    if reply.mask is not None:
        mask = np.zeros(count, dtype=np.float32)
        mask[reply.numbers] = reply.mask
        set_point_attribute(mesh, "barro_mask", mask)
    sets = face_sets_by_face(mesh, reply)
    if sets is not None:
        set_face_attribute(mesh, "barro_face_set", sets)
    return key_name


def replace_mesh(obj, reply, rec):
    """The reply's mesh in place of the object's own. The object keeps its place, name and material slots; what the modifiers made is in the mesh now, so they go."""
    old = obj.data
    local = world_to_local(obj, reply.pos)
    new = bpy.data.meshes.new(old.name)
    new.from_pydata(local.tolist(), [], reply.tris.tolist())
    for material in old.materials:
        new.materials.append(material)
    try:
        new.shade_smooth()
    except AttributeError:
        for polygon in new.polygons:
            polygon.use_smooth = True
    if reply.mask is not None:
        set_point_attribute(new, "barro_mask", reply.mask)
    if reply.face_sets is not None:
        set_face_attribute(new, "barro_face_set", reply.face_sets)
    name = old.name
    old.name = name + ".before-barro"
    new.name = name
    obj.data = new
    dropped = []
    if rec.get("applied"):
        for modifier_name in rec.get("modifiers", []):
            modifier = obj.modifiers.get(modifier_name)
            if modifier is not None:
                obj.modifiers.remove(modifier)
                dropped.append(modifier_name)
    return dropped


class BARRO_OT_bring_back(Operator):
    """Bring the sculpt back from Barro (after File > Send back to Blender there) onto this object"""

    bl_idname = "barro.bring_back"
    bl_label = "Bring back from Barro"
    bl_options = {"REGISTER", "UNDO"}

    how: EnumProperty(
        name="How",
        description="What to do with the points that come back",
        items=[
            ("AUTO", "Shape key if the points kept their order", "A shape key named Barro when the sculpt still has the points that were sent, in their order; otherwise the mesh is replaced"),
            ("SHAPE_KEY", "As a shape key", "Lay the points over the mesh as a shape key named Barro; refused when Barro has changed the triangles"),
            ("MOVE", "Move the points", "Move the mesh's own points to the sculpt, with no shape key; refused when Barro has changed the triangles"),
            ("REPLACE", "Replace the mesh", "Use Barro's mesh in place of this one (its UVs aren't sent back, so they're lost)"),
        ],
        default="AUTO",
    )

    @classmethod
    def poll(cls, context):
        obj = context.active_object
        return obj is not None and obj.type == "MESH" and record_of(obj) is not None

    def invoke(self, context, event):
        self.how = context.scene.barro_bridge_how
        return self.execute(context)

    def execute(self, context):
        obj = context.active_object
        rec = record_of(obj)
        if not os.path.isfile(rec["reply"]):
            self.report({"ERROR"}, "Barro hasn't sent anything back yet: in Barro, use File > Send back to Blender")
            return {"CANCELLED"}
        try:
            reply = barro_reply.read(rec["reply"])
        except (OSError, ValueError, KeyError) as e:
            self.report({"ERROR"}, "Couldn't read what Barro sent back: %s" % e)
            return {"CANCELLED"}
        if obj.mode == "EDIT":
            bpy.ops.object.mode_set(mode="OBJECT")
        mesh = obj.data
        same = (
            reply.order_kept
            and not rec.get("applied")
            and rec.get("verts") == len(mesh.vertices)
            and rec.get("polys") == len(mesh.polygons)
            and reply.numbers is not None
            and len(reply.numbers) == len(reply.pos)
            and (len(reply.numbers) == 0 or int(reply.numbers.max()) < len(mesh.vertices))
        )
        how = self.how
        if how == "AUTO":
            how = "SHAPE_KEY" if same else "REPLACE"
        if how in ("SHAPE_KEY", "MOVE") and not same:
            self.report({"ERROR"}, "The points didn't keep their order (Barro changed the triangles, or the mesh was edited or sent with its modifiers applied): choose Replace the mesh")
            return {"CANCELLED"}
        if how == "REPLACE":
            had_keys = mesh.shape_keys is not None
            dropped = replace_mesh(obj, reply, rec)
            text = "Replaced the mesh of %s with Barro's (%d points)" % (obj.name, len(reply.pos))
            if dropped:
                text += "; its modifiers %s are in the mesh now, so they were taken off" % ", ".join(dropped)
            if had_keys:
                text += "; its shape keys stayed with the old mesh"
            self.report({"INFO"}, text)
        else:
            key = move_points(obj, reply, how)
            self.report({"INFO"}, "Laid Barro's points over %s as the shape key %s" % (obj.name, key) if key else "Moved the points of %s to Barro's" % obj.name)
        rec["brought_at"] = time.time()
        obj[RECORD] = json.dumps(rec)
        return {"FINISHED"}


# ---------------------------------------------------------------- the panel


class BARRO_PT_panel(Panel):
    bl_label = "Send to Barro"
    bl_idname = "BARRO_PT_panel"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "Barro"

    def draw(self, context):
        layout = self.layout
        obj = context.active_object
        mesh = obj is not None and obj.type == "MESH"
        col = layout.column()
        col.prop(context.scene, "barro_bridge_apply_modifiers")
        col.operator(BARRO_OT_send.bl_idname, icon="EXPORT")
        col.separator()
        col.prop(context.scene, "barro_bridge_how", text="")
        col.operator(BARRO_OT_bring_back.bl_idname, icon="IMPORT")
        box = layout.box()
        if not mesh:
            box.label(text="Pick a mesh to send.", icon="INFO")
            return
        state, rec = reply_state(obj)
        if state == "none":
            box.label(text="%s hasn't been sent yet." % obj.name, icon="INFO")
        else:
            box.label(text="Sent %s" % ago(time.time() - rec.get("sent_at", time.time())), icon="EXPORT")
            if state == "waiting":
                box.label(text="In Barro: File > Send back to Blender", icon="TIME")
            elif state == "new":
                box.label(text="Barro sent a new version.", icon="CHECKMARK")
            else:
                box.label(text="Brought back %s" % ago(time.time() - rec.get("brought_at", time.time())), icon="IMPORT")


def menu_entry(self, context):
    self.layout.operator(BARRO_OT_send.bl_idname, text="Send to Barro", icon="EXPORT")


def refresh_panel():
    """The panel only redraws when something happens in Blender, so while a send is waiting for its reply it's nudged now and then."""
    try:
        for window in bpy.context.window_manager.windows:
            for area in window.screen.areas:
                if area.type == "VIEW_3D":
                    area.tag_redraw()
    except AttributeError:
        pass
    return 3.0


classes = (BarroBridgePreferences, BARRO_OT_send, BARRO_OT_bring_back, BARRO_PT_panel)


def register():
    for c in classes:
        bpy.utils.register_class(c)
    bpy.types.Scene.barro_bridge_apply_modifiers = BoolProperty(
        name="Apply modifiers",
        description="Send the mesh as it looks in the viewport, with its modifiers applied. Bringing it back then replaces the mesh and takes those modifiers off, since they're in it now",
        default=False,
    )
    bpy.types.Scene.barro_bridge_how = EnumProperty(
        name="Bring back",
        description="What to do with the points that come back",
        items=[
            ("AUTO", "Shape key if the points kept their order", "A shape key named Barro when the sculpt still has the points that were sent, in their order; otherwise the mesh is replaced"),
            ("SHAPE_KEY", "As a shape key", "Lay the points over the mesh as a shape key named Barro; refused when Barro has changed the triangles"),
            ("MOVE", "Move the points", "Move the mesh's own points to the sculpt, with no shape key; refused when Barro has changed the triangles"),
            ("REPLACE", "Replace the mesh", "Use Barro's mesh in place of this one (its UVs aren't sent back, so they're lost)"),
        ],
        default="AUTO",
    )
    bpy.types.TOPBAR_MT_file_export.append(menu_entry)
    bpy.types.VIEW3D_MT_object.append(menu_entry)
    if not bpy.app.background:
        bpy.app.timers.register(refresh_panel, first_interval=3.0, persistent=True)


def unregister():
    if not bpy.app.background and bpy.app.timers.is_registered(refresh_panel):
        bpy.app.timers.unregister(refresh_panel)
    bpy.types.VIEW3D_MT_object.remove(menu_entry)
    bpy.types.TOPBAR_MT_file_export.remove(menu_entry)
    del bpy.types.Scene.barro_bridge_how
    del bpy.types.Scene.barro_bridge_apply_modifiers
    for c in reversed(classes):
        bpy.utils.unregister_class(c)
