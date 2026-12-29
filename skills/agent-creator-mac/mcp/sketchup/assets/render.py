# MIT License
#
# Copyright (c) 2026 Khuong Doan
#
# Permission is hereby granted, free of charge, to any person obtaining a copy
# of this software and associated documentation files (the "Software"), to deal
# in the Software without restriction, including without limitation the rights
# to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
# copies of the Software, and to permit persons to whom the Software is
# furnished to do so, subject to the following conditions:
#
# The above copyright notice and this permission notice shall be included in all
# copies or substantial portions of the Software.
#
# THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
# IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
# FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
# AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
# LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
# OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
# SOFTWARE.

"""Build a Blender scene from a SketchUp MCP export: the OBJ (metres, Y up) and the cameras and lights JSON files.
Run it in the background:  blender -b -P <name>_blender.py
It starts from an empty scene and saves a new .blend next to the OBJ (never over an existing one).
Blender 3.2 or later. Light power, materials and render settings are starting values: adjust them to the project."""
import json
import math
import os

import bpy
from mathutils import Matrix, Vector

BASE = os.path.join(os.path.dirname(os.path.abspath(__file__)), __MODEL_STEM__)
OBJ = BASE + ".obj"
CAMERAS = BASE + "_cameras.json"
LIGHTS = BASE + "_lights.json"
BLEND = BASE + ".blend"
LIGHT_POWER_W = 20.0  # per light fitting (objects tagged LT)
LIGHT_COLOR = (1.0, 0.93, 0.84)  # warm white

bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.wm.obj_import(filepath=OBJ)  # the default axes (forward -Z, up Y) read the Y-up OBJ back to Z up
sc = bpy.context.scene

# OBJ colours (Kd) are SketchUp sRGB values, Blender reads them as linear: convert them
for m in bpy.data.materials:
    if not m.use_nodes:
        continue
    bsdf = next((n for n in m.node_tree.nodes if n.type == "BSDF_PRINCIPLED"), None)
    if bsdf is None:
        continue
    bc = bsdf.inputs["Base Color"]
    if not bc.is_linked:
        lin = [((v + 0.055) / 1.055) ** 2.4 if v > 0.04045 else v / 12.92 for v in bc.default_value[:3]]
        bc.default_value = (lin[0], lin[1], lin[2], 1.0)
    bsdf.inputs["Roughness"].default_value = 0.6


def look_at(obj, eye, target, up):
    f = (target - eye).normalized()
    r = f.cross(up)
    if r.length < 1e-6:
        r = f.cross(Vector((0.0, 1.0, 0.0)))
    r.normalize()
    u = r.cross(f)
    obj.matrix_world = Matrix(((r.x, u.x, -f.x, eye.x), (r.y, u.y, -f.y, eye.y), (r.z, u.z, -f.z, eye.z), (0.0, 0.0, 0.0, 1.0)))


corners = [obj.matrix_world @ Vector(c) for obj in sc.objects if obj.type == "MESH" for c in obj.bound_box]
aspect = None
with open(CAMERAS, encoding="utf-8") as fh:
    cameras = json.load(fh)
for c in cameras:
    data = bpy.data.cameras.new(c["name"])
    data.sensor_fit = "VERTICAL"
    data.clip_start = 0.05
    if c.get("perspective", True) and c.get("fov"):
        data.angle_y = math.radians(c["fov"])
    else:
        data.type = "ORTHO"
        data.ortho_scale = (c.get("height_mm") or 10000.0) / 1000.0
    cam = bpy.data.objects.new(c["name"], data)
    sc.collection.objects.link(cam)
    look_at(cam, Vector(c["eye"]) / 1000.0, Vector(c["target"]) / 1000.0, Vector(c.get("up") or (0.0, 0.0, 1.0)))
    if corners:
        forward = -cam.matrix_world.to_3x3().col[2].normalized()
        depth = max((p - cam.matrix_world.translation).dot(forward) for p in corners)
        data.clip_end = max(data.clip_end, 1.01 * depth)
    if sc.camera is None:
        sc.camera = cam
        aspect = c.get("aspect")

with open(LIGHTS, encoding="utf-8") as fh:
    lights = json.load(fh)
coll = bpy.data.collections.new("LT lights")
sc.collection.children.link(coll)
for i, lt in enumerate(lights):
    d = bpy.data.lights.new("%s %d" % (lt["tag"], i + 1), "AREA")
    d.shape = "RECTANGLE"
    d.size = max(lt["plan_size"][0] / 1000.0, 0.05)
    d.size_y = max(lt["plan_size"][1] / 1000.0, 0.05)
    d.energy = LIGHT_POWER_W
    d.color = LIGHT_COLOR
    ob = bpy.data.objects.new(d.name, d)
    ob.location = (lt["center"][0] / 1000.0, lt["center"][1] / 1000.0, lt["bottom"] / 1000.0 - 0.005)
    ob.rotation_euler = (0.0, 0.0, math.radians(lt.get("yaw", 0.0)))  # an area light shines down (-Z)
    if hasattr(ob, "visible_camera"):
        ob.visible_camera = False
    coll.objects.link(ob)

world = bpy.data.worlds.new("World")
world.use_nodes = True
next(n for n in world.node_tree.nodes if n.type == "BACKGROUND").inputs["Strength"].default_value = 0.3
sc.world = world
sc.render.engine = "CYCLES"
sc.cycles.samples = 128
sc.cycles.use_denoising = True
for vt in ("AgX", "Filmic"):
    try:
        sc.view_settings.view_transform = vt
        break
    except TypeError:
        continue
sc.render.resolution_x = 1920
sc.render.resolution_y = int(round(1920 / aspect)) if aspect else 1080
out = BLEND
k = 1
while os.path.exists(out):  # keep a .blend made earlier (it may hold lighting or material work)
    k += 1
    out = "%s (%d).blend" % (BLEND[:-6], k)
bpy.ops.wm.save_as_mainfile(filepath=out)
print("SKETCHUP_MCP_BLENDER_OK", out, len(cameras), "cameras", len(lights), "lights")
