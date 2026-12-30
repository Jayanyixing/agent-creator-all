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
                                  capture_output=True, timeout=360)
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
    # "false" and "0" are truthy in Python. A string from a caller must
    # never opt an unsaved live project into replacing its whole scene.
    active_scene = bpy.context.scene
    for flag in ("false", "0", "true", 0, 1, None):
        with check.assertRaisesRegex(ValueError, "replace_scene.*boolean"):
            br.run(input=src, replace_scene=flag)
        check.assertEqual(bpy.context.scene, active_scene)
        check.assertEqual(set(bpy.context.scene.objects), initial_meshes)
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

    # A still must also work in movie and multi-layer compositing projects.
    sc = bpy.context.scene
    settings = sc.render
    image = settings.image_settings
    settings.filepath = "//artist/original"

    def output_state():
        return (settings.filepath, settings.use_multiview, image.views_format,
                getattr(image, "media_type", None), image.file_format, image.color_depth,
                image.color_mode, settings.ffmpeg.format, settings.ffmpeg.codec)

    if hasattr(image, "media_type"):
        for media in ("VIDEO", "MULTI_LAYER_IMAGE"):
            image.media_type = media
            if media == "VIDEO":
                settings.ffmpeg.format = "QUICKTIME"
                settings.ffmpeg.codec = "PRORES"
            else:
                settings.use_multiview = True
                image.views_format = "MULTIVIEW"
                image.color_depth = "16"
            before = output_state()
            still = root / (media + ".png")
            br.run(output=still, width=64, height=64, samples=1)
            check.assertEqual(still.read_bytes()[:8], b"\x89PNG\r\n\x1a\n")
            check.assertEqual(output_state(), before)
        from types import SimpleNamespace
        cancelled = SimpleNamespace(render=lambda **kw: {"CANCELLED"})
        fake = SimpleNamespace(ops=SimpleNamespace(render=cancelled))
        with check.assertRaisesRegex(RuntimeError, "Failed to render"):
            br._render_png(fake, sc, root / "cancelled.png")
        check.assertEqual(output_state(), before)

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

    # A 10 mm part at 35 mm is closer than the old hardcoded 50 mm near plane.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc = bpy.context.scene
    sc.render.film_transparent = True
    bpy.ops.mesh.primitive_cube_add(size=.01)
    detail = root / "detail.png"
    br.run(eye="0,-0.035,0", target="0,0,0", output=detail, width=96, height=96, samples=1)
    check.assertGreater(sum(bpy.data.images.load(str(detail)).pixels[3::4]), 1000)
    check.assertLess(sc.camera.data.clip_start, .03)
    sc.camera.data.clip_start = .001
    sc.camera.data.type = "ORTHO"
    sc.camera.data.ortho_scale = .02
    br.run(camera=sc.camera.name)
    check.assertAlmostEqual(sc.camera.data.clip_start, .001)

    # Camera rails and invisible bounce cards must not shrink the subject.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc = bpy.context.scene
    sc.render.film_transparent = True
    bpy.ops.mesh.primitive_cube_add(size=2)
    cube = bpy.context.object
    bpy.ops.curve.primitive_bezier_circle_add(radius=500)
    rail = bpy.context.object
    rail.data.dimensions = "3D"
    bpy.ops.mesh.primitive_plane_add(size=900, location=(0, 0, -2))
    card = bpy.context.object
    card.visible_camera = False
    guides = bpy.data.meshes.new("Guide")
    guides.from_pydata([(-700, 0, 0), (700, 0, 0)], [(0, 1)], [])
    sc.collection.objects.link(bpy.data.objects.new("Guide", guides))
    png = root / "rails.png"
    result = br.run(camera="birdseye", width=96, height=96, samples=1, output=png)
    check.assertEqual(result["bounds_m"], {"min": [-1] * 3, "max": [1] * 3})
    check.assertGreater(sum(bpy.data.images.load(str(png)).pixels[3::4]), 500)
    check.assertFalse(card.visible_camera)
    check.assertGreaterEqual(br.run(info=True)["bounds_m"]["max"][0], 500)
    br.run(eye="0,-6,2", target="0,0,0")
    check.assertEqual(tuple(sc.camera.location), (0, -6, 2))

    # A rendered curve can itself be the only subject of a collection instance.
    cube.hide_render = True
    family = bpy.data.collections.new("Trim")
    family.objects.link(rail)
    sc.collection.objects.unlink(rail)
    bpy.ops.object.collection_instance_add(collection=family.name, location=(20, 0, 0))
    placement = bpy.context.object
    rail.data.bevel_depth = 2
    check.assertGreater(br.run(camera="birdseye")["bounds_m"]["max"][0], 520)
    rail.data.bevel_depth = 0
    rail.data.dimensions = "2D"
    rail.data.fill_mode = "BOTH"
    check.assertGreaterEqual(br.run(camera="birdseye")["bounds_m"]["max"][0], 520)
    cube.hide_render = False
    placement.visible_camera = False
    check.assertEqual(br.run(camera="birdseye")["bounds_m"], result["bounds_m"])

    # An explicit camera wins over a title strip or camera cut, only for the still.
    bpy.ops.object.camera_add(location=(10, 0, 10))
    original = bpy.context.object
    marker = sc.timeline_markers.new("Cut", frame=1)
    marker.camera = original
    editor = sc.sequence_editor_create()
    strips = editor.strips if hasattr(editor, "strips") else editor.sequences
    try:
        title = strips.new_effect(name="Title", type="COLOR", channel=1, frame_start=1, length=10)
    except TypeError:
        title = strips.new_effect(name="Title", type="COLOR", channel=1, frame_start=1, frame_end=11)
    title.color = (1, 0, 0)
    sc.render.use_sequencer = True
    for i, options in enumerate((dict(camera="birdseye"), dict(eye="0,-5,1", target="0,0,0"), {})):
        image = root / f"cut{i}.png"
        view = br.run(width=96, height=96, samples=1, output=image, **options)
        alpha = sum(bpy.data.images.load(str(image)).pixels[3::4])
        if options:
            check.assertGreater(alpha, 500)
            check.assertLess(alpha, 96 * 96)
            check.assertNotEqual(view["active_camera"], original.name)
        else:
            check.assertEqual(alpha, 96 * 96)
        check.assertEqual(marker.camera, original)
        check.assertTrue(sc.render.use_sequencer)
    current = sc.camera
    from types import SimpleNamespace
    fake = SimpleNamespace(ops=SimpleNamespace(render=SimpleNamespace(render=lambda **kw: {"CANCELLED"})))
    with check.assertRaisesRegex(RuntimeError, "Failed to render"):
        br._render_png(fake, sc, root / "failed.png", camera_view=True)
    check.assertEqual(sc.camera, current)
    check.assertEqual(marker.camera, original)
    check.assertTrue(sc.render.use_sequencer)
    cube.hide_render = True
    check.assertGreaterEqual(br.run(camera="birdseye")["bounds_m"]["max"][0], 700)

    # A viewport proxy must not crop an array used by the final render.
    # Conversely, a viewport-only array must not shrink the subject.
    for mode in ("object", "collection", "modifier", "viewport only", "other layer", "instance"):
        bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
        sc = bpy.context.scene
        bpy.ops.mesh.primitive_cube_add(size=2)
        cube = bpy.context.object
        modules = cube.modifiers.new("Facade", "ARRAY")
        modules.count = 12
        modules.show_viewport = mode not in ("modifier", "instance")
        modules.show_render = mode != "viewport only"
        cube.hide_viewport = mode == "object"
        family = bpy.data.collections.new("Facade")
        family.objects.link(cube)
        sc.collection.objects.unlink(cube)
        if mode == "instance":
            bpy.ops.object.collection_instance_add(collection=family.name, location=(5, 0, 0))
        else:
            sc.collection.children.link(family)
        family.hide_viewport = mode == "collection"
        active = bpy.context.view_layer
        if mode == "other layer":
            extra = sc.view_layers.new("Render")
            active.layer_collection.children[family.name].exclude = True
            extra.layer_collection.children[family.name].hide_viewport = True

        def switches():
            return (cube.hide_viewport, family.hide_viewport, modules.show_viewport, modules.show_render,
                    [(v.name, c.exclude, c.hide_viewport) for v in sc.view_layers for c in v.layer_collection.children])

        before = switches()
        result = br.run(camera="birdseye", width=128, height=128)
        end = (23 if modules.show_render else 1) + (5 if mode == "instance" else 0)
        check.assertEqual(result["bounds_m"]["max"], [end, 1, 1], mode)
        check.assertEqual(switches(), before)
        check.assertEqual(bpy.context.view_layer, active)
        if mode == "other layer":
            sc.render.use_single_layer = True
            check.assertEqual(br._scene_bounds(bpy, sc, Vector, include_hidden=False, framing=True), (None, None))
        if mode == "modifier":
            def interrupt(corner):
                check.assertTrue(modules.show_viewport)
                raise RuntimeError("interrupted measurement")

            with check.assertRaisesRegex(RuntimeError, "interrupted measurement"):
                br._scene_bounds(bpy, sc, interrupt, include_hidden=False, framing=True)
            check.assertEqual(switches(), before)
            check.assertEqual(br.run(info=True)["bounds_m"]["max"], [1, 1, 1])

    # A collection instance may be the only renderable object in a scene.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc = bpy.context.scene
    bpy.ops.mesh.primitive_cube_add(size=2)
    cube = bpy.context.object
    module = bpy.data.collections.new("Module")
    sc.collection.objects.unlink(cube)
    module.objects.link(cube)
    bpy.ops.object.collection_instance_add(collection=module.name, location=(14, 9, 10))
    result = br.run(camera="birdseye")
    check.assertEqual(result["bounds_m"], {"min": [13, 8, 9], "max": [15, 10, 11]})
    bpy.ops.mesh.primitive_cube_add(size=1)
    bpy.ops.mesh.primitive_cube_add(size=1, location=(-5000, 0, 0))
    bpy.context.object.hide_render = True
    # A disabled collection hides descendants, including instancers, but a
    # second visible path to the same object must keep it in the frame.
    disabled = bpy.data.collections.new("Reference")
    sc.collection.children.link(disabled)
    disabled.hide_render = True
    child = bpy.data.collections.new("Reference child")
    disabled.children.link(child)
    bpy.ops.mesh.primitive_cube_add(size=2, location=(5000, 0, 0))
    distant = bpy.context.object
    sc.collection.objects.unlink(distant)
    child.objects.link(distant)
    bpy.ops.object.collection_instance_add(collection=module.name, location=(0, 5000, 0))
    duplicate = bpy.context.object
    sc.collection.objects.unlink(duplicate)
    child.objects.link(duplicate)
    bpy.ops.mesh.primitive_cube_add(size=2, location=(-5, 0, 0))
    linked = bpy.context.object
    linked.hide_viewport = True
    child.objects.link(linked)
    inner = bpy.data.collections.new("Reference inside module")
    module.children.link(inner)
    inner.hide_render = True
    bpy.ops.mesh.primitive_cube_add(size=2, location=(0, 0, 5000))
    hidden_part = bpy.context.object
    sc.collection.objects.unlink(hidden_part)
    inner.objects.link(hidden_part)
    check.assertEqual(br.run(info=True)["bounds_m"]["max"][:2], [5001, 5001])
    instances = root / "instances.blend"
    bpy.ops.wm.save_as_mainfile(filepath=str(instances))
    eevee = root / "eevee.blend"
    result = render(instances, "--camera", "birdseye", "--engine", "BLENDER_EEVEE",
                    "--samples", 3, "--save-blend", eevee)
    check.assertEqual(result["bounds_m"], {"min": [-6, -1, -1], "max": [15, 10, 11]})
    check.assertEqual(result["samples"], 3)
    bpy.ops.wm.open_mainfile(filepath=str(eevee))
    sc = bpy.context.scene
    check.assertEqual(sc.eevee.taa_render_samples, 3)
    for p in ((0, 0, 0), (14, 9, 10), (-5, 0, 0)):
        view = world_to_camera_view(sc, sc.camera, Vector(p))
        check.assertTrue(.049 <= view.x <= .951 and .049 <= view.y <= .951, view)
    module = bpy.data.collections["Module"]
    module.instance_offset = (3, 0, 0)
    placed = next(o for o in sc.collection.objects if o.instance_type == "COLLECTION")
    placed.hide_viewport = True
    placed.scale = (2, 1, 1)
    check.assertEqual(br.run(camera="birdseye")["bounds_m"]["max"], [10, 10, 11])

    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc = bpy.context.scene
    archive = bpy.data.scenes.new("Approved")
    lights = bpy.data.collections.new("LT lights")
    archive.collection.children.link(lights)
    old_light = bpy.data.objects.new("Studio light", bpy.data.lights.new("Studio light", "AREA"))
    lights.objects.link(old_light)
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
    br.run(src, camera="Z view")
    check.assertEqual(sc.world, artist)
    sc.camera = existing
    sc.render.resolution_x = 1234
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
    check.assertEqual(list(bpy.data.scenes["Approved"].objects.keys()), ["Studio light"])
    check.assertNotIn("Studio light", bpy.context.scene.objects)
    check.assertEqual(sum(o.type == "LIGHT" for o in bpy.context.scene.objects), 4)

    # A common OBJ basename can also be its actual, external diffuse map.
    tile = root / "Tile.obj"
    tile.write_text("mtllib Tile.mtl\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\n"
                    "vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nusemtl Tile\nf 1/1 2/2 3/3 4/4\n")
    tile.with_suffix(".mtl").write_text("newmtl Tile\nKd 1 1 1\nmap_Kd Tile.png\n")
    texture = tile.with_suffix(".png")
    shutil.copyfile(detail, texture)
    original = texture.read_bytes()
    scene = root / "Tile.blend"
    with check.assertRaisesRegex(ValueError, "external image"):
        render(tile, "--save-blend", scene, "-o", texture, "--width", 64, "--samples", 1)
    check.assertEqual(texture.read_bytes(), original)
    check.assertFalse(scene.exists())

    hard = root / "Shared.png"
    os.link(texture, hard)
    for name in (texture.name, hard.name):
        with check.assertRaisesRegex(ValueError, "external image"):
            render(tile, "--save-blend", scene, "-o", root / "new" / ".." / name)
        check.assertTrue(hard.samefile(texture))
        check.assertFalse(scene.exists())
        check.assertEqual(texture.read_bytes(), original)

    render(tile, "--save-blend", scene)
    bpy.ops.wm.open_mainfile(filepath=str(scene))
    image = next(i for i in bpy.data.images if i.name == texture.name)
    image.filepath = "//Tile.png"
    alias = root / "Alias.png"
    alias.symlink_to(texture)
    with check.assertRaisesRegex(ValueError, "external image"):
        br.run(output=alias, width=64, samples=1)
    check.assertEqual(texture.read_bytes(), original)

    # Loading a previous preview for comparison does not make it a texture.
    preview = root / "Preview.png"
    shutil.copyfile(texture, preview)
    bpy.data.images.load(str(preview))
    br.run(output=preview, width=64, height=64, samples=1)
    check.assertEqual(struct.unpack(">II", preview.read_bytes()[16:24]), (64, 64))
    check.assertEqual(texture.read_bytes(), original)

    # Unresolved missing/../existing_dir must fail preflight BEFORE creating --save-blend.
    dir_png = root / "dir_out.png"
    dir_png.mkdir()
    side_blend = root / "should_not_exist.blend"
    with check.assertRaisesRegex(ValueError, "not a regular file"):
        render(scene, "-o", root / "missing_parent" / ".." / "dir_out.png",
               "--save-blend", side_blend, "--engine", "BLENDER_EEVEE", "--samples", 1, "--width", 64)
    check.assertFalse(side_blend.exists())
    check.assertFalse((root / "missing_parent").exists())

    # Sequencer ImageStrip input must be protected from overwrite AND auto-birdseye
    # on a zero-camera blend must render 3D geometry instead of a Sequencer color strip.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc = bpy.context.scene
    bpy.ops.mesh.primitive_cube_add(size=2, location=(0, 0, 0))
    cube = bpy.context.object
    mat = bpy.data.materials.new("RedGlow")
    mat.use_nodes = True
    emit = mat.node_tree.nodes.new("ShaderNodeEmission")
    emit.inputs["Color"].default_value = (1.0, 0.05, 0.05, 1.0)
    emit.inputs["Strength"].default_value = 3.0
    out_node = next(n for n in mat.node_tree.nodes if n.bl_idname == "ShaderNodeOutputMaterial")
    mat.node_tree.links.new(emit.outputs["Emission"], out_node.inputs["Surface"])
    cube.data.materials.append(mat)
    sc.render.use_sequencer = True
    sc.sequence_editor_create()
    strips = getattr(sc.sequence_editor, "strips", None)
    if strips is None:
        strips = sc.sequence_editor.sequences
    seq_in = root / "seq_in.png"
    shutil.copyfile(texture, seq_in)
    seq_orig = seq_in.read_bytes()
    strips.new_image("ImgStrip", str(seq_in), 1, 1)
    try:
        color_strip = strips.new_effect("GreenStrip", "COLOR", 2, frame_start=1, length=10)
    except TypeError:
        color_strip = strips.new_effect("GreenStrip", "COLOR", 2, frame_start=1, frame_end=10)
    color_strip.color = (0.0, 1.0, 0.0)
    seq_blend = root / "nocam_seq.blend"
    bpy.ops.wm.save_as_mainfile(filepath=str(seq_blend))
    with check.assertRaisesRegex(ValueError, "external image"):
        render(seq_blend, "-o", seq_in, "--engine", "BLENDER_EEVEE", "--samples", 1, "--width", 64)
    check.assertEqual(seq_in.read_bytes(), seq_orig)

    auto_out = root / "auto_birdseye.png"
    auto_res = render(seq_blend, "-o", auto_out, "--camera", "auto",
                      "--engine", "BLENDER_EEVEE", "--samples", 2, "--width", 96, "--height", 96)
    check.assertEqual(auto_res["active_camera"], "Auto_Birdseye")
    im_auto = bpy.data.images.load(str(auto_out))
    px = list(im_auto.pixels)
    reds = [px[i] for i in range(0, len(px), 4)]
    greens = [px[i + 1] for i in range(0, len(px), 4)]
    check.assertGreater(max(reds), 0.7, "Auto_Birdseye must render red 3D cube, not green sequencer")
    check.assertLess(sum(greens) / len(greens), 0.5, "Green sequencer must not hijack Auto_Birdseye")

    # Trailing "/" and "/." on -o or --save-blend must fail before touching existing files.
    keep_png = root / "keep_trailing.png"
    keep_png.write_bytes(b"KEEP_CLI_PNG")
    for bad_out in (f"{keep_png}/", f"{keep_png}/."):
        with check.assertRaisesRegex(ValueError, "directory-like"):
            br.parse_args([str(tile), "-o", bad_out])
        with check.assertRaisesRegex(ValueError, "directory-like"):
            br.run(tile, output=bad_out)
    check.assertEqual(keep_png.read_bytes(), b"KEEP_CLI_PNG")

    # UDIM (TILED), SEQUENCE frames, and Sequencer SceneStrip external images must all be protected.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc = bpy.context.scene
    bpy.ops.mesh.primitive_cube_add(size=2)
    cube = bpy.context.object
    udim1 = root / "tile.1001.png"
    udim2 = root / "tile.1002.png"
    seq1 = root / "frame_0001.png"
    seq2 = root / "frame_0002.png"
    sub_img = root / "other_scene_strip.png"
    for p in (udim1, udim2, seq1, seq2, sub_img):
        shutil.copyfile(texture, p)
    orig_bytes = texture.read_bytes()
    mat_u = bpy.data.materials.new("UdimSeq")
    mat_u.use_nodes = True
    nt = mat_u.node_tree
    tex_u = nt.nodes.new("ShaderNodeTexImage")
    img_u = bpy.data.images.load(str(udim1))
    img_u.source = "TILED"
    img_u.filepath = str(root / "tile.<UDIM>.png")
    img_u.tiles.new(1002)
    tex_u.image = img_u
    tex_s = nt.nodes.new("ShaderNodeTexImage")
    img_s = bpy.data.images.load(str(seq1))
    img_s.source = "SEQUENCE"
    tex_s.image = img_s
    cube.data.materials.append(mat_u)
    other = bpy.data.scenes.new("OtherScene")
    other.sequence_editor_create()
    ostrips = getattr(other.sequence_editor, "strips", None)
    if ostrips is None:
        ostrips = other.sequence_editor.sequences
    ostrips.new_image("SubImg", str(sub_img), 1, 1)
    sc.sequence_editor_create()
    mstrips = getattr(sc.sequence_editor, "strips", None)
    if mstrips is None:
        mstrips = sc.sequence_editor.sequences
    mstrips.new_scene("SubSceneStrip", other, 1, 1)
    for protected in (udim1, udim2, seq2, sub_img):
        with check.assertRaisesRegex(ValueError, "external image"):
            br.run(output=protected, width=64, height=64, samples=1)
        check.assertEqual(protected.read_bytes(), orig_bytes)

    # R14: Partially packed UDIM (tile 1001 packed, tile 1002 unpacked) & APFS case-mismatched
    # SEQUENCE / <UDIM> + MovieClip PNG sequences + linked VSE SceneStrip relative // paths.
    img_u.filepath = str(udim1)
    img_u.pack()
    with check.assertRaisesRegex(ValueError, "external image"):
        br.run(output=udim2, width=64, height=64, samples=1)
    check.assertEqual(udim2.read_bytes(), orig_bytes)

    case_dir = root / "apfs_case"
    case_dir.mkdir()
    cf1 = case_dir / "Frame_0001.PNG"
    cf2 = case_dir / "frame_0002.png"
    shutil.copyfile(texture, cf1)
    shutil.copyfile(texture, cf2)
    tex_cs = nt.nodes.new("ShaderNodeTexImage")
    img_cs = bpy.data.images.load(str(cf1))
    img_cs.source = "SEQUENCE"
    tex_cs.image = img_cs
    if sys.platform == "darwin":
        with check.assertRaisesRegex(ValueError, "external image"):
            br.run(output=cf2, width=64, height=64, samples=1)
        check.assertEqual(cf2.read_bytes(), orig_bytes)

    # MovieClip PNG sequence referenced via VSE CLIP strip and Camera BG MOVIE_CLIP
    mc_dir = root / "mc_seq"
    mc_dir.mkdir()
    mc1 = mc_dir / "clip_0001.png"
    mc2 = mc_dir / "clip_0002.png"
    shutil.copyfile(texture, mc1)
    shutil.copyfile(texture, mc2)
    clip = bpy.data.movieclips.load(str(mc1))
    mstrips.new_clip("ClipStrip", clip, 2, 1)
    for mc_target in (mc1, mc2):
        with check.assertRaisesRegex(ValueError, "external"):
            br.run(output=mc_target, width=64, height=64, samples=1)
        check.assertEqual(mc_target.read_bytes(), orig_bytes)

    # Linked VSE SceneStrip using relative "//" directory inside a subdirectory library .blend
    sublib = root / "sublib"
    sublib.mkdir()
    linked_png = sublib / "vse_linked.png"
    shutil.copyfile(texture, linked_png)
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    lib_sc = bpy.context.scene
    lib_sc.name = "LinkedVseScene"
    lib_sc.sequence_editor_create()
    lstrips = getattr(lib_sc.sequence_editor, "strips", None)
    if lstrips is None:
        lstrips = lib_sc.sequence_editor.sequences
    lstrips.new_image("LibImg", str(linked_png), 1, 1)
    lib_blend = sublib / "vse_lib.blend"
    bpy.ops.wm.save_as_mainfile(filepath=str(lib_blend))
    bpy.ops.file.make_paths_relative()
    bpy.ops.wm.save_as_mainfile(filepath=str(lib_blend))

    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    with bpy.data.libraries.load(str(lib_blend), link=True) as (data_from, data_to):
        data_to.scenes = ["LinkedVseScene"]
    linked_sc = bpy.data.scenes["LinkedVseScene"]
    main_sc = bpy.context.scene
    main_sc.sequence_editor_create()
    main_strips = getattr(main_sc.sequence_editor, "strips", None)
    if main_strips is None:
        main_strips = main_sc.sequence_editor.sequences
    main_strips.new_scene("LinkedStrip", linked_sc, 1, 1)
    main_blend = root / "main_linked_vse.blend"
    bpy.ops.wm.save_as_mainfile(filepath=str(main_blend))
    with check.assertRaisesRegex(ValueError, "external image"):
        render(main_blend, "-o", linked_png, "--engine", "BLENDER_EEVEE", "--samples", 1, "--width", 64)
    check.assertEqual(linked_png.read_bytes(), orig_bytes)

    # R16: --save-blend must refuse overwriting linked library .blend via APFS case or NFD/NFC alias.
    lib_orig_bytes = lib_blend.read_bytes()
    with check.assertRaisesRegex(ValueError, "linked library"):
        render(main_blend, "--save-blend", sublib / "VSE_LIB.BLEND")
    check.assertEqual(lib_blend.read_bytes(), lib_orig_bytes)

    cafe_lib = sublib / "caf\u00e9_lib.blend"
    shutil.copyfile(lib_blend, cafe_lib)
    cafe_lib_orig = cafe_lib.read_bytes()
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    with bpy.data.libraries.load(str(cafe_lib), link=True) as (_df, _dt):
        _dt.scenes = ["LinkedVseScene"]
    cafe_main = root / "cafe_main.blend"
    bpy.ops.wm.save_as_mainfile(filepath=str(cafe_main))
    with check.assertRaisesRegex(ValueError, "linked library"):
        render(cafe_main, "--save-blend", sublib / "cafe\u0301_lib.blend")
    check.assertEqual(cafe_lib.read_bytes(), cafe_lib_orig)

    # R16: SEQUENCE / TILED (UDIM) / MovieClip NFC-vs-NFD sibling frames must be protected on APFS.
    nfc_dir = root / "nfc_seq"
    nfc_dir.mkdir()
    seq1 = nfc_dir / "caf\u00e9_0001.png"
    seq2 = nfc_dir / "cafe\u0301_0002.png"
    shutil.copyfile(texture, seq1)
    shutil.copyfile(texture, seq2)
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    bpy.ops.mesh.primitive_cube_add(size=1)
    mat_seq = bpy.data.materials.new("SeqMat")
    mat_seq.use_nodes = True
    tex_node = mat_seq.node_tree.nodes.new("ShaderNodeTexImage")
    im_seq = bpy.data.images.load(str(seq1))
    im_seq.source = "SEQUENCE"
    tex_node.image = im_seq
    bpy.context.object.data.materials.append(mat_seq)
    seq_blend = root / "nfc_seq.blend"
    bpy.ops.wm.save_as_mainfile(filepath=str(seq_blend))
    with check.assertRaisesRegex(ValueError, "external image"):
        render(seq_blend, "-o", seq2, "--engine", "BLENDER_EEVEE", "--samples", 1, "--width", 32, "--height", 32)
    check.assertEqual(seq2.read_bytes(), orig_bytes)

    # R16: invalid samples / fov / degenerate eye==target must fail upfront with ValueError.
    with check.assertRaisesRegex(ValueError, "samples"):
        render(seq_blend, "-o", root / "bad_s.png", "--samples", 0, "--width", 32)
    with check.assertRaisesRegex(ValueError, "FOV"):
        render(seq_blend, "-o", root / "bad_fov.png", "--fov", 0, "--eye", "1,0,0", "--target", "0,0,0", "--samples", 1, "--width", 32)
    with check.assertRaisesRegex(ValueError, "distinct"):
        render(seq_blend, "-o", root / "bad_eye.png", "--eye", "1,2,3", "--target", "1,2,3", "--samples", 1, "--width", 32)

    # R17: non-finite lighting/exposure CLI flags and --sun/--cameras JSON values must raise ValueError.
    for bad_flag, bad_val in (("--exposure", "nan"), ("--exposure", "inf"), ("--sun-elevation", "nan"), ("--sky-strength", "-1"), ("--sky-strength", "nan")):
        with check.assertRaises(ValueError):
            render(seq_blend, "-o", root / "bad_lit.png", "--samples", 1, "--width", 32, bad_flag, bad_val)
    bad_sun = root / "bad_sun.json"
    bad_sun.write_text('{"sun_elevation_deg": Infinity, "sun_azimuth_deg": NaN}', encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "bad_sun.png", "--sun", bad_sun, "--samples", 1, "--width", 32)
    bad_cams = root / "bad_cams.json"
    bad_cams.write_text('[{"name":"BadCam","eye":[NaN,0,0],"target":[0,0,0],"fov":35,"perspective":true}]', encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "bad_cam.png", "--cameras", bad_cams, "--samples", 1, "--width", 32)

    # R18: <regular_file>/.. rejected on -o/--save-blend, zero up rejected, ±Y look-at fallback non-degenerate,
    #      non-finite/bool --lights rejected, and explicit malformed --sun JSON raises ValueError.
    reg_f = root / "reg_parent_blocker"
    reg_f.write_bytes(b"FILE")
    leaked_r18 = root / "leaked_r18.png"
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", reg_f / ".." / leaked_r18.name, "--samples", 1, "--width", 32)
    check.assertFalse(leaked_r18.exists())
    with check.assertRaises(ValueError):
        render(seq_blend, "--save-blend", reg_f / ".." / "leaked_r18.blend")
    check.assertFalse((root / "leaked_r18.blend").exists())

    zero_up_cams = root / "zero_up_cams.json"
    zero_up_cams.write_text('[{"name":"ZeroUp","eye":[0,-5,2],"target":[0,0,0],"up":[0,0,0],"fov":35,"perspective":true}]', encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "zu.png", "--cameras", zero_up_cams, "--samples", 1, "--width", 32)

    bad_lights = root / "bad_lights.json"
    bad_lights.write_text('[{"name":"L1","type":"point","position":[0,0,2],"power_w":NaN}]', encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "bl.png", "--lights", bad_lights, "--samples", 1, "--width", 32)
    bool_lights = root / "bool_lights.json"
    bool_lights.write_text('[{"name":"L2","type":"point","position":[0,0,2],"power_w":true}]', encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "bl2.png", "--lights", bool_lights, "--samples", 1, "--width", 32)

    malformed_sun = root / "malformed_sun.json"
    malformed_sun.write_text('{not valid json', encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "ms.png", "--sun", malformed_sun, "--samples", 1, "--width", 32)
    bool_sun = root / "bool_sun.json"
    bool_sun.write_text('{"sun_elevation_deg": true, "sun_azimuth_deg": 45}', encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "bs.png", "--sun", bool_sun, "--samples", 1, "--width", 32)

    # Collinear eye->target along ±Y with up=(0,1,0) produces valid orthonormal camera matrix.
    y_cams = root / "y_axis_cams.json"
    y_cams.write_text('[{"name":"YCam","eye":[0,-5,0],"target":[0,0,0],"up":[0,1,0],"fov":35,"perspective":true}]', encoding="utf-8")
    y_out = root / "y_cam_ok.png"
    res_y = render(seq_blend, "-o", y_out, "--cameras", y_cams, "--camera", "YCam", "--engine", "BLENDER_EEVEE", "--samples", 1, "--width", 32, "--height", 32)
    check.assertEqual(res_y["active_camera"], "YCam")
    check.assertTrue(y_out.is_file())

    # R19 (M3/M5/M6): dangling symlink output dir rejected, `<regular_file>/..` input rejected,
    # float32 camera collapse (1e9 vs 1e9+1) rejected, perspective=true w/o fov stays PERSP,
    # and _load_lights rejects `{}` and missing `tag` with ValueError.
    dang_t = root / "dang_should_not_exist"
    dang_l = root / "dang_out_link"
    dang_l.symlink_to(dang_t)
    with check.assertRaises(ValueError):
        render(seq_blend, "--save-blend", dang_l / "out.blend")
    check.assertFalse(dang_t.exists())
    with check.assertRaises((ValueError, FileNotFoundError)):
        render(reg_f / ".." / seq_blend.name, "--info")

    f32_cams = root / "f32_collapse_cams.json"
    f32_cams.write_text('[{"name":"F32","eye":[1e12,0,0],"target":[1e12+1000,0,0],"fov":35,"perspective":true}]'.replace("1e12+1000", "1000000001000"), encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "f32.png", "--cameras", f32_cams, "--samples", 1, "--width", 32)

    persp_nofov = root / "persp_nofov.json"
    persp_nofov.write_text('[{"name":"PerspNoFov","eye":[0,-5000,2000],"target":[0,0,0],"perspective":true}]', encoding="utf-8")
    res_pn = render(seq_blend, "--cameras", persp_nofov, "--camera", "PerspNoFov", "--save-blend", root / "pn.blend")
    check.assertEqual(res_pn["active_camera"], "PerspNoFov")
    check.assertEqual(bpy.data.objects["PerspNoFov"].data.type, "PERSP")

    dict_lights = root / "dict_lights.json"
    dict_lights.write_text("{}", encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "dl.png", "--lights", dict_lights, "--samples", 1, "--width", 32)
    notag_lights = root / "notag_lights.json"
    notag_lights.write_text('[{"plan_size":[600,600],"center":[0,0],"bottom":2800}]', encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "ntl.png", "--lights", notag_lights, "--samples", 1, "--width", 32)

    # R20 (M1/M6/M7): dangling leaf symlink, symlink loop, live symlink outputs rejected;
    # float32 1e39 overflow in _look_at rejected; _load_cameras strict schema validation.
    esc_dir = root / "r20_escaped_dir"
    dang_leaf = root / "r20_dang_leaf.png"
    dang_leaf.symlink_to(esc_dir / "pwned.png")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", dang_leaf, "--engine", "BLENDER_EEVEE", "--samples", 1, "--width", 32)
    check.assertFalse(esc_dir.exists())

    loop_a = root / "r20_loop_a.png"
    loop_b = root / "r20_loop_b.png"
    loop_a.symlink_to(loop_b)
    loop_b.symlink_to(loop_a)
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", loop_a, "--engine", "BLENDER_EEVEE", "--samples", 1, "--width", 32)

    ext_png = root / "r20_ext_keep.png"
    ext_png.write_bytes(b"KEEP_EXT_PNG")
    live_leaf = root / "r20_live_leaf.png"
    live_leaf.symlink_to(ext_png)
    with check.assertRaisesRegex(ValueError, "symlink"):
        render(seq_blend, "-o", live_leaf, "--engine", "BLENDER_EEVEE", "--samples", 1, "--width", 32)
    check.assertEqual(ext_png.read_bytes(), b"KEEP_EXT_PNG")

    ext_blend = root / "r20_ext_keep.blend"
    ext_blend.write_bytes(b"KEEP_EXT_BLEND")
    live_blend = root / "r20_live_leaf.blend"
    live_blend.symlink_to(ext_blend)
    with check.assertRaisesRegex(ValueError, "symlink"):
        render(seq_blend, "--save-blend", live_blend)
    check.assertEqual(ext_blend.read_bytes(), b"KEEP_EXT_BLEND")

    ov_cams = root / "r20_ov_cams.json"
    ov_cams.write_text('[{"name":"OvCam","eye":[1e39,0,0],"target":[0,0,0],"fov":35,"perspective":true}]', encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "ov.png", "--cameras", ov_cams, "--samples", 1, "--width", 32)

    for bad_idx, payload in enumerate([
        "{}",
        "[123]",
        '[{"name":"","eye":[0,-5,0],"target":[0,0,0]}]',
        '[{"name":"C","eye":[0,-5,0],"target":[0,0,0],"perspective":"false"}]',
    ]):
        bad_c = root / f"r20_bad_cam_{bad_idx}.json"
        bad_c.write_text(payload, encoding="utf-8")
        with check.assertRaises(ValueError):
            render(seq_blend, "-o", root / f"bc_{bad_idx}.png", "--cameras", bad_c, "--samples", 1, "--width", 32)

    # R21 (M1/M3/M5):
    # 1. M1: _load_lights accepts 0.0 in plan_size (2D vertical wall sconces) while still rejecting negative values.
    sconce_lights = root / "r21_sconce_lights.json"
    sconce_lights.write_text('[{"tag":"LT-01 Sconce","plan_size":[508.0,0.0],"center":[508.0,0.0,1270.0],"bottom":1016.0,"yaw":0.0}]', encoding="utf-8")
    sconce_out = root / "r21_sconce_out.png"
    res_sc = render(seq_blend, "-o", sconce_out, "--lights", sconce_lights, "--engine", "BLENDER_EEVEE", "--samples", 1, "--width", 32, "--height", 32)
    check.assertTrue(sconce_out.is_file())
    neg_lights = root / "r21_neg_lights.json"
    neg_lights.write_text('[{"tag":"LT-Bad","plan_size":[-1.0,500.0],"center":[0,0,1000],"bottom":900}]', encoding="utf-8")
    with check.assertRaises(ValueError):
        render(seq_blend, "-o", root / "neg_l.png", "--lights", neg_lights, "--samples", 1, "--width", 32)

    # 2. M3: live br.run() with src!=None must reject symlink outputs BEFORE mutating/wiping live session.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    artist_mesh = bpy.data.meshes.new("ArtistWorkMesh")
    artist_obj = bpy.data.objects.new("ArtistWork", artist_mesh)
    bpy.context.scene.collection.objects.link(artist_obj)
    for rep in (False, True):
        with check.assertRaisesRegex(ValueError, "symlink"):
            br.run(input=seq_blend, output=live_leaf, engine="BLENDER_EEVEE", samples=1, width=32, replace_scene=rep)
        check.assertEqual([o.name for o in bpy.context.scene.objects], ["ArtistWork"])
    check.assertEqual(ext_png.read_bytes(), b"KEEP_EXT_PNG")

    # 3. M5: blender_mcp_addon.py tolerates unrelated sibling symlink loops and rejects dir target with ValueError.
    import importlib.util as _iu
    _spec = _iu.spec_from_file_location("blender_mcp_addon", Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/scripts/blender_mcp_addon.py")
    addon_mod = _iu.module_from_spec(_spec)
    _spec.loader.exec_module(addon_mod)
    prof_root = root / "r21_profiles"
    ok_addon = prof_root / "5.5/scripts/addons/blender_mcp.py"
    ok_addon.parent.mkdir(parents=True)
    ok_addon.write_text("ADDON_PROTOCOL_VERSION = 1\nblendermcp_port = 9877\nbl_info = {}\n", encoding="utf-8")
    bad_prof = prof_root / "5.6/scripts"
    bad_prof.mkdir(parents=True)
    (bad_prof / "addons").symlink_to(bad_prof / "addons")
    info_m5 = addon_mod.destination(ok_addon)
    check.assertEqual(info_m5["affected_profiles"], ["5.5"])
    dir_addon = prof_root / "5.4/scripts/addons/blender_mcp.py"
    dir_addon.mkdir(parents=True)
    with check.assertRaisesRegex(ValueError, "regular file"):
        addon_mod.sync(dir_addon, "ADDON_PROTOCOL_VERSION = 1\n", False, root / "r21_bk")

    # R22 (M2/M3/M5):
    # 1. M2: br.run(replace_scene=False, sun=None, info=False, output=None, save_blend=...) preserves artist settings!
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc_live = bpy.context.scene
    w_art = bpy.data.worlds.new("ArtistCustomWorld")
    sc_live.world = w_art
    sc_live.render.engine = "BLENDER_EEVEE"
    sc_live.render.resolution_x = 1234
    sc_live.render.resolution_y = 777
    sc_live.eevee.taa_render_samples = 19
    cam_d = bpy.data.cameras.new("ArtistCam")
    cam_o = bpy.data.objects.new("ArtistCam", cam_d)
    sc_live.collection.objects.link(cam_o)
    sc_live.camera = cam_o
    m_art = bpy.data.meshes.new("ArtistMesh")
    o_art = bpy.data.objects.new("ArtistKeep", m_art)
    sc_live.collection.objects.link(o_art)
    r22_saved = root / "r22_preserved.blend"
    br.run(tile, replace_scene=False, sun=None, info=False, output=None, save_blend=r22_saved)
    check.assertEqual(sc_live.world.name, "ArtistCustomWorld")
    check.assertEqual(sc_live.render.engine, "BLENDER_EEVEE")
    check.assertEqual((sc_live.render.resolution_x, sc_live.render.resolution_y), (1234, 777))
    check.assertEqual(sc_live.eevee.taa_render_samples, 19)
    check.assertEqual(sc_live.camera.name, "ArtistCam")

    # 2. M3: invalid width/bool/engine/malformed lights JSON fail BEFORE wiping or mutating artist live scene.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    o_guard = bpy.data.objects.new("ArtistGuard", bpy.data.meshes.new("ArtistGuardMesh"))
    bpy.context.scene.collection.objects.link(o_guard)
    bad_json_lights = root / "r22_bad_lights.json"
    bad_json_lights.write_text("{not_valid_json", encoding="utf-8")
    for kwargs in (
        {"width": 1, "height": 32, "samples": 1, "output": root / "b1.png"},
        {"width": 70000, "height": 32, "samples": 1, "output": root / "b2.png"},
        {"width": True, "height": 32, "samples": 1, "output": root / "b3.png"},
        {"engine": "INVALID", "width": 32, "height": 32, "samples": 1, "output": root / "b4.png"},
        {"lights": bad_json_lights, "width": 32, "height": 32, "samples": 1, "output": root / "b5.png"},
    ):
        with check.assertRaises((ValueError, json.JSONDecodeError)):
            br.run(tile, replace_scene=True, **kwargs)
        check.assertEqual([o.name for o in bpy.context.scene.objects], ["ArtistGuard"])

    # 3. M5: regular file at `<profile>/scripts` raises ValueError in both apply=False and apply=True.
    reg_scripts_prof = prof_root / "5.3"
    reg_scripts_prof.mkdir(parents=True)
    (reg_scripts_prof / "scripts").write_text("NOT_A_DIR", encoding="utf-8")
    for do_apply in (False, True):
        with check.assertRaisesRegex(ValueError, "not a directory"):
            addon_mod.sync(reg_scripts_prof / "scripts/addons/blender_mcp.py", "ADDON_PROTOCOL_VERSION = 1\n", do_apply, root / "r22_bk")

    # R23 (M2 P1): camera=None, float32 overflow/collapse (--eye/--target and cameras JSON),
    # broken auto-detected OBJ sidecar, and self_test=True must fail BEFORE wiping/mutating live session.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc_r23 = bpy.context.scene
    w_r23 = bpy.data.worlds.new("R23ArtistWorld")
    sc_r23.world = w_r23
    sc_r23.render.engine = "BLENDER_EEVEE"
    sc_r23.eevee.taa_render_samples = 11
    sc_r23.render.resolution_x = 640
    sc_r23.render.resolution_y = 480
    o_r23 = bpy.data.objects.new("R23Guard", bpy.data.meshes.new("R23GuardMesh"))
    sc_r23.collection.objects.link(o_r23)
    f32_bad_cams = root / "r23_f32_cams.json"
    f32_bad_cams.write_text(json.dumps([{"name": "BigCam", "eye": [1e42, 0, 0], "target": [0, 0, 0]}]), encoding="utf-8")
    sidecar_obj = root / "r23_broken_sidecar.obj"
    shutil.copyfile(tile, sidecar_obj)
    (root / "r23_broken_sidecar_cameras.json").write_text("{broken json", encoding="utf-8")
    for src_in, repl, kw in (
        (tile, True, {"camera": None, "output": root / "r23_c1.png"}),
        (tile, True, {"eye": "1e39,0,0", "target": "0,0,0", "output": root / "r23_c2.png"}),
        (tile, True, {"eye": "1e10,0,0", "target": "10000000000.001,0,0", "output": root / "r23_c3.png"}),
        (tile, True, {"cameras": f32_bad_cams, "output": root / "r23_c4.png"}),
        (sidecar_obj, False, {}),
        (tile, False, {"self_test": True}),
    ):
        with check.assertRaises((ValueError, json.JSONDecodeError)):
            br.run(src_in, replace_scene=repl, **kw)
        check.assertEqual([o.name for o in bpy.context.scene.objects], ["R23Guard"])
        check.assertEqual(bpy.context.scene.world.name, "R23ArtistWorld")
        check.assertEqual(bpy.context.scene.render.engine, "BLENDER_EEVEE")
        check.assertEqual(bpy.context.scene.eevee.taa_render_samples, 11)

    # R24 (M2/M3): float32 squared-sum overflow (2e19 diff & 2e19 up), extreme camera aspect,
    # and missing explicit camera on OBJ/live sidecar must all fail BEFORE wiping or mutating live scene.
    f32_sq_cams = root / "r24_sq_cams.json"
    f32_sq_cams.write_text(json.dumps([{"name": "HugeCam", "eye": [2e22, 0, 0], "target": [0, 0, 0]}]), encoding="utf-8")
    f32_up_cams = root / "r24_up_cams.json"
    f32_up_cams.write_text(json.dumps([{"name": "HugeUp", "eye": [0, -5000, 2000], "target": [0, 0, 0], "up": [0, 0, 2e19]}]), encoding="utf-8")
    bad_asp_cams = root / "r24_asp_cams.json"
    bad_asp_cams.write_text(json.dumps([{"name": "AspCam", "eye": [0, -5000, 2000], "target": [0, 0, 0], "aspect": 1e-10}]), encoding="utf-8")
    good_r24_cams = root / "r24_good_cams.json"
    good_r24_cams.write_text(json.dumps([{"name": "CamA", "eye": [0, -5000, 2000], "target": [0, 0, 0]}]), encoding="utf-8")
    for src_in, repl, kw in (
        (tile, True, {"eye": "2e19,0,0", "target": "0,0,0", "output": root / "r24_1.png", "width": 64}),
        (tile, True, {"cameras": f32_sq_cams, "output": root / "r24_2.png", "width": 64}),
        (tile, True, {"cameras": f32_up_cams, "output": root / "r24_3.png", "width": 64}),
        (tile, True, {"cameras": bad_asp_cams, "output": root / "r24_4.png", "width": 64}),
        (tile, True, {"camera": "NoSuchCam", "output": root / "r24_5.png", "width": 64}),
        (None, False, {"cameras": good_r24_cams, "camera": "NoSuchCam", "output": root / "r24_6.png", "width": 64}),
    ):
        with check.assertRaises(ValueError):
            br.run(src_in, replace_scene=repl, **kw)
        check.assertEqual([o.name for o in bpy.context.scene.objects], ["R23Guard"])
        check.assertEqual(bpy.context.scene.world.name, "R23ArtistWorld")

    # R25 (M1/M3):
    # 1. Millimeter camera coords in (3.4e38, 3.4e41] divide in float64 before Vector() so pose succeeds cleanly.
    mm_big_cams = root / "r25_mm_big.json"
    mm_big_cams.write_text(json.dumps([{"name": "HugeMM", "eye": [1e39, 0.0, 0.0], "target": [1e39, 1000.0, 0.0], "up": [0.0, 0.0, 1.0], "fov": 38.0}]), encoding="utf-8")
    br.run(tile, replace_scene=True, cameras=mm_big_cams, camera="HugeMM", engine="BLENDER_EEVEE", samples=1, width=32, height=32, output=root / "r25_mm.png")
    check.assertTrue((root / "r25_mm.png").is_file())

    # 2. Live-append texture conflict fails BEFORE importing extra OBJ; empty live scene birdseye fails BEFORE mutating render settings.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc_r25 = bpy.context.scene
    sc_r25.render.engine = "BLENDER_EEVEE"
    sc_r25.render.resolution_x = 1234
    with check.assertRaisesRegex(ValueError, "geometry bounds"):
        br.run(None, replace_scene=False, engine="CYCLES", samples=16, width=64, output=root / "r25_empty.png")
    check.assertEqual(sc_r25.render.engine, "BLENDER_EEVEE")
    check.assertEqual(sc_r25.render.resolution_x, 1234)
    bpy.ops.mesh.primitive_cube_add(size=1)
    c_r25 = bpy.context.active_object
    c_r25.name = "R25Artist"
    m_r25 = bpy.data.materials.new("R25Mat")
    m_r25.use_nodes = True
    n_tex = m_r25.node_tree.nodes.new("ShaderNodeTexImage")
    live_tex = root / "r25_live_tex.png"
    shutil.copyfile(texture, live_tex)
    n_tex.image = bpy.data.images.load(str(live_tex))
    c_r25.data.materials.append(m_r25)
    with check.assertRaisesRegex(ValueError, "external image"):
        br.run(tile, replace_scene=False, output=live_tex, engine="BLENDER_EEVEE", samples=1, width=32)
    check.assertEqual([o.name for o in bpy.context.scene.objects], ["R25Artist"])

    # R26 (M1 P1): Live append mode (`replace_scene=False`) rolls back ALL newly created
    # objects/collections/materials/images when validation fails (lights/cameras before empty birdseye,
    # imported OBJ texture collision, wire-only empty birdseye, or GLB missing requested camera).
    r26_lights = root / "r26_lights.json"
    r26_lights.write_text(json.dumps([{"tag": "LT_1", "plan_size": [600, 600], "center": [0, 0, 2800], "bottom": 2700, "yaw": 0}]), encoding="utf-8")
    r26_cams = root / "r26_cams.json"
    r26_cams.write_text(json.dumps([{"name": "SuCam", "eye": [0, -5000, 2000], "target": [0, 0, 0], "up": [0, 0, 1], "fov": 38}]), encoding="utf-8")
    r26_wire = root / "r26_wire.obj"
    r26_wire.write_text("v 0 0 0\nv 1 0 0\nl 1 2\n", encoding="utf-8")

    # Case A & B: src=None + lights / cameras + birdseye on empty scene leaves zero objects/collections.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    with check.assertRaisesRegex(ValueError, "geometry bounds"):
        br.run(None, replace_scene=False, lights=r26_lights, output=root / "r26_a.png", engine="BLENDER_EEVEE", samples=1, width=32)
    check.assertEqual(list(bpy.context.scene.objects), [])
    check.assertEqual(list(bpy.context.scene.collection.children), [])
    with check.assertRaisesRegex(ValueError, "geometry bounds"):
        br.run(None, replace_scene=False, cameras=r26_cams, camera="birdseye", output=root / "r26_b.png", engine="BLENDER_EEVEE", samples=1, width=32)
    check.assertEqual(list(bpy.context.scene.objects), [])

    # Case C: importing tile.obj whose output collides with tile's own texture rolls back mesh & material.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    bpy.ops.mesh.primitive_cube_add(size=1)
    bpy.context.active_object.name = "R26ArtistCube"
    mats_before = set(m.name for m in bpy.data.materials)
    with check.assertRaisesRegex(ValueError, "external image"):
        br.run(tile, replace_scene=False, output=texture, engine="BLENDER_EEVEE", samples=1, width=32)
    check.assertEqual([o.name for o in bpy.context.scene.objects], ["R26ArtistCube"])
    check.assertEqual(set(m.name for m in bpy.data.materials), mats_before)

    # Case D: importing wire-only OBJ into empty scene with birdseye rolls back wire mesh.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    with check.assertRaisesRegex(ValueError, "geometry bounds"):
        br.run(r26_wire, replace_scene=False, output=root / "r26_d.png", engine="BLENDER_EEVEE", samples=1, width=32)
    check.assertEqual(list(bpy.context.scene.objects), [])

    # Case E: importing GLB with nonexistent camera name rolls back GLB mesh.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    bpy.ops.mesh.primitive_cube_add(size=1)
    r26_glb = root / "r26_mini.glb"
    bpy.ops.export_scene.gltf(filepath=str(r26_glb), export_format="GLB")
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    bpy.ops.mesh.primitive_cube_add(size=1)
    bpy.context.active_object.name = "R26ArtistOnly"
    with check.assertRaisesRegex(ValueError, "not found"):
        br.run(r26_glb, replace_scene=False, camera="NoSuchCam", output=root / "r26_e.png", engine="BLENDER_EEVEE", samples=1, width=32)
    check.assertEqual([o.name for o in bpy.context.scene.objects], ["R26ArtistOnly"])

    # R27 (MOD-1 P1): Post-framing failure in _render_png in live-append mode
    # must roll back imported objects, Auto_Birdseye, SkyWorld, world.use_fake_user, camera clips, & render settings.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    bpy.ops.mesh.primitive_cube_add(size=1)
    bpy.context.active_object.name = "R27ArtistCube"
    cd27 = bpy.data.cameras.new("R27ArtistCam"); cd27.clip_start, cd27.clip_end = 0.5, 50.0
    co27 = bpy.data.objects.new("R27ArtistCam", cd27); bpy.context.scene.collection.objects.link(co27)
    bpy.context.scene.camera = co27
    w27 = bpy.data.worlds.new("R27ArtistWorld"); w27.use_fake_user = False
    bpy.context.scene.world = w27
    sc27 = bpy.context.scene
    sc27.render.engine = "BLENDER_EEVEE"; sc27.render.resolution_x, sc27.render.resolution_y = 800, 600
    sc27.view_settings.exposure = 0.5
    prefs = bpy.context.preferences.addons["cycles"].preferences
    prefs.refresh_devices()
    prefs.compute_device_type = "NONE"
    for device in prefs.devices:
        device.use = device.type == "CPU"

    def device_state():
        return prefs.compute_device_type, {(d.type, d.id): d.use for d in prefs.devices}

    artist_devices = device_state()
    cycles = dict(engine="CYCLES", samples=1, width=32, height=32)
    # Both paths are still absent. A conflicting pair must not replace
    # the artist's live scene, create a directory or publish a partial PNG.
    nested = root / "outputs"
    pairs = [(nested / "a.png", nested / "a.png" / "b.blend"),
             (nested / "b.blend" / "a.png", nested / "b.blend"),
             (nested / "new" / ".." / "b.blend" / "a.png", nested / "b.blend")]
    if sys.platform == "darwin":
        pairs.append((nested / "Café.png", nested / "CAFE\u0301.PNG" / "b.blend"))
    for png, blend in pairs:
        with check.assertRaisesRegex(ValueError, "separate files"):
            br.run(tile, replace_scene=True, output=png, save_blend=blend, width=32, samples=1)
        check.assertEqual(bpy.context.scene, sc27)
        check.assertFalse(nested.exists())

    ro27 = root / "r27_ro"; ro27.mkdir(); os.chmod(ro27, 0o500)
    try:
        if os.geteuid() != 0:
            # Reject both destinations before replacing the live model or writing a PNG.
            unused = root / "unused.png"
            for paths in (dict(output=ro27 / "out.png"),
                          dict(save_blend=ro27 / "new" / "out.blend", output=unused)):
                with check.assertRaises(PermissionError):
                    br.run(tile, replace_scene=True, **paths, **cycles)
                check.assertEqual(bpy.context.scene, sc27)
                check.assertEqual(device_state(), artist_devices)
                check.assertFalse(unused.exists())

            # A directory appears at the final target only after preflight and device selection.
            late_png = root / "late.png"

            def block_publish(*_):
                late_png.mkdir()

            bpy.app.handlers.render_pre.append(block_publish)
            try:
                with check.assertRaises(IsADirectoryError):
                    br.run(tile, output=late_png, camera="birdseye", sun_elevation=45.0,
                           exposure=-1.0, save_blend=root / "failed.blend", **cycles)
            finally:
                bpy.app.handlers.render_pre.remove(block_publish)
            check.assertTrue(late_png.is_dir())
            check.assertFalse((root / "failed.blend").exists())
            check.assertEqual(device_state(), artist_devices)
            check.assertEqual(sorted(o.name for o in sc27.objects), ["R27ArtistCam", "R27ArtistCube"])
            check.assertEqual(sc27.camera.name, "R27ArtistCam")
            check.assertEqual(sc27.world.name, "R27ArtistWorld")
            check.assertFalse(w27.use_fake_user)
            check.assertAlmostEqual(cd27.clip_start, 0.5, places=5)
            check.assertAlmostEqual(cd27.clip_end, 50.0, places=5)
            check.assertEqual(sc27.render.engine, "BLENDER_EEVEE")
            check.assertEqual((sc27.render.resolution_x, sc27.render.resolution_y), (800, 600))
            check.assertAlmostEqual(sc27.view_settings.exposure, 0.5, places=5)

            # R28 (MOD-1 P1): save_blend + failing output must NOT write other.blend, overwrite artist.blend,
            # or hijack bpy.data.filepath!
            artist28 = root / "r28_artist.blend"
            other28 = root / "r28_other.blend"
            bpy.ops.wm.save_as_mainfile(filepath=str(artist28))
            with check.assertRaises(PermissionError):
                br.run(tile, replace_scene=False, save_blend=other28, output=ro27 / "fail.png",
                       engine="CYCLES", samples=4, width=64, height=64)
            check.assertEqual(Path(bpy.data.filepath).resolve(), artist28.resolve())
            check.assertFalse(other28.exists())
            with check.assertRaises(PermissionError):
                br.run(tile, replace_scene=False, save_blend=artist28, allow_in_place=True,
                       output=ro27 / "fail.png", engine="CYCLES", samples=4, width=64, height=64)
            bpy.ops.wm.open_mainfile(filepath=str(artist28))
            check.assertEqual(sorted(o.name for o in bpy.context.scene.objects), ["R27ArtistCam", "R27ArtistCube"])
            check.assertEqual(bpy.context.scene.render.engine, "BLENDER_EEVEE")

            # A file sync or another process may update either output during rendering.
            pair = (root / "review.png", root / "review.blend")
            for idx, target in enumerate(pair):
                if idx:
                    target.write_bytes(b"previous")
                def external_change(*_):
                    target.write_bytes(b"another revision")

                bpy.app.handlers.render_pre.append(external_change)
                try:
                    with check.assertRaisesRegex(RuntimeError, "Output changed"):
                        br.run(tile, output=pair[0], save_blend=pair[1], **cycles)
                finally:
                    bpy.app.handlers.render_pre.remove(external_change)
                check.assertEqual(target.read_bytes(), b"another revision")
                check.assertFalse(pair[1 - idx].exists())
                target.unlink()
                check.assertEqual(device_state(), artist_devices)

            # The user-facing path may point through a stable directory
            # alias. A new target during a render belongs to someone else.
            for mode in ("stable", "redirect", "new-parent", "new-scene-parent"):
                workspace = root / mode
                original = workspace / "first"
                original.mkdir(parents=True)
                alternate = workspace / "second"
                alternate.mkdir()
                current = workspace / "current"
                swap = mode.startswith("new-")
                if swap:
                    current.mkdir()
                else:
                    current.symlink_to(original, target_is_directory=True)
                preview = (workspace if mode == "new-scene-parent" else current) / "view.png"
                scene_output = (current if mode == "new-scene-parent" else workspace) / "result.blend"

                def change_folder(*_):
                    if swap:
                        current.rename(workspace / "old")
                        current.mkdir()
                    else:
                        current.unlink()
                        current.symlink_to(alternate, target_is_directory=True)

                if mode == "stable":
                    summary = br.run(output=preview, **cycles)
                    check.assertTrue((original / "view.png").samefile(summary["output"]))
                    continue
                bpy.app.handlers.render_pre.append(change_folder)
                try:
                    with check.assertRaisesRegex(RuntimeError, "Output changed"):
                        br.run(tile, save_blend=scene_output, output=preview, **cycles)
                finally:
                    bpy.app.handlers.render_pre.remove(change_folder)
                check.assertFalse(preview.exists())
                check.assertFalse(scene_output.exists())
                check.assertFalse((original / "view.png").exists())
                check.assertEqual(Path(bpy.data.filepath).resolve(), artist28.resolve())

            # Inject a real late save error from Blender's save handler.
            late_dir = root / "late"
            late_dir.mkdir()

            def block_save(*_):
                late_dir.chmod(0o500)

            prior = root / "approved.png"
            prior.write_bytes(b"existing approved preview")
            for outputs in ({}, {"output": prior}):
                bpy.app.handlers.save_pre.append(block_save)
                try:
                    with check.assertRaises(RuntimeError):
                        br.run(tile, save_blend=late_dir / "out.blend", **outputs, **cycles)
                finally:
                    bpy.app.handlers.save_pre.remove(block_save)
                    late_dir.chmod(0o700)
            check.assertEqual(prior.read_bytes(), b"existing approved preview")
            check.assertFalse((late_dir / "out.blend").exists())
            check.assertEqual(device_state(), artist_devices)
            check.assertEqual(Path(bpy.data.filepath).resolve(), artist28.resolve())
            check.assertEqual(sorted(o.name for o in bpy.context.scene.objects), ["R27ArtistCam", "R27ArtistCube"])

            # Both the append-only and render branches must save a usable copy.
            before = artist28.read_bytes()
            for options in ({}, dict(output=root / "copy.png", **cycles)):
                br.run(tile, save_blend=other28, **options)
                check.assertEqual(Path(bpy.data.filepath).resolve(), artist28.resolve())
                check.assertEqual(device_state(), artist_devices)
                check.assertEqual(artist28.read_bytes(), before)
                saved_names = sorted(o.name for o in bpy.context.scene.objects)
                check.assertGreater(len(saved_names), 2)
                bpy.ops.wm.open_mainfile(filepath=str(other28))
                check.assertEqual(sorted(o.name for o in bpy.context.scene.objects), saved_names)
                if options:
                    check.assertEqual(bpy.context.scene.render.engine, "CYCLES")
                    check.assertEqual(struct.unpack(">II", options["output"].read_bytes()[16:24]), (32, 32))
                bpy.ops.wm.open_mainfile(filepath=str(artist28))
    finally:
        os.chmod(ro27, 0o700)

    print("HANDOFF_OK")


if __name__ == "__main__":
    if "bpy" in sys.modules:
        _in_blender(Path(sys.argv[sys.argv.index("--") + 1]))
    else:
        unittest.main()
