# Reading what Barro sends back: a .glb with one mesh, and on top of it the point numbers (when the points kept their order), the mask, the face sets, and the UVs
# by corner and the materials by triangle (when the model has them).
# Plain Python and numpy, nothing from Blender, so it reads the same wherever it's run.
#
# MIT License. Copyright (c) 2026 Shane Gadsby. See LICENSE in this folder.

import json
import struct

import numpy as np

COMPONENT = {5120: "i1", 5121: "u1", 5122: "<i2", 5123: "<u2", 5125: "<u4", 5126: "<f4"}
WIDTH = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4}


class Reply:
    """What Barro sent: `pos` (n, 3) and `tris` (m, 3) in Blender's axes, and the extras that came with them."""

    def __init__(self):
        self.pos = None
        self.tris = None
        self.numbers = None  # Blender's own number for each point, or None when the order didn't hold
        self.mask = None  # a number from 0 to 1 for each point, or None when nothing is masked
        self.face_sets = None  # a number for each triangle, or None when there are none
        self.order_kept = False
        self.corner_uv = None  # (3 * triangles, 2): the UV of each corner, three for each triangle in `tris`' order, as glTF holds them (v up from the top), or None
        self.tri_material = None  # a material number for each triangle, or None when there is only the one
        self.material_names = []  # what each material number is called in Blender, when Barro knew


def read_accessor(doc, blob, index):
    acc = doc["accessors"][index]
    view = doc["bufferViews"][acc["bufferView"]]
    dtype = np.dtype(COMPONENT[acc["componentType"]])
    width = WIDTH[acc["type"]]
    count = acc["count"]
    start = view.get("byteOffset", 0) + acc.get("byteOffset", 0)
    stride = view.get("byteStride")
    if stride and stride != dtype.itemsize * width:
        raw = np.ndarray((count, width), dtype=dtype, buffer=blob, offset=start, strides=(stride, dtype.itemsize))
        return np.array(raw)
    return np.frombuffer(blob, dtype=dtype, count=count * width, offset=start).reshape(count, width).copy()


def read(path):
    with open(path, "rb") as f:
        data = f.read()
    if data[:4] != b"glTF":
        raise ValueError("this isn't a .glb file")
    doc = None
    blob = b""
    at = 12
    while at + 8 <= len(data):
        size, kind = struct.unpack_from("<I4s", data, at)
        body = data[at + 8 : at + 8 + size]
        if kind == b"JSON":
            doc = json.loads(body.decode("utf-8"))
        elif kind == b"BIN\0":
            blob = body
        at += 8 + size + (-size % 4)
    if doc is None or not doc.get("meshes"):
        raise ValueError("there is no mesh in this file")

    out = Reply()
    prim = doc["meshes"][0]["primitives"][0]
    attrs = prim["attributes"]
    pos = read_accessor(doc, blob, attrs["POSITION"]).astype(np.float64)
    # glTF has y up and Blender has z up: x stays, y goes to z, and z goes to minus y.
    out.pos = np.stack([pos[:, 0], -pos[:, 2], pos[:, 1]], axis=1)
    if "indices" in prim:
        out.tris = read_accessor(doc, blob, prim["indices"]).reshape(-1, 3).astype(np.int64)
    else:
        out.tris = np.arange(len(out.pos), dtype=np.int64).reshape(-1, 3)

    extras = (doc.get("extras") or {}).get("barro") or {}
    out.order_kept = bool(extras.get("orderKept")) and "_BARRO_VID" in attrs
    if out.order_kept:
        out.numbers = read_accessor(doc, blob, attrs["_BARRO_VID"]).reshape(-1).astype(np.int64)
    if "_BARRO_MASK" in attrs:
        out.mask = read_accessor(doc, blob, attrs["_BARRO_MASK"]).reshape(-1).astype(np.float32)
    if extras.get("faceSets") is not None:
        out.face_sets = read_accessor(doc, blob, extras["faceSets"]).reshape(-1).astype(np.int32)
    if extras.get("cornerUv") is not None:
        uv = read_accessor(doc, blob, extras["cornerUv"]).astype(np.float32)
        if len(uv) == len(out.tris) * 3:
            out.corner_uv = uv
    if extras.get("triMaterial") is not None:
        mat = read_accessor(doc, blob, extras["triMaterial"]).reshape(-1).astype(np.int32)
        if len(mat) == len(out.tris):
            out.tri_material = mat
    out.material_names = list(extras.get("materials") or [])
    return out
