"""Repeatable fixtures for the reference skills. No project files or live connections."""
import json
import math
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

SKILL = Path(__file__).resolve().parents[1] / "skills" / "agent-creator-mac"
WORK = SKILL / "blender-workbench" / "scripts"
DIMENSIONS = SKILL / "blender-reference-scene" / "scripts" / "check_dimensions.py"
RUNNER = SKILL / "blender-skills" / "blender-core" / "scripts" / "run_in_blender.py"
BLENDER = os.environ.get("BLENDER_EXE", "/Applications/Blender.app/Contents/MacOS/Blender")


class LocalChecks(unittest.TestCase):
    def test_backup_only_on_explicit_change(self):
        sync = runpy.run_path(str(SKILL / "scripts/blender_mcp_addon.py"))["sync"]
        old = "bl_info = {}\nblendermcp_port = 9877\nADDON_PROTOCOL_VERSION = 16\n"
        new = old.replace("16", "19")
        with tempfile.TemporaryDirectory() as folder:
            backup = Path(folder) / "backups"
            addon = Path(folder) / "blender_mcp.py"
            addon.write_text(old)
            self.assertFalse(sync(addon, new, False, backup)["matches"])
            self.assertEqual(addon.read_text(), old)
            self.assertFalse(backup.exists())
            info = sync(addon, new, True, backup)
            self.assertEqual(Path(info["backup"]).read_text(), old)
            self.assertEqual(addon.read_text(), new)
            self.assertFalse(sync(addon, new, True, backup)["changed"])
            with self.assertRaises(ValueError):
                sync(addon, old, True, backup)

    def test_shared_addon_profile_previews_both_paths_before_apply(self):
        sync = runpy.run_path(str(SKILL / "scripts/blender_mcp_addon.py"))["sync"]
        old = "bl_info = {}\nblendermcp_port = 9877\nADDON_PROTOCOL_VERSION = 16\n"
        new = old.replace("16", "19")
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            backup = root / "backups"
            first = root / "5.2/scripts/addons/blender_mcp.py"
            second = root / "5.3/scripts/addons/blender_mcp.py"
            first.parent.mkdir(parents=True)
            first.write_text(old)
            second.parent.parent.mkdir(parents=True)
            second.parent.symlink_to(first.parent, target_is_directory=True)
            for path in (first, second):
                report = sync(path, new, False, backup)
                self.assertEqual(report["resolved_file"], str(first))
                self.assertEqual(report["affected_profiles"], ["5.2", "5.3"])
                self.assertTrue(report["requires_shared_target"])
                for unconfirmed in (None, second):
                    with self.assertRaisesRegex(ValueError, "--shared-target"):
                        sync(path, new, True, backup, shared_target=unconfirmed)
                    self.assertEqual(first.read_text(), old)
                    self.assertFalse(backup.exists())
            report = sync(second, new, True, backup, shared_target=first)
            self.assertEqual(Path(report["backup"]).read_text(), old)
            self.assertEqual(first.read_text(), new)
            self.assertTrue(second.parent.is_symlink())

    def test_tilt_and_local_ridge(self):
        measure = runpy.run_path(str(WORK / "section_probe.py"))["section"]
        radii = [1, 2, 3]
        self.assertEqual(measure(radii, [2, 4, 6])["bulge"], 0)
        self.assertEqual(measure(radii, [2, 5, 6])["bulge"], 1)
        self.assertAlmostEqual(measure(radii, [1, 2, 1])["turn_deg"], 90)
        self.assertIsNone(measure(radii, [1, None, 1]))

    def test_tool_discovery(self):
        data = json.loads(subprocess.check_output([sys.executable, RUNNER, "--list"]))
        self.assertTrue({"qa_check", "camera_frame", "check_export", "composite", "splat"} <= data["tools"].keys())


@unittest.skipUnless(Path(BLENDER).is_file(), "requires local Blender")
class RealBlender(unittest.TestCase):
    def test_evaluated_dimensions_and_capture_settings(self):
        with tempfile.TemporaryDirectory() as folder:
            proc = subprocess.run([BLENDER, "-b", "--factory-startup", "--disable-autoexec",
                                   "--python-exit-code", "1", "--python", str(Path(__file__).resolve()),
                                   "--", str(Path(folder).resolve())],
                                  env=dict(os.environ, HOME=folder), text=True, capture_output=True, timeout=120)
            self.assertEqual(proc.returncode, 0, proc.stdout[-3000:] + proc.stderr[-3000:])
            self.assertIn("PROBE_OK", proc.stdout)

    def test_measured_opening_and_inferred_width(self):
        # Opposing faces at x = -0.45 and +0.45, with an applied world scale of one metre.
        build = """
import bpy
bpy.context.scene.unit_settings.system = 'METRIC'
for sign, name in [(-1,'Left'), (1,'Right')]:
    bpy.ops.mesh.primitive_cube_add(size=1, location=(sign*.5,0,0))
    jamb = bpy.context.object
    jamb.scale.x = .1
    jamb.name = name
"""
        known = dict(name="clearance", axis="X", source="survey", basis="known",
                     target_mm=900, tolerance_mm=0.1)
        known.update({"from": ["Left", "max"], "to": ["Right", "min"]})
        guess = dict(name="depth", axis="Y", source="photo", basis="inferred", target_mm=600)
        guess.update({"from": ["Left", "min"], "to": ["Left", "max"]})
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder) / "geometry"
            report = out / "scene-probe.json"
            spec = Path(folder) / "rules.json"
            subprocess.run([BLENDER, "-b", "--factory-startup", "--disable-autoexec", "--python-exit-code", "1",
                            "--python-expr", build, "--python", WORK / "scene_probe.py", "--", "--no-render",
                            "--out", out, "--objects", "Left", "Right"], check=True, stdout=subprocess.PIPE)

            def check(items, expected_code, factor=1000):
                spec.write_text(json.dumps({"checks": items, "mm_per_unit": factor}))
                result = subprocess.run([sys.executable, DIMENSIONS, report, spec], capture_output=True, text=True)
                self.assertEqual(result.returncode, expected_code, result.stderr + result.stdout)
                return json.loads(result.stderr if expected_code == 2 else result.stdout)

            result = check([known, guess], 0)
            self.assertEqual(result["checked"], 1)
            self.assertAlmostEqual(result["measurements"][0]["measured_mm"], 900, places=2)
            self.assertIsNone(result["measurements"][1]["pass"])
            self.assertFalse(check([dict(known, target_mm=910)], 3)["pass"])
            self.assertIsNone(check([guess], 3)["pass"])
            self.assertFalse(check([known], 2, factor=1)["ok"])
            self.assertFalse(check([dict(known, to=["Unknown", "min"])], 2)["ok"])
            raw = json.loads(report.read_text())
            raw["status"] = "in_progress"
            report.write_text(json.dumps(raw))
            self.assertFalse(check([known], 2)["ok"])

    def test_section_and_missing_rays(self):
        def probe(radius, *limits):
            args = [sys.executable, RUNNER, "--require-pass", WORK / "section_probe.py", "--",
                    "--object", "Cube", "--center", "0", "0", "--radii", ".1", ".2", radius,
                    "--angles", "0", "90", *limits]
            result = subprocess.run(args, text=True, capture_output=True)
            self.assertIn(result.returncode, (0, 3), result.stderr + result.stdout)
            return result.returncode, json.loads(result.stdout)

        self.assertEqual(probe(".3", "--max-bulge", "0")[0], 0)
        self.assertEqual(probe(".3")[0], 3)
        code, data = probe("2", "--max-turn-deg", "30")
        self.assertEqual(code, 3)
        self.assertEqual(data["missing_deg"], [0, 90])


def _in_blender(root):
    import bpy
    from unittest.mock import patch
    if not bpy.app.background:
        raise RuntimeError("Only run in a disposable background Blender process")
    check = unittest.TestCase()
    probe = runpy.run_path(str(WORK / "scene_probe.py"))
    evaluate = runpy.run_path(str(DIMENSIONS))["evaluate"]
    scene = bpy.context.scene
    cube = scene.objects["Cube"]
    array = cube.modifiers.new("Repeat", "ARRAY")
    array.count = 3
    spec = {"mm_per_unit": 1000, "checks": [{
        "name": "Width", "source": "survey", "axis": "X", "basis": "known",
        "from": ["Cube", "min"], "to": ["Cube", "max"], "target_mm": 2000, "tolerance_mm": .1,
    }]}
    for visibility in ("visible", "hidden", "disabled"):
        cube.hide_set(visibility == "hidden")
        cube.hide_viewport = visibility == "disabled"
        bpy.context.view_layer.update()
        report = probe["run"](dict(out=root / visibility, objects=["Cube"], render=False))
        if visibility == "disabled":
            check.assertEqual(report["objects"][0]["geometry"]["status"], "not_audited")
            with check.assertRaisesRegex(ValueError, "No measured world bounds"):
                evaluate(report, spec)
            check.assertTrue(cube.hide_viewport)
        else:
            result = evaluate(report, spec)
            check.assertAlmostEqual(result["measurements"][0]["measured_mm"], 6000)
            check.assertFalse(result["pass"])
    cube.hide_viewport = False
    cube.modifiers.remove(array)

    render = scene.render
    image = render.image_settings
    render.engine = "BLENDER_WORKBENCH"
    scene.display.render_aa = "8"
    seen = []

    def capture_settings(_):
        seen.append((scene.display.render_aa, scene.eevee.taa_render_samples))

    bpy.app.handlers.render_pre.append(capture_settings)
    for media, requested in (("IMAGE", 2), ("VIDEO", 5), ("MULTI_LAYER_IMAGE", 5)):
        if hasattr(image, "media_type"):
            image.media_type = media
        elif media != "IMAGE":
            continue
        if media == "VIDEO":
            render.ffmpeg.format = "QUICKTIME"
            render.ffmpeg.codec = "PRORES"
        elif media == "MULTI_LAYER_IMAGE":
            render.use_multiview = True
            image.views_format = "MULTIVIEW"
            image.color_depth = "16"

        def state():
            return (probe["render_settings"](scene), image.views_format, render.filepath, scene.camera,
                    render.ffmpeg.format, render.ffmpeg.codec, scene.eevee.taa_render_samples)

        before = state()
        report = probe["run"](dict(out=root / media, samples=requested, width=64, height=64))
        check.assertEqual(state(), before)
        check.assertEqual(report["status"], "complete")
        check.assertTrue(Path(report["captures"][0]["image"]).read_bytes().startswith(b"\x89PNG\r\n\x1a\n"))
        actual = "8" if requested == 2 else "5"
        check.assertEqual(seen[-1], (actual, before[-1]))
        check.assertEqual(report["capture_settings"]["workbench_render_aa"], actual)
        check.assertEqual(any("Workbench does not support" in v for v in report["limitations"]), requested == 2)

    # A timeline camera cut must not replace the requested view at render time.
    active = scene.camera
    away = active.copy()
    scene.collection.objects.link(away)
    away.location = (100, 100, 100)
    marker = scene.timeline_markers.new("Cut", frame=scene.frame_current)
    marker.camera = away
    scene.camera = active
    bpy.context.view_layer.update()
    report = probe["run"](dict(out=root / "cut", width=64, height=64, cameras=[active.name, away.name]))
    alpha = [sum(bpy.data.images.load(c["image"]).pixels[3::4]) for c in report["captures"]]
    check.assertGreater(alpha[0], 100)
    check.assertEqual(alpha[1], 0)
    check.assertEqual(marker.camera, away)
    check.assertEqual(state(), before)

    def interrupt(*args):
        check.assertIsNone(marker.camera)
        scene.camera = away
        check.assertEqual(image.file_format, "PNG")
        check.assertEqual(scene.display.render_aa, "5")
        raise RuntimeError("capture interrupted")

    with patch.dict(probe["run"].__globals__, capture=interrupt):
        with check.assertRaisesRegex(RuntimeError, "capture interrupted"):
            probe["run"](dict(out=root / "interrupted", samples=5, width=64, height=64))
    check.assertEqual(state(), before)
    check.assertEqual(marker.camera, away)
    check.assertEqual(json.loads((root / "interrupted/scene-probe.json").read_text())["status"], "failed")

    # Viewport-disabled renderable object after reopen must report true saved transform
    # and centered landmark projection (never bogus Identity), and dir collision must not leak temp files.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc = bpy.context.scene
    bpy.ops.mesh.primitive_cube_add(size=2, location=(5.0, 0.0, 0.0))
    hidden = bpy.context.object
    hidden.name = "HiddenCube"
    hidden.hide_viewport = True
    hidden.hide_render = False
    cam_data = bpy.data.cameras.new("Cam")
    cam_obj = bpy.data.objects.new("Cam", cam_data)
    sc.collection.objects.link(cam_obj)
    cam_obj.location = (5.0, -8.0, 0.0)
    cam_obj.rotation_euler = (math.radians(90.0), 0.0, 0.0)
    sc.camera = cam_obj
    hidden_blend = root / "hidden_lm.blend"
    bpy.ops.wm.save_as_mainfile(filepath=str(hidden_blend))
    bpy.ops.wm.open_mainfile(filepath=str(hidden_blend))
    h_out = root / "hidden_probe"
    h_rep = probe["run"](dict(
        out=h_out, width=128, height=128, samples=1,
        landmarks=[{"name": "center", "object": "HiddenCube", "point": [0, 0, 0]}],
    ))
    h_obj = next(o for o in h_rep["objects"] if o["name"] == "HiddenCube")
    check.assertAlmostEqual(h_obj["matrix_world"][0][3], 5.0, places=4)
    lm = h_rep["captures"][0]["landmarks"][0]
    check.assertAlmostEqual(lm["world"][0], 5.0, places=4)
    check.assertTrue(lm["inside_frame"], lm)
    check.assertAlmostEqual(lm["pixel"][0], 64.0, places=1)

    dir_out = root / "dir_collision"
    (dir_out / "00-Cam.png").mkdir(parents=True)
    with check.assertRaises(IsADirectoryError):
        probe["run"](dict(out=dir_out, overwrite=True, width=64, height=64, samples=1))
    check.assertEqual([p.name for p in dir_out.iterdir() if p.name.startswith(".00-Cam-")], [])

    # R14: Excluded LayerCollection must NOT crash default scene_probe (without explicit objects),
    # while explicitly naming an excluded object still raises ValueError.
    ex_col = bpy.data.collections.new("ExcludedCol")
    bpy.context.scene.collection.children.link(ex_col)
    ex_mesh = bpy.data.meshes.new("ExMesh")
    ex_obj = bpy.data.objects.new("ExcludedObj", ex_mesh)
    ex_col.objects.link(ex_obj)
    bpy.context.view_layer.layer_collection.children["ExcludedCol"].exclude = True
    bpy.context.view_layer.update()
    ex_rep = probe["run"](dict(out=root / "excluded_ok", render=False))
    check.assertEqual(ex_rep["status"], "complete")
    check.assertNotIn("ExcludedObj", [o["name"] for o in ex_rep["objects"]])
    with check.assertRaisesRegex(ValueError, "excluded from active view layer"):
        probe["run"](dict(out=root / "excluded_explicit", render=False, objects=["ExcludedObj"]))
    with check.assertRaisesRegex(ValueError, "excluded from active view layer"):
        probe["run"](dict(
            out=root / "excluded_lm", render=False,
            landmarks=[{"name": "ex_pt", "object": "ExcludedObj", "point": [0, 0, 0]}],
        ))

    # R15: Linked same-name object collision (`Cube` vs `Cube [lib.blend]`):
    # filtered capture must hide unselected linked Cube, name_full must resolve linked Cube,
    # and excluded local Cube must still fail even when linked Cube is active.
    lib_blend = root / "lib.blend"
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    bpy.ops.mesh.primitive_cube_add(size=1, location=(3.0, 0.0, 0.0))
    bpy.context.object.name = "Cube"
    bpy.ops.wm.save_as_mainfile(filepath=str(lib_blend))

    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc = bpy.context.scene
    bpy.ops.mesh.primitive_cube_add(size=1, location=(-3.0, 0.0, 0.0))
    local_cube = bpy.context.object
    local_cube.name = "Cube"
    with bpy.data.libraries.load(str(lib_blend), link=True) as (_df, dt):
        dt.objects = ["Cube"]
    linked_cube = dt.objects[0]
    sc.collection.objects.link(linked_cube)
    cam_d = bpy.data.cameras.new("Cam")
    cam_o = bpy.data.objects.new("Cam", cam_d)
    sc.collection.objects.link(cam_o)
    cam_o.location = (0.0, -10.0, 0.0)
    cam_o.rotation_euler = (math.radians(90.0), 0.0, 0.0)
    sc.camera = cam_o
    bpy.context.view_layer.update()

    # 1. Addressing linked object by exact name_full succeeds.
    rep_link = probe["run"](dict(out=root / "linked_full", render=False, objects=[linked_cube.name_full]))
    check.assertEqual([o["name"] for o in rep_link["objects"]], [linked_cube.name_full])

    # 2. Filtering to local `Cube` must hide linked `Cube [lib.blend]` (right half of render stays alpha=0).
    rep_loc = probe["run"](dict(out=root / "linked_filt", width=128, height=64, samples=1, objects=["Cube"]))
    im_f = bpy.data.images.load(rep_loc["captures"][0]["image"])
    px_f = list(im_f.pixels)
    right_alpha = sum(px_f[(y * 128 + x) * 4 + 3] for y in range(64) for x in range(70, 128))
    left_alpha = sum(px_f[(y * 128 + x) * 4 + 3] for y in range(64) for x in range(0, 58))
    check.assertGreater(left_alpha, 50.0)
    check.assertEqual(right_alpha, 0.0, "unselected linked Cube leaked into filtered beauty render")

    # 3. Excluding local `Cube` while linked `Cube [lib.blend]` remains active must reject `--objects Cube`.
    ex_col2 = bpy.data.collections.new("ExclLocal")
    sc.collection.children.link(ex_col2)
    ex_col2.objects.link(local_cube)
    sc.collection.objects.unlink(local_cube)
    bpy.context.view_layer.layer_collection.children["ExclLocal"].exclude = True
    bpy.context.view_layer.update()
    with check.assertRaisesRegex(ValueError, "excluded from active view layer"):
        probe["run"](dict(out=root / "excl_local_coll", render=False, objects=["Cube"]))

    # 4. R16: section_probe.py must resolve by name_full and reject ambiguous bare name on duplicate linked meshes.
    sec = runpy.run_path(str(WORK / "section_probe.py"))
    lib2_blend = root / "lib2.blend"
    lib2_blend.write_bytes(lib_blend.read_bytes())
    with bpy.data.libraries.load(str(lib2_blend), link=True) as (_df2, dt2):
        dt2.objects = ["Cube"]
    linked_cube2 = dt2.objects[0]
    sc.collection.objects.link(linked_cube2)
    bpy.context.view_layer.update()
    with check.assertRaisesRegex(ValueError, "Ambiguous object name"):
        sec["measure"](sec["parse"](["--object", "Cube", "--center", "0", "0", "--radii", "0.1", "0.2", "0.3", "--samples", "4"]))
    rep_sec = sec["measure"](sec["parse"](["--object", linked_cube2.name_full, "--center", "0", "0", "--radii", "0.1", "0.2", "0.3", "--samples", "4"]))
    check.assertTrue(rep_sec["ok"])

    # 5. R16: scene_probe.py --landmarks on a FIFO must fail immediately without hanging.
    fifo = root / "lm.fifo"
    os.mkfifo(fifo)
    old_argv = sys.argv[:]
    try:
        sys.argv = ["scene_probe.py", "--", "--out", str(root / "fifo_out"), "--landmarks", str(fifo)]
        with check.assertRaisesRegex(ValueError, "regular file"):
            probe["cli"]()
    finally:
        sys.argv = old_argv

    # 6. R17: protect_source() must refuse APFS case-alias overwrite of the source .blend.
    case_dir = root / "LowerCaseDir"
    case_dir.mkdir()
    alias_blend = case_dir / "SCENE-PROBE.JSON"
    bpy.ops.wm.save_as_mainfile(filepath=str(alias_blend))
    alias_orig = alias_blend.read_bytes()
    with check.assertRaisesRegex(ValueError, "source Blender file"):
        probe["run"](dict(out=root / "lowercasedir", overwrite=True, render=False))
    check.assertEqual(alias_blend.read_bytes(), alias_orig)

    # 7. R17: check_dimensions.py must fail fast on FIFO inputs with rc=2 JSON.
    dim_fifo = root / "dim.fifo"
    os.mkfifo(dim_fifo)
    p_dim = subprocess.run([sys.executable, str(DIMENSIONS), str(dim_fifo), str(dim_fifo)], capture_output=True, text=True, timeout=5)
    check.assertEqual(p_dim.returncode, 2, p_dim.stdout + p_dim.stderr)
    check.assertFalse(json.loads(p_dim.stderr)["ok"])

    # 8. R18: scene_probe.py must reject `<regular_file>/../leaked_probe_out` without collapsing `..`.
    reg_file = root / "probe_reg_file"
    reg_file.write_bytes(b"NOT_A_DIR")
    leaked_probe = root / "leaked_probe_out"
    with check.assertRaisesRegex(ValueError, "non-directory parent"):
        probe["run"](dict(out=reg_file / ".." / leaked_probe.name, render=False))
    check.assertFalse(leaked_probe.exists())

    # 9. R19 (M3 P1): scene_probe.py must reject dangling symlink outputs (direct child or sub/..).
    dang_t = root / "probe_dang_target"
    dang_l = root / "probe_dang_link"
    dang_l.symlink_to(dang_t)
    for bad_out in (dang_l / "child", dang_l / "sub" / ".." / "esc"):
        with check.assertRaisesRegex(ValueError, "dangling symlink"):
            probe["run"](dict(out=bad_out, render=False))
    check.assertFalse(dang_t.exists())

    # 10. R20 (M9 P2): scene_probe.py must reject width/height outside Blender's [4, 65536] range.
    for bad_dims in ({"width": 2, "height": 32}, {"width": 32, "height": 3}, {"width": 70000, "height": 32}):
        with check.assertRaisesRegex(ValueError, "4 and 65536"):
            probe["run"](dict(out=root / "bad_dims_out", render=False, **bad_dims))

    # 11. R22 (M4 P2): section_probe.py must NOT emit false pass=True when render-active modifier is viewport-disabled.
    sec_mod = runpy.run_path(str(Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/blender-workbench/scripts/section_probe.py"))
    bpy.ops.mesh.primitive_grid_add(x_subdivisions=8, y_subdivisions=8, size=2.0, location=(0, 0, 0))
    bowl = bpy.context.active_object
    bowl.name = "R22Bowl"
    disp = bowl.modifiers.new("HiddenDisp", "DISPLACE")
    disp.strength = -0.5
    disp.show_render = True
    disp.show_viewport = False
    sec_res = sec_mod["measure"](sec_mod["parse"](["--object", "R22Bowl", "--center", "0", "0", "--radii", "0.1", "0.5", "0.9", "--samples", "8", "--max-rise", "0.05"]))
    check.assertTrue(sec_res["render_geometry_may_differ"], sec_res)
    check.assertFalse(sec_res["pass"], sec_res)
    check.assertIn("divergent_modifiers", sec_res)

    # 12. R23 (M3 P1): SCREW, OCEAN, and scene.render.use_simplify divergence must be caught,
    #     while completely disabled SUBSURF (show_viewport=False, show_render=False) must NOT falsely fail.
    bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True)
    sc_r23 = bpy.context.scene
    # (a) Disabled SUBSURF -> identical viewport & render geometry -> pass=True, render_geometry_may_differ=False.
    bpy.ops.mesh.primitive_grid_add(x_subdivisions=4, y_subdivisions=4, size=2.0, location=(0, 0, 0))
    flat_dis = bpy.context.active_object
    flat_dis.name = "R23DisabledSubsurf"
    m_dis = flat_dis.modifiers.new("OffSub", "SUBSURF")
    m_dis.show_viewport = False
    m_dis.show_render = False
    m_dis.levels = 1
    m_dis.render_levels = 3
    r_dis = sec_mod["measure"](sec_mod["parse"](["--object", "R23DisabledSubsurf", "--center", "0", "0", "--radii", "0.1", "0.5", "0.9", "--samples", "8", "--max-rise", "0.05"]))
    check.assertFalse(r_dis["render_geometry_may_differ"], r_dis)
    check.assertTrue(r_dis["pass"], r_dis)
    rep_dis = probe["run"](dict(out=root / "r23_dis", render=False, objects=["R23DisabledSubsurf"]))
    check.assertFalse(rep_dis["objects"][0]["render_geometry_may_differ"], rep_dis)

    # (b) Active SCREW steps != render_steps -> render_geometry_may_differ=True, pass=False.
    bpy.ops.mesh.primitive_grid_add(x_subdivisions=4, y_subdivisions=4, size=2.0, location=(0, 0, 0))
    screw_obj = bpy.context.active_object
    screw_obj.name = "R23Screw"
    m_scr = screw_obj.modifiers.new("Scr", "SCREW")
    m_scr.steps = 32
    m_scr.render_steps = 3
    r_scr = sec_mod["measure"](sec_mod["parse"](["--object", "R23Screw", "--center", "0", "0", "--radii", "0.1", "0.5", "0.9", "--samples", "8", "--max-rise", "5.0"]))
    check.assertTrue(r_scr["render_geometry_may_differ"], r_scr)
    check.assertFalse(r_scr["pass"], r_scr)
    rep_scr = probe["run"](dict(out=root / "r23_scr", render=False, objects=["R23Screw"]))
    check.assertTrue(rep_scr["objects"][0]["render_geometry_may_differ"], rep_scr)

    # (c) Active SUBSURF with equal levels=render_levels=2, but use_simplify differs (vp=3 vs ren=0) -> divergent!
    bpy.ops.mesh.primitive_grid_add(x_subdivisions=4, y_subdivisions=4, size=2.0, location=(0, 0, 0))
    simp_obj = bpy.context.active_object
    simp_obj.name = "R23Simplify"
    m_simp = simp_obj.modifiers.new("Sub", "SUBSURF")
    m_simp.levels = 2
    m_simp.render_levels = 2
    sc_r23.render.use_simplify = True
    sc_r23.render.simplify_subdivision = 3
    sc_r23.render.simplify_subdivision_render = 0
    r_simp = sec_mod["measure"](sec_mod["parse"](["--object", "R23Simplify", "--center", "0", "0", "--radii", "0.1", "0.5", "0.9", "--samples", "8", "--max-rise", "0.5"]))
    check.assertTrue(r_simp["render_geometry_may_differ"], r_simp)
    check.assertFalse(r_simp["pass"], r_simp)
    rep_simp = probe["run"](dict(out=root / "r23_simp", render=False, objects=["R23Simplify"]))
    check.assertTrue(rep_simp["objects"][0]["render_geometry_may_differ"], rep_simp)
    sc_r23.render.use_simplify = False

    # 13. R24 (M4 P2): scene_probe.py must detect viewport/render data resolution divergence on META and CURVE.
    bpy.ops.object.metaball_add(type="BALL", location=(0, 0, 0))
    mb_obj = bpy.context.active_object
    mb_obj.name = "R24Meta"
    mb_obj.data.resolution = 0.8
    mb_obj.data.render_resolution = 0.2
    rep_mb = probe["run"](dict(out=root / "r24_mb", render=False, objects=["R24Meta"]))
    check.assertTrue(rep_mb["objects"][0]["render_geometry_may_differ"], rep_mb)
    check.assertIn("data_resolution_divergence", rep_mb["objects"][0])

    bpy.ops.curve.primitive_bezier_circle_add(location=(0, 0, 0))
    cv_obj = bpy.context.active_object
    cv_obj.name = "R24Curve"
    cv_obj.data.resolution_u = 2
    cv_obj.data.render_resolution_u = 16
    rep_cv = probe["run"](dict(out=root / "r24_cv", render=False, objects=["R24Curve"]))
    check.assertTrue(rep_cv["objects"][0]["render_geometry_may_differ"], rep_cv)
    cv_obj.data.render_resolution_u = 0  # 0 means use viewport resolution_u -> no divergence
    rep_cv0 = probe["run"](dict(out=root / "r24_cv0", render=False, objects=["R24Curve"]))
    check.assertFalse(rep_cv0["objects"][0]["render_geometry_may_differ"], rep_cv0)

    # 14. R25 (M2 P1): Cycles SUBSURF use_adaptive_subdivision=True (last render-active modifier) must be caught
    #     by both scene_probe.py and section_probe.py, while EEVEE or non-last modifier reports False.
    bpy.ops.mesh.primitive_cube_add(size=2.0, location=(0, 0, 0))
    adapt_obj = bpy.context.active_object
    adapt_obj.name = "R25AdaptBox"
    m_ad = adapt_obj.modifiers.new("AdaptSub", "SUBSURF")
    m_ad.levels = 0
    m_ad.render_levels = 0
    if hasattr(m_ad, "use_adaptive_subdivision"):
        m_ad.use_adaptive_subdivision = True
        sc_r23.render.engine = "CYCLES"
        rep_ad = probe["run"](dict(out=root / "r25_ad", render=False, objects=["R25AdaptBox"]))
        check.assertTrue(rep_ad["objects"][0]["render_geometry_may_differ"], rep_ad)
        sec_ad = sec_mod["measure"](sec_mod["parse"](["--object", "R25AdaptBox", "--center", "0", "0", "--radii", "0.1", "0.4", "0.8", "--samples", "8", "--max-rise", "0.05"]))
        check.assertTrue(sec_ad["render_geometry_may_differ"], sec_ad)
        check.assertFalse(sec_ad["pass"], sec_ad)
        sc_r23.render.engine = "BLENDER_EEVEE"
        rep_ad_eevee = probe["run"](dict(out=root / "r25_ad_eevee", render=False, objects=["R25AdaptBox"]))
        check.assertFalse(rep_ad_eevee["objects"][0]["render_geometry_may_differ"], rep_ad_eevee)

    # 15. R26 (M2 & M3 P1): Geometry Nodes Is Viewport (direct & nested group) and Cycles true
    #     material displacement (DISPLACEMENT & BOTH, including GN Set Material) must set
    #     render_geometry_may_differ=True and withhold section_probe pass.
    sc_r23.render.engine = "CYCLES"
    bpy.ops.mesh.primitive_grid_add(size=2.0, x_subdivisions=4, y_subdivisions=4, location=(0, 0, 0))
    gn_obj = bpy.context.active_object
    gn_obj.name = "R26GNIsViewport"
    gn_mod = gn_obj.modifiers.new("GN", "NODES")
    sub_ng = bpy.data.node_groups.new("R26SubIV", "GeometryNodeTree")
    sub_ng.interface.new_socket(name="IsVP", in_out="OUTPUT", socket_type="NodeSocketBool")
    sub_out = sub_ng.nodes.new("NodeGroupOutput")
    sub_iv = sub_ng.nodes.new("GeometryNodeIsViewport")
    sub_ng.links.new(sub_iv.outputs["Is Viewport"], sub_out.inputs["IsVP"])
    ng = bpy.data.node_groups.new("R26GNTree", "GeometryNodeTree")
    ng.interface.new_socket(name="Geometry", in_out="INPUT", socket_type="NodeSocketGeometry")
    ng.interface.new_socket(name="Geometry", in_out="OUTPUT", socket_type="NodeSocketGeometry")
    ni, no = ng.nodes.new("NodeGroupInput"), ng.nodes.new("NodeGroupOutput")
    grp = ng.nodes.new("GeometryNodeGroup")
    grp.node_tree = sub_ng
    sw = ng.nodes.new("GeometryNodeSwitch")
    sw.input_type = "GEOMETRY"
    cone = ng.nodes.new("GeometryNodeMeshCone")
    ng.links.new(grp.outputs["IsVP"], sw.inputs["Switch"])
    ng.links.new(ni.outputs["Geometry"], sw.inputs["True"])
    ng.links.new(cone.outputs["Mesh"], sw.inputs["False"])
    ng.links.new(sw.outputs["Output"], no.inputs["Geometry"])
    gn_mod.node_group = ng
    bpy.context.view_layer.update()
    rep_gn = probe["run"](dict(out=root / "r26_gn", render=False, objects=["R26GNIsViewport"]))
    check.assertTrue(rep_gn["objects"][0]["render_geometry_may_differ"], rep_gn)
    sec_gn = sec_mod["measure"](sec_mod["parse"](["--object", "R26GNIsViewport", "--center", "0", "0", "--radii", "0.1", "0.4", "0.8", "--samples", "8", "--max-rise", "0.05"]))
    check.assertTrue(sec_gn["render_geometry_may_differ"], sec_gn)
    check.assertFalse(sec_gn["pass"], sec_gn)

    bpy.ops.mesh.primitive_grid_add(size=2.0, x_subdivisions=4, y_subdivisions=4, location=(0, 0, 0))
    disp_obj = bpy.context.active_object
    disp_obj.name = "R26MatDisp"
    disp_mat = bpy.data.materials.new("R26DispMat")
    disp_mat.displacement_method = "DISPLACEMENT"
    nt_d = disp_mat.node_tree
    out_d = next(n for n in nt_d.nodes if n.type == "OUTPUT_MATERIAL")
    dn = nt_d.nodes.new("ShaderNodeDisplacement")
    nt_d.links.new(dn.outputs["Displacement"], out_d.inputs["Displacement"])
    disp_obj.data.materials.append(disp_mat)
    for method in ("DISPLACEMENT", "BOTH"):
        disp_mat.displacement_method = method
        rep_d = probe["run"](dict(out=root / f"r26_d_{method}", render=False, objects=["R26MatDisp"]))
        check.assertTrue(rep_d["objects"][0]["render_geometry_may_differ"], (method, rep_d))
        sec_d = sec_mod["measure"](sec_mod["parse"](["--object", "R26MatDisp", "--center", "0", "0", "--radii", "0.1", "0.4", "0.8", "--samples", "8", "--max-rise", "0.05"]))
        check.assertTrue(sec_d["render_geometry_may_differ"], (method, sec_d))
        check.assertFalse(sec_d["pass"], (method, sec_d))
    disp_mat.displacement_method = "BUMP"
    rep_bump = probe["run"](dict(out=root / "r26_d_bump", render=False, objects=["R26MatDisp"]))
    check.assertFalse(rep_bump["objects"][0]["render_geometry_may_differ"], rep_bump)
    disp_mat.displacement_method = "DISPLACEMENT"
    sc_r23.render.engine = "BLENDER_EEVEE"
    rep_eevee = probe["run"](dict(out=root / "r26_d_eevee", render=False, objects=["R26MatDisp"]))
    check.assertFalse(rep_eevee["objects"][0]["render_geometry_may_differ"], rep_eevee)

    # 16. R27 (MOD-2/3/4):
    # (a) Non-MESH CURVE with GN FillCurve + SetMaterial(DISPLACEMENT) -> render_geometry_may_differ=True.
    sc_r23.render.engine = "CYCLES"
    bpy.ops.curve.primitive_bezier_circle_add(radius=1.0, location=(0, 0, 0))
    cv_disp = bpy.context.active_object; cv_disp.name = "R27CurveDisp"
    mod_cd = cv_disp.modifiers.new("GN", "NODES")
    ng_cd = bpy.data.node_groups.new("R27CurveNG", "GeometryNodeTree")
    ng_cd.interface.new_socket("Geometry", in_out="INPUT", socket_type="NodeSocketGeometry")
    ng_cd.interface.new_socket("Geometry", in_out="OUTPUT", socket_type="NodeSocketGeometry")
    ni_c, no_c = ng_cd.nodes.new("NodeGroupInput"), ng_cd.nodes.new("NodeGroupOutput")
    fc_c = ng_cd.nodes.new("GeometryNodeFillCurve")
    sm_c = ng_cd.nodes.new("GeometryNodeSetMaterial"); sm_c.inputs["Material"].default_value = disp_mat
    ng_cd.links.new(ni_c.outputs[0], fc_c.inputs["Curve"])
    ng_cd.links.new(fc_c.outputs["Mesh"], sm_c.inputs["Geometry"])
    ng_cd.links.new(sm_c.outputs[0], no_c.inputs[0])
    mod_cd.node_group = ng_cd
    rep_cd = probe["run"](dict(out=root / "r27_cd", render=False, objects=["R27CurveDisp"]))
    check.assertTrue(rep_cd["objects"][0]["render_geometry_may_differ"], rep_cd)
    check.assertIn("R26DispMat", rep_cd["objects"][0].get("displacement_materials", []))

    # (b) OBJECT-linked non-displaced material overriding DATA-linked displaced material -> False & pass=True.
    bpy.ops.mesh.primitive_grid_add(size=2.0, x_subdivisions=4, y_subdivisions=4, location=(0, 0, 0))
    ov_obj = bpy.context.active_object; ov_obj.name = "R27ObjOverride"
    plain_m = bpy.data.materials.new("R27Plain")
    ov_obj.data.materials.append(disp_mat)
    ov_obj.material_slots[0].link = "OBJECT"
    ov_obj.material_slots[0].material = plain_m
    rep_ov = probe["run"](dict(out=root / "r27_ov", render=False, objects=["R27ObjOverride"]))
    check.assertFalse(rep_ov["objects"][0]["render_geometry_may_differ"], rep_ov)
    sec_ov = sec_mod["measure"](sec_mod["parse"](["--object", "R27ObjOverride", "--center", "0", "0", "--radii", "0.1", "0.4", "0.8", "--samples", "8", "--max-rise", "0.05"]))
    check.assertFalse(sec_ov["render_geometry_may_differ"], sec_ov)
    check.assertTrue(sec_ov["pass"], sec_ov)

    # (c) Muted outgoing link from GeometryNodeIsViewport -> False & pass=True.
    bpy.ops.mesh.primitive_grid_add(size=2.0, x_subdivisions=4, y_subdivisions=4, location=(0, 0, 0))
    ml_obj = bpy.context.active_object; ml_obj.name = "R27MutedLink"
    ml_mod = ml_obj.modifiers.new("GN", "NODES")
    ml_ng = bpy.data.node_groups.new("R27MutedNG", "GeometryNodeTree")
    ml_ng.interface.new_socket("Geometry", in_out="INPUT", socket_type="NodeSocketGeometry")
    ml_ng.interface.new_socket("Geometry", in_out="OUTPUT", socket_type="NodeSocketGeometry")
    ni_m, no_m = ml_ng.nodes.new("NodeGroupInput"), ml_ng.nodes.new("NodeGroupOutput")
    iv_m = ml_ng.nodes.new("GeometryNodeIsViewport")
    sw_m = ml_ng.nodes.new("GeometryNodeSwitch"); sw_m.input_type = "GEOMETRY"
    lk_m = ml_ng.links.new(iv_m.outputs[0], sw_m.inputs["Switch"]); lk_m.is_muted = True
    ml_ng.links.new(ni_m.outputs[0], sw_m.inputs["True"])
    ml_ng.links.new(ni_m.outputs[0], sw_m.inputs["False"])
    ml_ng.links.new(sw_m.outputs[0], no_m.inputs[0])
    ml_mod.node_group = ml_ng
    rep_ml = probe["run"](dict(out=root / "r27_ml", render=False, objects=["R27MutedLink"]))
    check.assertFalse(rep_ml["objects"][0]["render_geometry_may_differ"], rep_ml)
    sec_ml = sec_mod["measure"](sec_mod["parse"](["--object", "R27MutedLink", "--center", "0", "0", "--radii", "0.1", "0.4", "0.8", "--samples", "8", "--max-rise", "0.05"]))
    check.assertFalse(sec_ml["render_geometry_may_differ"], sec_ml)
    check.assertTrue(sec_ml["pass"], sec_ml)

    print("PROBE_OK")


if __name__ == "__main__":
    if "bpy" in sys.modules:
        _in_blender(Path(sys.argv[sys.argv.index("--") + 1]))
    else:
        unittest.main()
