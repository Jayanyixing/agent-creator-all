"""Isolated Blender handoff checks. Never attach to a desktop process."""
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/scripts"
BLENDER = os.environ.get("BLENDER_BIN") or shutil.which("blender") or "/Applications/Blender.app/Contents/MacOS/Blender"


class BlenderHandoffTests(unittest.TestCase):
    def test_explicit_metadata_must_be_regular_files(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            src = root / "input.obj"
            src.touch()
            # Invalid options must fail even before launching Blender.
            fake = root / "blender"
            fake.write_text("#!/bin/sh\nexit 0\n")
            fake.chmod(0o755)
            for option in ("--cameras", "--lights", "--sun"):
                for path in (root / "missing.json", root):
                    with self.subTest(option=option, path=path):
                        proc = subprocess.run([sys.executable, str(SCRIPTS / "blender_render.py"), str(src),
                                               option, str(path), "--no-sky", "--info"],
                                              env=dict(os.environ, BLENDER_BIN=str(fake)), text=True,
                                              capture_output=True, timeout=10)
                        self.assertNotEqual(proc.returncode, 0)
                        self.assertIn(option, proc.stderr)
                        self.assertIn(str(path), proc.stderr)

    @unittest.skipUnless(Path(BLENDER).is_file(), "requires Blender")
    def test_factory_startup(self):
        with tempfile.TemporaryDirectory() as temp:
            proc = subprocess.run([BLENDER, "-b", "--factory-startup", "--disable-autoexec",
                                   "--python-exit-code", "1", "--python", str(Path(__file__).resolve()),
                                   "--", str(Path(temp).resolve())], cwd=temp, text=True, encoding="utf-8",
                                  env=dict(os.environ, HOME=temp, PYTHONDONTWRITEBYTECODE="1"),
                                  capture_output=True, timeout=180)
            self.assertEqual(proc.returncode, 0, proc.stdout[-3500:] + proc.stderr[-3500:])
            self.assertIn("HANDOFF_OK", proc.stdout)


def _in_blender(root):
    import bpy
    from bpy_extras.object_utils import world_to_camera_view
    from mathutils import Vector

    if not bpy.app.background:
        raise RuntimeError("Use a separate factory-startup Blender process")
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(SCRIPTS))
    import blender_render as br
    import blender_lab_session as lab

    check = unittest.TestCase()

    def render(*options):
        argv = list(map(str, options))
        return br._run_in_blender(br.parse_args(argv), argv)

    def angles():
        node = next(n for n in bpy.context.scene.world.node_tree.nodes if n.bl_idname == "ShaderNodeTexSky")
        return tuple(round(math.degrees(a), 3) for a in (node.sun_elevation, node.sun_rotation))

    original_argv = sys.argv
    try:
        sys.argv = ["blender", "-b"]
        with check.assertRaises(SystemExit) as failure:
            lab.main()
        check.assertEqual(failure.exception.code, 2)
        with check.assertRaisesRegex(SystemExit, "after --"):
            br.main()
    finally:
        sys.argv = original_argv

    src = root / "tower.obj"
    src.write_text("o Tower\nv -1 0 -1\nv 1 0 -1\nv 1 0 1\nv -1 0 1\n"
                   "v -1 20 -1\nv 1 20 -1\nv 1 20 1\nv -1 20 1\n"
                   "f 1 2 3 4\nf 5 6 7 8\nf 1 2 6 5\nf 2 3 7 6\nf 3 4 8 7\nf 4 1 5 8\n")
    cameras = [dict(name=name, eye=[x, -40000, 14000], target=[0, 0, 10000], aspect=1.7778,
                    perspective=True, fov=38.0) for name, x in [("Z view", 10000), ("A view", -10000)]]
    (root / "tower_cameras.json").write_text(json.dumps(cameras))
    (root / "tower_lights.json").write_text(json.dumps([
        dict(tag="LT", center=[0, 0, 2000], bottom=2000, plan_size=[1016, 127], yaw=90)
    ]))
    sun = root / "tower_sun.json"
    sun.write_text(json.dumps(dict(sun_elevation_deg=60, sun_azimuth_deg=90)))

    before = src.read_bytes()
    hard = root / "alias.blend"
    os.link(src, hard)
    initial_meshes = set(bpy.context.scene.objects)
    for key in ("cameras", "lights", "sun"):
        for path in (root / "missing.json", root):
            with check.assertRaisesRegex(FileNotFoundError, "--" + key):
                br.run(src, replace_scene=True, **{key: path})
            check.assertEqual(set(bpy.context.scene.objects), initial_meshes)
    for opts in [("--save-blend", src), ("--save-blend", hard), ("--save-blend", hard, "--allow-in-place"),
                 ("-o", src), ("-o", hard)]:
        with check.assertRaises(ValueError):
            render(src, *opts)
        check.assertEqual(src.read_bytes(), before)
        check.assertEqual(set(bpy.context.scene.objects), initial_meshes)

    base = root / "base.blend"
    result = render(src, "--save-blend", base, "--sun-elevation=25", "--sun-rotation=45")
    check.assertEqual(result["active_camera"], "Z view")
    check.assertEqual(angles(), (25, 45))
    light = next(o for o in bpy.context.scene.objects if o.type == "LIGHT")
    check.assertAlmostEqual(light.data.size, 1.016, places=5)
    check.assertAlmostEqual(light.data.size_y, .127, places=5)
    check.assertAlmostEqual(light.rotation_euler.z, math.pi / 2, places=5)
    with check.assertRaises(ValueError):
        render(base, "--save-blend", base)
    render(base, "--save-blend", base, "--allow-in-place", "--sun-elevation", "24", "--sun-rotation", "55")
    check.assertEqual(angles(), (24, 55))

    for width, height in ((320, 192), (128, 320)):
        render(src, "--camera", "birdseye", "--width", width, "--height", height,
               "--save-blend", root / f"bird{width}.blend", "--no-sky")
        sc = bpy.context.scene
        bpy.context.view_layer.update()
        tower = next(o for o in sc.objects if o.type == "MESH")
        for vertex in tower.bound_box:
            p = world_to_camera_view(sc, sc.camera, tower.matrix_world @ Vector(vertex))
            check.assertTrue(.049 <= p.x <= .951 and .049 <= p.y <= .951, (width, height, p))
            check.assertTrue(sc.camera.data.clip_start < p.z < sc.camera.data.clip_end)

    half = root / "half.blend"
    sc.render.resolution_percentage = 50
    bpy.ops.wm.save_as_mainfile(filepath=str(half))
    png = root / "test.png"
    result = render(half, "--width", 320, "--height", 192, "--samples", 1, "--camera", "birdseye",
                    "--no-sky", "-o", png)
    check.assertEqual(struct.unpack(">II", png.read_bytes()[16:24]), (320, 192))
    check.assertEqual(result["resolution"], [320, 192])

    # A small object far from the camera used to disappear beyond the 1000 m clip plane.
    square = root / "square.obj"
    square.write_text("v -8 0 8\nv 8 0 8\nv 8 0 -8\nv -8 0 -8\nf 1 2 3 4\n")
    auto = render(square, "--save-blend", root / "auto.blend")
    check.assertEqual(auto["active_camera"], "Auto_Birdseye")
    views = [dict(name="Plan", eye=[0, 0, 1270000], perspective=False, height_mm=20000),
             dict(name="Tele", eye=[762000, 0, 1016000], perspective=True, fov=1.0)]
    (root / "square_cameras.json").write_text(json.dumps([
        dict(view, target=[0, 0, 0], up=[0, 1, 0], aspect=1) for view in views
    ]))
    for view in views:
        png = root / (view["name"] + ".png")
        render(square, "--camera", view["name"], "--samples", 1, "--width", 64, "-o", png)
        sc = bpy.context.scene
        check.assertEqual(sc.camera.data.type, "PERSP" if view["perspective"] else "ORTHO")
        mesh = next(o for o in sc.objects if o.type == "MESH")
        for corner in mesh.bound_box:
            depth = world_to_camera_view(sc, sc.camera, mesh.matrix_world @ Vector(corner)).z
            check.assertGreater(sc.camera.data.clip_end, depth)
        image = bpy.data.images.load(str(png))
        pixels = image.pixels[::4]
        check.assertGreater(abs(pixels[32 * 64 + 32] - pixels[0]), .1, view["name"])
    sc.camera.data.clip_end = 5000
    br.run(camera="Tele")
    check.assertEqual(sc.camera.data.clip_end, 5000)

    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc = bpy.context.scene
    existing = bpy.data.objects.new("Z view", bpy.data.cameras.new("Z view"))
    sc.collection.objects.link(existing)
    existing.location = (999, 999, 999)
    sc.camera = existing
    artist = sc.world = bpy.data.worlds.new("Artist")
    if artist.node_tree is None:
        artist.use_nodes = True
    artist.node_tree.nodes.new("ShaderNodeTexEnvironment").name = "StudioHDRI"
    sc.render.resolution_x = 1234
    br.run(src)
    check.assertEqual(sc.world, artist)
    br.run(src, sun=sun)
    check.assertEqual(angles(), (60, 90))
    check.assertEqual(sc.camera, existing)
    check.assertEqual(sc.render.resolution_x, 1234)
    check.assertIn("StudioHDRI", artist.node_tree.nodes)
    saved = root / "append.blend"
    br.run(src, camera="Z view", no_sky=True, save_blend=saved)
    check.assertNotEqual(sc.camera, existing)
    check.assertEqual(tuple(existing.location), (999, 999, 999))
    for actual, expected in zip(sc.camera.location, (10, -40, 14)):
        check.assertAlmostEqual(actual, expected, places=5)
    bpy.ops.wm.open_mainfile(filepath=str(saved))
    check.assertIn("StudioHDRI", bpy.data.worlds["Artist"].node_tree.nodes)
    print("HANDOFF_OK")


if __name__ == "__main__":
    if "bpy" in sys.modules:
        _in_blender(Path(sys.argv[sys.argv.index("--") + 1]))
    else:
        unittest.main()
