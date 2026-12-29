#!/usr/bin/env python3
"""Headless SketchUp-export/scene importer and renderer for macOS Blender (Metal Cycles)."""

from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

DEFAULT_BLENDER = "/Applications/Blender.app/Contents/MacOS/Blender"
IMPORT_HANDLERS = {
    ".obj": "obj",
    ".glb": "gltf",
    ".gltf": "gltf",
    ".fbx": "fbx",
    ".usd": "usd",
    ".usdz": "usd",
    ".usda": "usd",
    ".usdc": "usd",
}


def find_blender() -> str:
    """Locate Blender binary via BLENDER_BIN, PATH, or standard macOS app bundle."""
    env_bin = os.environ.get("BLENDER_BIN")
    if env_bin and Path(env_bin).is_file():
        return env_bin
    on_path = shutil.which("blender")
    if on_path:
        return on_path
    if Path(DEFAULT_BLENDER).is_file():
        return DEFAULT_BLENDER
    raise FileNotFoundError(f"Blender binary not found on PATH or at {DEFAULT_BLENDER}")


def srgb_to_linear(c: float) -> float:
    """Convert single sRGB channel [0, 1] to linear light."""
    return ((c + 0.055) / 1.055) ** 2.4 if c > 0.04045 else c / 12.92


def parse_vec3(raw: str) -> tuple[float, float, float]:
    """Parse 'x,y,z' meter coordinates into a 3-float tuple."""
    parts = [float(p.strip()) for p in raw.split(",")]
    if len(parts) != 3:
        raise ValueError(f"Expected 'x,y,z' vector, got {raw!r}")
    return (parts[0], parts[1], parts[2])


def parse_args(argv: list[str]) -> argparse.Namespace:
    ap = argparse.ArgumentParser(description="Import 3D export (.obj/.glb/.fbx/.usd/.blend) into macOS Blender and render.")
    ap.add_argument("input", nargs="?", type=Path, help="Input .obj/.glb/.gltf/.fbx/.usd/.usdz/.blend file")
    ap.add_argument("-o", "--output", type=Path, help="Render output PNG path")
    ap.add_argument("--save-blend", type=Path, help="Save configured Blender scene to .blend")
    ap.add_argument("--allow-in-place", action="store_true", help="Allow --save-blend to update the same .blend input or Live project")
    ap.add_argument("--cameras", type=Path, help="Optional SketchUp cameras JSON (auto-detected for .obj)")
    ap.add_argument("--lights", type=Path, help="Optional SketchUp LT lights JSON (auto-detected for .obj)")
    ap.add_argument("--sun", type=Path, help="Optional SketchUp sun/shadow JSON (auto-detected for .obj)")
    ap.add_argument("--camera", default="auto", help="Camera name, 'auto' (first scene cam or birdseye), or 'birdseye'")
    ap.add_argument("--eye", help="Custom camera eye position in meters 'x,y,z'")
    ap.add_argument("--target", help="Custom camera target position in meters 'x,y,z'")
    ap.add_argument("--fov", type=float, default=38.0, help="Vertical FOV in degrees for custom camera (default: 38)")
    ap.add_argument("--engine", default="CYCLES", choices=("CYCLES", "BLENDER_EEVEE"))
    ap.add_argument("--samples", type=int, default=64, help="Render samples (default: 64)")
    ap.add_argument("--width", type=int, default=1600, help="Output width in pixels (default: 1600)")
    ap.add_argument("--height", type=int, help="Output height in pixels (default: derived from camera aspect or 16:9)")
    ap.add_argument("--sun-elevation", type=float, help="Physical sky sun elevation in degrees (default: JSON or 35)")
    ap.add_argument("--sun-rotation", type=float, help="Physical sky sun azimuth/rotation in degrees (default: JSON or 35)")
    ap.add_argument("--sky-strength", type=float, default=0.18, help="Sky world background strength (default: 0.18)")
    ap.add_argument("--exposure", type=float, default=0.0, help="Color management exposure")
    ap.add_argument("--no-sky", action="store_true", help="Skip adding physical sky (keep flat ambient or .blend world)")
    ap.add_argument("--info", action="store_true", help="Print scene summary JSON and exit without rendering")
    ap.add_argument("--self-test", action="store_true", help="Run built-in unit self-checks and exit")
    return ap.parse_args(argv)


def _load_sun_angles(sun_path: Path) -> tuple[float, float] | None:
    """Return (elevation_deg, azimuth_deg) from a SketchUp _sun.json if daytime sun is available."""
    try:
        data = json.loads(sun_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None
    elev = data.get("sun_elevation_deg")
    az = data.get("sun_azimuth_deg")
    if isinstance(elev, (int, float)) and isinstance(az, (int, float)) and elev > 0.5:
        return (float(elev), float(az))
    return None


def _self_test() -> None:
    assert abs(srgb_to_linear(0.0)) < 1e-9
    assert abs(srgb_to_linear(1.0) - 1.0) < 1e-6
    assert 0.21 < srgb_to_linear(0.5) < 0.22
    assert parse_vec3("1, -2.5, 3") == (1.0, -2.5, 3.0)
    ns = parse_args(["model.obj", "-o", "out.png", "--samples", "32", "--engine", "BLENDER_EEVEE", "--eye", "1,2,3", "--target", "4,5,6"])
    assert ns.input == Path("model.obj") and ns.output == Path("out.png") and ns.samples == 32
    assert ns.engine == "BLENDER_EEVEE" and parse_vec3(ns.eye) == (1.0, 2.0, 3.0)
    with tempfile.TemporaryDirectory() as td:
        sp = Path(td) / "demo_sun.json"
        sp.write_text(json.dumps({"sun_elevation_deg": 42.5, "sun_azimuth_deg": 135.0}), encoding="utf-8")
        assert _load_sun_angles(sp) == (42.5, 135.0)
        sp.write_text(json.dumps({"sun_elevation_deg": -5.0, "sun_azimuth_deg": 180.0}), encoding="utf-8")
        assert _load_sun_angles(sp) is None
    print("SELF_TEST_OK")


def _same_file(a: Path, b: Path) -> bool:
    if a.resolve() == b.resolve():
        return True
    return a.exists() and b.exists() and a.samefile(b)


def _check_metadata_files(args):
    # Only automatically discovered OBJ sidecars are optional.
    for key in ("cameras", "lights", "sun"):
        path = getattr(args, key)
        if path is not None and not path.is_file():
            raise FileNotFoundError(f"--{key} requires a regular file: {path}")


def _check_outputs(args, src, live_project):
    if args.info and (args.save_blend or args.output):
        raise ValueError("--info is read-only. Request file outputs separately.")
    if args.allow_in_place and not args.save_blend:
        raise ValueError("--allow-in-place requires --save-blend")
    if args.width <= 0 or (args.height is not None and args.height <= 0):
        raise ValueError("Render dimensions must be positive")
    if args.output and args.save_blend and _same_file(args.output, args.save_blend):
        raise ValueError("Render and scene outputs must be separate files")
    for dest, suffix in [(args.output, ".png"), (args.save_blend, ".blend")]:
        if not dest:
            continue
        if dest.suffix.lower() != suffix or dest.resolve().suffix.lower() != suffix:
            raise ValueError(f"Expected a {suffix} output path: {dest}")
        if dest.exists() and not dest.is_file():
            raise ValueError(f"Output is not a regular file: {dest}")
        for original in (src, live_project, args.cameras, args.lights, args.sun):
            if not original or not _same_file(original, dest):
                continue
            # An explicit update applies only to the named .blend itself,
            # never a different file referring to it through a hard link.
            if (args.allow_in_place and suffix == ".blend" and original in (src, live_project)
                    and original.suffix.lower() == ".blend" and original.resolve() == dest.resolve()):
                continue
            raise ValueError(f"Output conflicts with input {original}. Use --allow-in-place only for a .blend update.")


def _render_png(bpy, sc, path: Path):
    path = path.resolve()
    path.parent.mkdir(parents=True, exist_ok=True)
    sc.render.image_settings.file_format = "PNG"
    expected = (sc.render.resolution_x, sc.render.resolution_y)
    with tempfile.TemporaryDirectory(dir=path.parent) as temp:
        staged = Path(temp) / "render.png"
        sc.render.filepath = str(staged)
        try:
            _require_finished(bpy.ops.render.render(write_still=True), f"render {path}")
            with staged.open("rb") as stream:
                header = stream.read(24)
            if len(header) != 24 or not header.startswith(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"):
                raise RuntimeError(f"Invalid PNG output for {path}")
            actual = struct.unpack(">II", header[16:24])
            if actual != expected:
                raise RuntimeError(f"Rendered PNG dimensions {actual} differ from requested {expected}")
            staged.replace(path)
            return list(actual)
        finally:
            sc.render.filepath = str(path)


def _run_in_blender(args: argparse.Namespace, raw_argv: list[str], *, live=False, replace_scene=False) -> dict:
    import bpy
    from mathutils import Matrix, Vector

    src = args.input.resolve() if args.input else None
    if src is not None and not src.is_file():
        raise FileNotFoundError(f"Input file not found: {src}")
    _check_metadata_files(args)
    active = Path(bpy.data.filepath) if live and bpy.data.filepath else None
    _check_outputs(args, src, active)
    if bool(args.eye) != bool(args.target):
        raise ValueError("Specify both --eye and --target together")
    if src is not None and not live and not args.info and not args.output and not args.save_blend:
        raise ValueError("Specify at least one of --output, --save-blend, or --info")

    ext = src.suffix.lower() if src else ""
    is_blend = ext == ".blend"
    if live and src and args.info:
        # Inspect external files in their own process, without touching the artist's session.
        proc = subprocess.run(_blender_command(bpy.app.binary_path, [str(src), "--info"]),
                              capture_output=True, text=True)
        if proc.returncode:
            raise RuntimeError(f"Blender inspection failed: {proc.stderr[-1200:]}")
        for line in proc.stdout.splitlines():
            if line.startswith("BLENDER_OK: "):
                return json.loads(line.removeprefix("BLENDER_OK: "))
        raise RuntimeError("Blender inspection returned no scene summary")
    if is_blend:
        if live and not replace_scene:
            raise ValueError("Opening a .blend replaces the session; use replace_scene=True to open it")
        _require_finished(bpy.ops.wm.open_mainfile(filepath=str(src)), f"open {src}")
    elif src is not None:
        kind = IMPORT_HANDLERS.get(ext)
        if not kind:
            raise ValueError(f"Unsupported format {ext!r}; use .blend or {sorted(IMPORT_HANDLERS)}")
        if not live or replace_scene:
            _start_empty_file(bpy)
        existing_materials = set(bpy.data.materials)
        if kind == "obj":
            status = bpy.ops.wm.obj_import(filepath=str(src))
        elif kind == "gltf":
            status = bpy.ops.import_scene.gltf(filepath=str(src))
        elif kind == "fbx":
            status = bpy.ops.import_scene.fbx(filepath=str(src))
        elif kind == "usd":
            status = bpy.ops.wm.usd_import(filepath=str(src))
        _require_finished(status, f"import {src}")

    sc = bpy.context.scene
    bounds = _scene_bounds(sc, Vector)
    if args.info:
        return _scene_summary(bpy, sc, src, args, bounds)
    if ext == ".obj":
        _tune_obj_materials(set(bpy.data.materials) - existing_materials)

    cams_path = args.cameras or (src.with_name(f"{src.stem}_cameras.json") if (src and ext == ".obj") else None)
    lights_path = args.lights or (src.with_name(f"{src.stem}_lights.json") if (src and ext == ".obj") else None)
    sun_path = args.sun or (src.with_name(f"{src.stem}_sun.json") if (src and ext == ".obj") else None)

    flags = {opt.partition("=")[0] for opt in raw_argv if opt.startswith("--")}
    sky_flags = {"--sky-strength", "--sun-elevation", "--sun-rotation", "--sun"}
    angles = _load_sun_angles(sun_path) if sun_path and sun_path.is_file() and not args.no_sky else None
    fallback_elev, fallback_rot = angles or (35.0, 35.0)
    elevation = args.sun_elevation if args.sun_elevation is not None else fallback_elev
    rotation = args.sun_rotation if args.sun_rotation is not None else fallback_rot

    imported = []
    if cams_path and cams_path.is_file():
        imported = _load_cameras(bpy, sc, cams_path, Matrix, Vector)
    if lights_path and lights_path.is_file():
        _load_lights(bpy, sc, lights_path)

    # A plain append keeps the artist's settings. Explicit sun options also
    # work here without switching cameras or changing render preferences.
    if live and not replace_scene and flags <= {"--save-blend", "--allow-in-place", "--cameras", "--lights", "--no-sky"} | sky_flags:
        if not args.no_sky and flags & sky_flags:
            _setup_sky_world(bpy, sc, elevation, rotation, args.sky_strength)
        if args.save_blend:
            _save_scene(bpy, args.save_blend)
        return _scene_summary(bpy, sc, src, args, bounds)

    bounds_min, bounds_max = bounds
    if args.eye and args.target:
        aspect = _set_custom_camera(bpy, sc, parse_vec3(args.eye), parse_vec3(args.target), args.fov, Matrix, Vector)
    else:
        aspect = _select_camera(sc, args.camera, imported)
    need_bird = not args.eye and (args.camera.strip().lower() == "birdseye" or sc.camera is None)
    preserve_world = is_blend or (live and not replace_scene and sc.world is not None)
    if not args.no_sky and (not preserve_world or angles or flags & sky_flags):
        _setup_sky_world(bpy, sc, elevation, rotation, args.sky_strength)
    elif not preserve_world and sc.world is None:
        w = bpy.data.worlds.new("World")
        if w.node_tree is None:
            w.use_nodes = True
        # The default node name follows the user's Blender interface language.
        background = next(n for n in w.node_tree.nodes if n.bl_idname == "ShaderNodeBackground")
        background.inputs["Strength"].default_value = 0.3
        sc.world = w

    device_used = _configure_render(bpy, sc, args.engine, args.samples, args.width, args.height, aspect, args.exposure)

    if need_bird:
        _ensure_birdseye_camera(bpy, sc, bounds_min, bounds_max, Matrix, Vector)
    _apply_camera_clipping(sc, bounds_min, bounds_max, Vector)
    if args.save_blend:
        _save_scene(bpy, args.save_blend)

    rendered_size = _render_png(bpy, sc, args.output) if args.output else None
    return _scene_summary(bpy, sc, src, args, bounds, device_used, rendered_size)


def _start_empty_file(bpy):
    # File > New with the factory startup data, but keep the loaded preferences.
    # read_factory_settings would also reset preferences and reload every add-on,
    # which in a Live session disables the MCP add-on that is running this code.
    _require_finished(bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True), "start an empty file")


def _require_finished(status, operation):
    if "FINISHED" not in status:
        raise RuntimeError(f"Failed to {operation}: {status}")


def _save_scene(bpy, path):
    path = path.resolve()
    path.parent.mkdir(parents=True, exist_ok=True)
    _require_finished(bpy.ops.wm.save_as_mainfile(filepath=str(path)), f"save {path}")


def _scene_summary(bpy, sc, src, args, bounds, device=None, rendered_size=None):
    bounds_min, bounds_max = bounds
    cycles = sc.render.engine == "CYCLES"
    summary = {
        "input": str(src) if src else "(live scene)",
        "objects": len(sc.objects),
        "meshes": sum(1 for o in sc.objects if o.type == "MESH"),
        "materials": len(bpy.data.materials),
        "cameras": [o.name for o in sc.objects if o.type == "CAMERA"],
        "active_camera": sc.camera.name if sc.camera else None,
        "bounds_m": {
            "min": [round(v, 2) for v in bounds_min] if bounds_min else None,
            "max": [round(v, 2) for v in bounds_max] if bounds_max else None,
        },
        "engine": sc.render.engine,
        "device": device or (sc.cycles.device if cycles else None),
        "samples": sc.cycles.samples if cycles else None,
        "resolution": rendered_size or [n * sc.render.resolution_percentage // 100
                                       for n in (sc.render.resolution_x, sc.render.resolution_y)],
        "blend": str(args.save_blend.resolve()) if args.save_blend else None,
        "output": str(args.output.resolve()) if (not args.info and args.output) else None,
    }
    print("BLENDER_OK:", json.dumps(summary, ensure_ascii=False))
    return summary


def _tune_obj_materials(materials) -> None:
    """Fix SketchUp OBJ sRGB Kd colors, default 1.0 roughness, and architectural glass/water."""
    for m in materials:
        nt = getattr(m, "node_tree", None)
        if not nt:
            continue
        bsdf = next((n for n in nt.nodes if n.type == "BSDF_PRINCIPLED"), None)
        if bsdf is None:
            continue
        bc = bsdf.inputs.get("Base Color")
        if bc and not bc.is_linked:
            r, g, b = bc.default_value[:3]
            bc.default_value = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b), 1.0)
        alpha = bsdf.inputs["Alpha"].default_value if "Alpha" in bsdf.inputs else 1.0
        rough = bsdf.inputs.get("Roughness")
        if alpha < 0.99:
            if rough:
                rough.default_value = 0.06
            if "Thin Wall" in bsdf.inputs:
                bsdf.inputs["Thin Wall"].default_value = True
        elif rough and not rough.is_linked and abs(rough.default_value - 1.0) < 1e-4:
            rough.default_value = 0.72


def _look_at(obj, eye, target, up, Matrix, Vector) -> None:
    f = (target - eye).normalized()
    r = f.cross(up)
    if r.length < 1e-6:
        r = f.cross(Vector((0.0, 1.0, 0.0)))
    r.normalize()
    u = r.cross(f)
    obj.matrix_world = Matrix((
        (r.x, u.x, -f.x, eye.x),
        (r.y, u.y, -f.y, eye.y),
        (r.z, u.z, -f.z, eye.z),
        (0.0, 0.0, 0.0, 1.0),
    ))


def _load_cameras(bpy, sc, cams_path: Path, Matrix, Vector):
    cameras = json.loads(cams_path.read_text(encoding="utf-8"))
    imported = []
    for c in cameras:
        name = c["name"]
        data = bpy.data.cameras.new(name)
        data.sensor_fit = "VERTICAL"
        if c.get("perspective", True) and c.get("fov"):
            data.angle_y = math.radians(c["fov"])
        else:
            data.type = "ORTHO"
            data.ortho_scale = (c.get("height_mm") or 10000.0) / 1000.0
        cam = bpy.data.objects.new(name, data)
        cam["_su_aspect"] = c.get("aspect") or 1.7778
        sc.collection.objects.link(cam)
        _look_at(
            cam,
            Vector(c["eye"]) / 1000.0,
            Vector(c["target"]) / 1000.0,
            Vector(c.get("up") or (0.0, 0.0, 1.0)),
            Matrix,
            Vector,
        )
        imported.append((name, cam))
    return imported


def _load_lights(bpy, sc, lights_path: Path) -> None:
    lights = json.loads(lights_path.read_text(encoding="utf-8"))
    if not lights:
        return
    coll = bpy.data.collections.get("LT lights") or bpy.data.collections.new("LT lights")
    if coll.name not in sc.collection.children:
        sc.collection.children.link(coll)
    for i, lt in enumerate(lights):
        d = bpy.data.lights.new(f"{lt['tag']} {i + 1}", "AREA")
        d.shape = "RECTANGLE"
        d.size = max(lt["plan_size"][0] / 1000.0, 0.05)
        d.size_y = max(lt["plan_size"][1] / 1000.0, 0.05)
        d.energy = 20.0
        d.color = (1.0, 0.93, 0.84)
        ob = bpy.data.objects.new(d.name, d)
        ob.location = (lt["center"][0] / 1000.0, lt["center"][1] / 1000.0, lt["bottom"] / 1000.0 - 0.005)
        ob.rotation_euler = (0.0, 0.0, math.radians(lt.get("yaw", 0.0)))
        if hasattr(ob, "visible_camera"):
            ob.visible_camera = False
        coll.objects.link(ob)


def _scene_bounds(sc, Vector):
    xs, ys, zs = [], [], []
    for o in sc.objects:
        if o.type != "MESH":
            continue
        for c in o.bound_box:
            p = o.matrix_world @ Vector(c)
            xs.append(p.x)
            ys.append(p.y)
            zs.append(p.z)
    if not xs:
        return None, None
    return Vector((min(xs), min(ys), min(zs))), Vector((max(xs), max(ys), max(zs)))


def _bounds_corners(bmin, bmax, Vector):
    return (Vector((x, y, z)) for x in (bmin.x, bmax.x)
            for y in (bmin.y, bmax.y) for z in (bmin.z, bmax.z))


def _ensure_birdseye_camera(bpy, sc, bmin, bmax, Matrix, Vector) -> None:
    if bmin is None:
        raise ValueError("Bird's-eye framing requires mesh bounds")
    center = (bmin + bmax) * 0.5
    data = bpy.data.cameras.new("Auto_Birdseye")
    data.sensor_fit = "VERTICAL"
    data.angle_y = math.radians(38.0)
    cam = bpy.data.objects.new("Auto_Birdseye", data)
    sc.collection.objects.link(cam)
    direction = Vector((-1.0, -1.1, 0.72)).normalized()
    _look_at(cam, direction, Vector((0, 0, 0)), Vector((0, 0, 1)), Matrix, Vector)
    # Use Blender's actual view frame including pixel aspect and sensor fit.
    # A corner at camera-local z needs an extra z units of camera distance.
    frame = data.view_frame(scene=sc)
    tx = max(abs(v.x / v.z) for v in frame) * 0.9
    ty = max(abs(v.y / v.z) for v in frame) * 0.9
    basis = cam.matrix_world.to_3x3().transposed()
    corners = (basis @ (corner - center) for corner in _bounds_corners(bmin, bmax, Vector))
    dist = max(p.z + max(abs(p.x) / tx, abs(p.y) / ty, 0.1) for p in corners)
    _look_at(cam, center + direction * dist, center, Vector((0.0, 0.0, 1.0)), Matrix, Vector)
    sc.camera = cam
    cam["_su_aspect"] = sc.render.resolution_x / sc.render.resolution_y
    data.clip_end = max(data.clip_end, dist + (bmax - bmin).length + 1.0)


def _set_custom_camera(bpy, sc, eye_xyz, target_xyz, fov_deg: float, Matrix, Vector) -> float:
    data = bpy.data.cameras.new("Custom_Camera")
    cam = bpy.data.objects.new("Custom_Camera", data)
    sc.collection.objects.link(cam)
    cam.data.type = "PERSP"
    cam.data.sensor_fit = "VERTICAL"
    cam.data.angle_y = math.radians(fov_deg)
    _look_at(cam, Vector(eye_xyz), Vector(target_xyz), Vector((0.0, 0.0, 1.0)), Matrix, Vector)
    sc.camera = cam
    return 16.0 / 9.0


def _select_camera(sc, requested: str, imported):
    cams = [o for o in sc.objects if o.type == "CAMERA"]
    req = requested.strip()
    if req.lower() == "birdseye":
        return None
    if req.lower() == "auto":
        target = imported[0][1] if imported else (sc.camera or next(iter(cams), None))
    else:
        # Match the original incoming names before Blender's unique names.
        # An old camera called "A" must not steal an incoming "A.001".
        target = None
        for candidates in (imported, [(c.name, c) for c in cams]):
            matches = [cam for name, cam in candidates if name == req]
            if not matches:
                matches = [cam for name, cam in candidates if name.casefold() == req.casefold()]
            if len(matches) > 1:
                raise ValueError(f"Ambiguous camera {req!r}: {[c.name for c in matches]}")
            if matches:
                target = matches[0]
                break
        if target is None:
            raise ValueError(f"Camera {requested!r} not found. Available: {[c.name for c in cams]}")
    if target is None:
        return None
    sc.camera = target
    return target.get("_su_aspect")


def _apply_camera_clipping(sc, bmin, bmax, Vector) -> None:
    cam = sc.camera
    if not cam or not cam.data:
        return
    diag = (bmax - bmin).length if bmin is not None else 100.0
    far = max(cam.data.clip_end, 1000.0, diag * 10.0)
    if bmin is not None:
        # Orthographic and perspective cameras both look down local -Z.
        eye = cam.matrix_world.translation
        forward = -cam.matrix_world.to_3x3().col[2].normalized()
        depth = max((corner - eye).dot(forward) for corner in _bounds_corners(bmin, bmax, Vector))
        far = max(far, depth * 1.01)
    cam.data.clip_start = max(0.05, min(0.5, diag * 0.0005))
    cam.data.clip_end = far


def _setup_sky_world(bpy, sc, elev_deg: float, rot_deg: float, strength: float) -> None:
    previous = sc.world
    w = bpy.data.worlds.new("SkyWorld")
    if w.node_tree is None:
        w.use_nodes = True
    nt = w.node_tree
    nt.nodes.clear()
    out = nt.nodes.new("ShaderNodeOutputWorld")
    bg_sky = nt.nodes.new("ShaderNodeBackground")
    sky = nt.nodes.new("ShaderNodeTexSky")
    for st in ("SINGLE_SCATTERING", "MULTIPLE_SCATTERING", "NISHITA"):
        try:
            sky.sky_type = st
            break
        except TypeError:
            continue
    sky.sun_disc = True
    sky.sun_elevation = math.radians(elev_deg)
    sky.sun_rotation = math.radians(rot_deg)
    bg_sky.inputs["Strength"].default_value = strength
    nt.links.new(sky.outputs["Color"], bg_sky.inputs["Color"])

    # Physical sky returns black below the horizon; fill downward rays for clean bird's-eye views.
    bg_gnd = nt.nodes.new("ShaderNodeBackground")
    bg_gnd.inputs["Color"].default_value = (0.55, 0.56, 0.58, 1.0)
    bg_gnd.inputs["Strength"].default_value = max(0.15, min(0.8, strength * 3.0))
    geom = nt.nodes.new("ShaderNodeNewGeometry")
    sep = nt.nodes.new("ShaderNodeSeparateXYZ")
    cmp = nt.nodes.new("ShaderNodeMath")
    cmp.operation = "LESS_THAN"
    cmp.inputs[1].default_value = 0.0
    mix = nt.nodes.new("ShaderNodeMixShader")
    nt.links.new(geom.outputs["Incoming"], sep.inputs["Vector"])
    nt.links.new(sep.outputs["Z"], cmp.inputs[0])
    nt.links.new(cmp.outputs["Value"], mix.inputs["Fac"])
    nt.links.new(bg_gnd.outputs["Background"], mix.inputs[1])
    nt.links.new(bg_sky.outputs["Background"], mix.inputs[2])
    nt.links.new(mix.outputs["Shader"], out.inputs["Surface"])
    # Preserve the artist's original world and its node tree across save/reopen.
    if previous and previous.users <= 1 and not previous.library:
        previous.use_fake_user = True
    sc.world = w


def _configure_render(bpy, sc, engine: str, samples: int, width: int, height: int | None, aspect, exposure: float) -> str:
    sc.render.engine = engine
    device_used = "CPU"
    if engine == "CYCLES":
        sc.cycles.samples = samples
        sc.cycles.use_adaptive_sampling = True
        sc.cycles.adaptive_threshold = 0.02 if samples >= 64 else 0.05
        sc.cycles.use_denoising = True
        try:
            prefs = bpy.context.preferences.addons["cycles"].preferences
            prefs.compute_device_type = "METAL"
            prefs.refresh_devices()
            metal_devs = [d for d in prefs.devices if d.type == "METAL"]
            for d in prefs.devices:
                d.use = d.type == "METAL"
            if metal_devs:
                sc.cycles.device = "GPU"
                device_used = f"METAL:{metal_devs[0].name}"
        except Exception:
            sc.cycles.device = "CPU"
    elif engine == "BLENDER_EEVEE" and hasattr(sc.eevee, "use_raytracing"):
        sc.eevee.use_raytracing = True
    for vt in ("AgX", "Filmic"):
        try:
            sc.view_settings.view_transform = vt
            break
        except TypeError:
            continue
    sc.view_settings.exposure = exposure
    requested_height = height if height is not None else round(width / (aspect or 16 / 9))
    sc.render.resolution_percentage = 100
    sc.render.use_border = False
    sc.render.resolution_x = width
    sc.render.resolution_y = requested_height
    if (sc.render.resolution_x, sc.render.resolution_y) != (width, requested_height):
        raise ValueError(f"Blender cannot represent the requested {width} × {requested_height} resolution")
    return device_used


def run(input_path: str | Path | None = None, *, replace_scene=False, **kwargs) -> dict:
    """In-Blender entry point (for live blender-mcp execute_blender_code calls)."""
    ns = parse_args([])
    ns.input = Path(input_path) if input_path else None
    for path_key in ("output", "save_blend", "cameras", "lights", "sun"):
        if kwargs.get(path_key) is not None:
            kwargs[path_key] = Path(kwargs[path_key])
    raw_argv = []
    for k, v in kwargs.items():
        if not hasattr(ns, k):
            raise ValueError(f"Unknown option {k!r}")
        setattr(ns, k, v)
        raw_argv.append(f"--{k.replace('_', '-')}")
    return _run_in_blender(ns, raw_argv, live=True, replace_scene=replace_scene)


def _blender_command(binary, argv):
    return [binary, "-b", "--factory-startup", "--disable-autoexec", "--python-exit-code", "1", "--python", str(Path(__file__).resolve()), "--", *argv]


def main() -> None:
    if "bpy" not in sys.modules:
        args = parse_args(sys.argv[1:])
        if args.self_test:
            _self_test()
            return
        if args.input is None:
            raise SystemExit("error: input file is required when running from CLI")
        try:
            _check_metadata_files(args)
        except FileNotFoundError as exc:
            raise SystemExit(f"error: {exc}") from exc
        blender = find_blender()
        proc = subprocess.run(_blender_command(blender, sys.argv[1:]))
        sys.exit(proc.returncode)
    else:
        if "--" not in sys.argv:
            raise SystemExit("Pass render arguments after --, for example -- model.obj --info")
        argv = sys.argv[sys.argv.index("--") + 1 :]
        args = parse_args(argv)
        if args.self_test:
            _self_test()
            return
        _run_in_blender(args, argv)


if __name__ == "__main__":
    main()
