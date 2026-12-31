#!/usr/bin/env python3
"""Headless SketchUp-export/scene importer and renderer for Blender (Windows OptiX/CUDA Cycles & macOS Metal Cycles)."""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unicodedata
from contextlib import ExitStack
from pathlib import Path

DEFAULT_BLENDER = "/Applications/Blender.app/Contents/MacOS/Blender"
EEVEE_ENGINES = ("BLENDER_EEVEE", "BLENDER_EEVEE_NEXT")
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


def _blender_dir_version_key(path: Path) -> tuple[tuple[int, ...], str]:
    """Sort Windows 'Blender <ver>' install folders newest-first."""
    nums = tuple(int(m) for m in re.findall(r"\d+", path.parent.name))
    return (nums, path.parent.name.lower())


def _windows_blender_candidates() -> list[Path]:
    """Return standard Windows Blender installation candidates in priority order."""
    candidates: list[Path] = []
    roots: list[Path] = []
    for var in ("ProgramFiles", "ProgramW6432", "PROGRAMFILES"):
        val = os.environ.get(var)
        if val:
            root = Path(val) / "Blender Foundation"
            if root not in roots:
                roots.append(root)
    if not roots:
        roots.append(Path(r"C:\Program Files\Blender Foundation"))
    local_app = os.environ.get("LOCALAPPDATA")
    if local_app:
        roots.append(Path(local_app) / "Programs" / "Blender Foundation")
    for bf_root in roots:
        if bf_root.is_dir():
            found = [p for p in bf_root.glob("Blender */blender.exe") if p.is_file()]
            found.sort(key=_blender_dir_version_key, reverse=True)
            candidates.extend(found)
            direct = bf_root / "blender.exe"
            if direct.is_file():
                candidates.append(direct)
    return candidates


def _preferred_cycles_backends(platform_name: str | None = None) -> tuple[str, ...]:
    """Return Cycles GPU compute backends in platform preference order."""
    plat = sys.platform if platform_name is None else platform_name
    if plat == "darwin":
        return ("METAL",)
    if plat == "win32":
        return ("OPTIX", "CUDA")
    return ("OPTIX", "CUDA", "HIP", "ONEAPI")


def find_blender() -> str:
    """Locate Blender binary via BLENDER_BIN/BLENDER_EXE, PATH, or platform-standard locations."""
    for env_key in ("BLENDER_BIN", "BLENDER_EXE"):
        env_bin = os.environ.get(env_key)
        if env_bin and Path(env_bin).is_file():
            return env_bin
    on_path = shutil.which("blender")
    if on_path:
        return on_path
    if sys.platform == "win32":
        for cand in _windows_blender_candidates():
            if cand.is_file():
                return str(cand)
        raise FileNotFoundError(
            "Blender binary not found via BLENDER_BIN/BLENDER_EXE, PATH, "
            r"%ProgramFiles%\Blender Foundation\Blender *\blender.exe, "
            r"or %LOCALAPPDATA%\Programs\Blender Foundation\Blender *\blender.exe"
        )
    if Path(DEFAULT_BLENDER).is_file():
        return DEFAULT_BLENDER
    raise FileNotFoundError(f"Blender binary not found on PATH or at {DEFAULT_BLENDER}")


def srgb_to_linear(c: float) -> float:
    """Convert single sRGB channel [0, 1] to linear light."""
    return ((c + 0.055) / 1.055) ** 2.4 if c > 0.04045 else c / 12.92


def parse_vec3(raw: str) -> tuple[float, float, float]:
    """Parse 'x,y,z' meter coordinates into a 3-float tuple."""
    parts = [float(p.strip()) for p in raw.split(",")]
    if len(parts) != 3 or not all(math.isfinite(v) for v in parts):
        raise ValueError(f"Expected finite 'x,y,z' vector, got {raw!r}")
    return (parts[0], parts[1], parts[2])


def _parse_output_path(raw: str | Path) -> Path:
    s = os.fspath(raw)
    bad_suffixes = ("/", os.sep, "/.", "/..", f"{os.sep}.", f"{os.sep}..")
    if not s or s.endswith(bad_suffixes) or s in (".", ".."):
        raise ValueError(f"Output is not a regular file (directory-like path): {raw}")
    return Path(s)


def parse_args(argv: list[str]) -> argparse.Namespace:
    ap = argparse.ArgumentParser(description="Import 3D export (.obj/.glb/.fbx/.usd/.blend) into Blender (Windows/macOS) and render.")
    ap.add_argument("input", nargs="?", type=Path, help="Input .obj/.glb/.gltf/.fbx/.usd/.usdz/.blend file")
    ap.add_argument("-o", "--output", help="Render output PNG path")
    ap.add_argument("--save-blend", help="Save configured Blender scene to .blend")
    ap.add_argument("--allow-in-place", action="store_true", help="Allow --save-blend to update the same .blend input or Live project")
    ap.add_argument("--cameras", type=Path, help="Optional SketchUp cameras JSON (auto-detected for .obj)")
    ap.add_argument("--lights", type=Path, help="Optional SketchUp LT lights JSON (auto-detected for .obj)")
    ap.add_argument("--sun", type=Path, help="Optional SketchUp sun/shadow JSON (auto-detected for .obj)")
    ap.add_argument("--camera", default="auto", help="Camera name, 'auto' (first scene cam or birdseye), or 'birdseye'")
    ap.add_argument("--eye", help="Custom camera eye position in meters 'x,y,z'")
    ap.add_argument("--target", help="Custom camera target position in meters 'x,y,z'")
    ap.add_argument("--fov", type=float, default=38.0, help="Vertical FOV in degrees for custom camera (default: 38)")
    ap.add_argument("--engine", default="CYCLES", choices=("CYCLES", "BLENDER_EEVEE", "BLENDER_EEVEE_NEXT"))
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
    ns = ap.parse_args(argv)
    if ns.output is not None:
        ns.output = _parse_output_path(ns.output)
    if ns.save_blend is not None:
        ns.save_blend = _parse_output_path(ns.save_blend)
    return ns


def _reject_nonfinite_json(token: str):
    raise ValueError(f"Non-finite JSON constant not allowed: {token}")


def _load_sun_angles(sun_path: Path, *, explicit: bool = False) -> tuple[float, float] | None:
    """Return (elevation_deg, azimuth_deg) from a SketchUp _sun.json if daytime sun is available."""
    try:
        data = json.loads(sun_path.read_text(encoding="utf-8"), parse_constant=_reject_nonfinite_json)
    except (OSError, json.JSONDecodeError) as exc:
        if explicit:
            raise ValueError(f"Invalid --sun JSON {sun_path}: {exc}") from exc
        return None
    if not isinstance(data, dict):
        if explicit:
            raise ValueError(f"Invalid --sun JSON {sun_path}: expected JSON object")
        return None
    elev = data.get("sun_elevation_deg")
    az = data.get("sun_azimuth_deg")
    if isinstance(elev, bool) or isinstance(az, bool):
        raise ValueError("Sun JSON angles must be finite numbers, not booleans")
    if isinstance(elev, (int, float)) and isinstance(az, (int, float)):
        if not (math.isfinite(elev) and math.isfinite(az)):
            raise ValueError("Sun JSON angles must be finite numbers")
        if elev > 0.5:
            return (float(elev), float(az))
    elif explicit and (elev is not None or az is not None):
        raise ValueError("Sun JSON angles must be finite numbers")
    return None


def _self_test() -> None:
    assert abs(srgb_to_linear(0.0)) < 1e-9
    assert abs(srgb_to_linear(1.0) - 1.0) < 1e-6
    assert 0.21 < srgb_to_linear(0.5) < 0.22
    assert parse_vec3("1, -2.5, 3") == (1.0, -2.5, 3.0)
    assert _preferred_cycles_backends("win32") == ("OPTIX", "CUDA")
    assert _preferred_cycles_backends("darwin") == ("METAL",)
    assert _blender_dir_version_key(Path("Blender 5.0/blender.exe")) > _blender_dir_version_key(Path("Blender 4.5/blender.exe"))
    ns = parse_args(["model.obj", "-o", "out.png", "--samples", "32", "--engine", "BLENDER_EEVEE", "--eye", "1,2,3", "--target", "4,5,6"])
    assert ns.input == Path("model.obj") and ns.output == Path("out.png") and ns.samples == 32
    assert ns.engine == "BLENDER_EEVEE" and parse_vec3(ns.eye) == (1.0, 2.0, 3.0)
    ns_eevee_next = parse_args(["model.obj", "--engine", "BLENDER_EEVEE_NEXT"])
    assert ns_eevee_next.engine == "BLENDER_EEVEE_NEXT"
    with tempfile.TemporaryDirectory() as td:
        sp = Path(td) / "demo_sun.json"
        sp.write_text(json.dumps({"sun_elevation_deg": 42.5, "sun_azimuth_deg": 135.0}), encoding="utf-8")
        assert _load_sun_angles(sp) == (42.5, 135.0)
        sp.write_text(json.dumps({"sun_elevation_deg": -5.0, "sun_azimuth_deg": 180.0}), encoding="utf-8")
        assert _load_sun_angles(sp) is None
    print("SELF_TEST_OK")


def _same_file(a: Path, b: Path) -> bool:
    a, b = a.resolve(), b.resolve()
    if a == b or (a.exists() and b.exists() and a.samefile(b)):
        return True
    if sys.platform == "darwin":
        return unicodedata.normalize("NFC", str(a)).casefold() == unicodedata.normalize("NFC", str(b)).casefold()
    if sys.platform == "win32":
        return os.path.normcase(str(a)) == os.path.normcase(str(b))
    return False


def _to_f32(val: float) -> float:
    try:
        f = struct.unpack("<f", struct.pack("<f", float(val)))[0]
    except OverflowError as exc:
        raise ValueError("Camera eye, target, or up overflows float32 precision") from exc
    if not math.isfinite(f):
        raise ValueError("Camera eye, target, or up overflows float32 precision")
    return f


def _f32_len(v) -> float:
    s0 = _to_f32(v[0] * v[0])
    s1 = _to_f32(v[1] * v[1])
    s2 = _to_f32(v[2] * v[2])
    return _to_f32(math.sqrt(_to_f32(_to_f32(s0 + s1) + s2)))


def _validate_f32_camera_pose(eye, target, up=(0.0, 0.0, 1.0)) -> None:
    e = tuple(_to_f32(c) for c in eye)
    t = tuple(_to_f32(c) for c in target)
    u = tuple(_to_f32(c) for c in up)
    try:
        u_len = _f32_len(u)
    except (OverflowError, ValueError) as exc:
        raise ValueError("Camera up vector overflows float32 precision") from exc
    if not math.isfinite(u_len) or u_len < 1e-6:
        raise ValueError("Camera up vector collapses or overflows in float32 precision")
    try:
        dx = _to_f32(t[0] - e[0])
        dy = _to_f32(t[1] - e[1])
        dz = _to_f32(t[2] - e[2])
        dlen = _f32_len((dx, dy, dz))
    except (OverflowError, ValueError) as exc:
        raise ValueError(
            "Camera eye and target collapse or overflow in float32 precision; use distinct finite points"
        ) from exc
    if not math.isfinite(dlen) or dlen < 1e-6:
        raise ValueError(
            "Camera eye and target collapse or overflow in float32 precision; use distinct finite points"
        )
    fx, fy, fz = _to_f32(dx / dlen), _to_f32(dy / dlen), _to_f32(dz / dlen)

    def _cross(a, b):
        return (
            _to_f32(_to_f32(a[1] * b[2]) - _to_f32(a[2] * b[1])),
            _to_f32(_to_f32(a[2] * b[0]) - _to_f32(a[0] * b[2])),
            _to_f32(_to_f32(a[0] * b[1]) - _to_f32(a[1] * b[0])),
        )

    try:
        r = _cross((fx, fy, fz), u)
        rlen = _f32_len(r)
    except (OverflowError, ValueError) as exc:
        raise ValueError("Camera orientation overflows float32 precision") from exc
    if not math.isfinite(rlen):
        raise ValueError("Camera orientation overflows float32 precision")
    if rlen < 1e-6:
        fallback = (1.0, 0.0, 0.0) if abs(fy) > 0.9 else (0.0, 1.0, 0.0)
        try:
            r = _cross((fx, fy, fz), fallback)
            rlen = _f32_len(r)
        except (OverflowError, ValueError) as exc:
            raise ValueError("Camera orientation overflows or collapses in float32 precision") from exc
    if not math.isfinite(rlen) or rlen < 1e-6:
        raise ValueError("Camera orientation overflows or collapses in float32 precision")


def _validate_cameras_payload(cams_path: Path) -> list:
    cameras = json.loads(cams_path.read_text(encoding="utf-8"), parse_constant=_reject_nonfinite_json)
    if not isinstance(cameras, list):
        raise ValueError(f"Camera JSON must be a list of camera objects: {cams_path}")
    for idx, c in enumerate(cameras):
        if not isinstance(c, dict):
            raise ValueError(f"Camera entry #{idx} must be a JSON object")
        name = c.get("name")
        if not isinstance(name, str) or not name.strip():
            raise ValueError(f"Camera entry #{idx} must have a non-empty string 'name'")
        if "eye" not in c or "target" not in c:
            raise ValueError(f"Camera {name!r} requires 'eye' and 'target' vectors")
        eye_v = c["eye"]
        tgt_v = c["target"]
        up_v = c.get("up") if c.get("up") is not None else (0.0, 0.0, 1.0)
        for label, vec in (("eye", eye_v), ("target", tgt_v), ("up", up_v)):
            if not isinstance(vec, (list, tuple)) or len(vec) != 3 or not all(
                isinstance(x, (int, float)) and not isinstance(x, bool) and math.isfinite(x) for x in vec
            ):
                raise ValueError(f"Camera {name!r} has invalid {label} vector")
        if math.dist(eye_v, tgt_v) <= 1e-6:
            raise ValueError(f"Camera {name!r} eye and target must be distinct points")
        if math.hypot(up_v[0], up_v[1], up_v[2]) <= 1e-6:
            raise ValueError(f"Camera {name!r} up vector must be non-zero")
        _validate_f32_camera_pose(
            (eye_v[0] / 1000.0, eye_v[1] / 1000.0, eye_v[2] / 1000.0),
            (tgt_v[0] / 1000.0, tgt_v[1] / 1000.0, tgt_v[2] / 1000.0),
            up_v,
        )
        persp = c.get("perspective", True)
        if not isinstance(persp, bool):
            raise ValueError(f"Camera {name!r} 'perspective' must be a boolean")
        if persp:
            fov = c.get("fov")
            if fov is not None and not (isinstance(fov, (int, float)) and not isinstance(fov, bool) and math.isfinite(fov) and 0.0 < fov < 180.0):
                raise ValueError(f"Camera {name!r} FOV must be finite and in (0, 180)")
        else:
            hm = c.get("height_mm")
            if hm is not None and not (isinstance(hm, (int, float)) and not isinstance(hm, bool) and math.isfinite(hm) and hm > 0.0):
                raise ValueError(f"Camera {name!r} height_mm must be finite and positive")
        aspect = c.get("aspect")
        if aspect is not None and not (isinstance(aspect, (int, float)) and not isinstance(aspect, bool) and math.isfinite(aspect) and aspect > 0.0):
            raise ValueError(f"Camera {name!r} aspect must be finite and positive")
    return cameras


def _validate_lights_payload(lights_path: Path) -> list:
    lights = json.loads(lights_path.read_text(encoding="utf-8"), parse_constant=_reject_nonfinite_json)
    if not isinstance(lights, list):
        raise ValueError("Lights JSON must be a list of light objects")
    for i, lt in enumerate(lights):
        if not isinstance(lt, dict):
            raise ValueError(f"Light entry {i} must be an object")
        tag = lt.get("tag")
        if not isinstance(tag, str) or not tag.strip():
            raise ValueError(f"Light entry {i} requires a non-empty string 'tag'")
        ps = lt.get("plan_size")
        ctr = lt.get("center")
        bottom = lt.get("bottom")
        yaw = lt.get("yaw", 0.0)
        if not (isinstance(ps, (list, tuple)) and len(ps) == 2 and all(
            isinstance(x, (int, float)) and not isinstance(x, bool) and math.isfinite(x) and x >= 0 for x in ps
        )):
            raise ValueError(f"Light entry {i} has invalid plan_size")
        if not (isinstance(ctr, (list, tuple)) and len(ctr) >= 2 and all(
            isinstance(x, (int, float)) and not isinstance(x, bool) and math.isfinite(x) for x in ctr[:3]
        )):
            raise ValueError(f"Light entry {i} has invalid center")
        if not (isinstance(bottom, (int, float)) and not isinstance(bottom, bool) and math.isfinite(bottom)):
            raise ValueError(f"Light entry {i} has invalid bottom")
        if not (isinstance(yaw, (int, float)) and not isinstance(yaw, bool) and math.isfinite(yaw)):
            raise ValueError(f"Light entry {i} has invalid yaw")
    return lights


def _check_metadata_files(args, src: Path | None = None) -> list:
    # Only automatically discovered OBJ sidecars are optional.
    incoming_cameras: list = []
    for key in ("cameras", "lights", "sun"):
        path = getattr(args, key)
        if path is not None:
            _check_no_nondir_parent_traversal(path)
            try:
                os.stat(path)
            except OSError as exc:
                raise FileNotFoundError(f"--{key} requires a regular file: {path}") from exc
            if not path.is_file():
                raise FileNotFoundError(f"--{key} requires a regular file: {path}")
            if key == "cameras":
                incoming_cameras = _validate_cameras_payload(path)
            elif key == "lights":
                _validate_lights_payload(path)
            elif key == "sun":
                _load_sun_angles(path, explicit=True)
    if src is not None and src.suffix.lower() == ".obj" and not args.info:
        if args.cameras is None:
            auto_cams = src.with_name(f"{src.stem}_cameras.json")
            if auto_cams.is_file():
                incoming_cameras = _validate_cameras_payload(auto_cams)
        if args.lights is None:
            auto_lights = src.with_name(f"{src.stem}_lights.json")
            if auto_lights.is_file():
                _validate_lights_payload(auto_lights)
        if args.sun is None and not args.no_sky:
            auto_sun = src.with_name(f"{src.stem}_sun.json")
            if auto_sun.is_file():
                _load_sun_angles(auto_sun, explicit=False)
    return incoming_cameras


def _prevalidate_camera_and_resolution(bpy, args, src, ext: str, live: bool, replace_scene: bool, incoming_cameras: list) -> None:
    """Validate explicit camera selection and derived render height BEFORE wiping or mutating a live session."""
    keep_live = (src is None) or (live and not replace_scene)
    live_cams = (
        [(o.name, o.get("_su_aspect")) for o in bpy.context.scene.objects if o.type == "CAMERA"]
        if keep_live
        else []
    )
    inc_cams = [(c["name"], c.get("aspect") or 1.7778) for c in incoming_cameras]
    eff_aspect = None
    if args.eye and args.target:
        eff_aspect = 16.0 / 9.0
    else:
        req = args.camera.strip()
        low = req.lower()
        if low == "birdseye":
            eff_aspect = None
        elif low == "auto":
            if inc_cams:
                eff_aspect = inc_cams[0][1]
            elif keep_live and bpy.context.scene.camera is not None:
                eff_aspect = bpy.context.scene.camera.get("_su_aspect")
            elif live_cams:
                eff_aspect = live_cams[0][1]
        else:
            matched = None
            for candidates in (inc_cams, live_cams):
                matches = [item for item in candidates if item[0] == req]
                if not matches:
                    matches = [item for item in candidates if item[0].casefold() == req.casefold()]
                if len(matches) > 1:
                    raise ValueError(f"Ambiguous camera {req!r}: {[n for n, _ in matches]}")
                if matches:
                    matched = matches[0]
                    break
            if matched is None:
                if src is None or ext == ".obj":
                    avail = [n for n, _ in inc_cams] + [n for n, _ in live_cams]
                    raise ValueError(f"Camera {args.camera!r} not found. Available: {avail}")
            else:
                eff_aspect = matched[1]
    if args.height is None:
        aspect_val = eff_aspect or (16.0 / 9.0)
        try:
            req_h = round(args.width / aspect_val)
        except (OverflowError, ZeroDivisionError, ValueError) as exc:
            raise ValueError(f"Camera aspect {aspect_val!r} produces an unrepresentable render height") from exc
        if not (4 <= req_h <= 65536):
            raise ValueError(f"Blender cannot represent the requested {args.width} × {req_h} resolution")


def _check_no_nondir_parent_traversal(path: Path) -> Path:
    """Reject `<regular_file>/..`, `<regular_file>/child`, and dangling/looped symlinks before `Path.resolve()`.

    Returns the normalized path with existing ancestor directories canonicalized
    while keeping any final live symlink leaf undereferenced so symlink-output
    checks can distinguish live symlink leaves from regular files.
    """
    import stat as _stat
    if path.anchor:
        cur = Path(path.anchor)
        raw_parts = path.parts[1:]
    elif path.drive:
        cur = Path(path.drive + os.sep) if path.is_absolute() else Path(os.path.abspath(path.drive))
        raw_parts = path.parts[1:]
    else:
        cur = Path.cwd()
        raw_parts = path.parts
    if cur.exists():
        try:
            cur = cur.resolve(strict=True)
        except OSError:
            pass
    parts = [p for p in raw_parts if p not in ("/", os.sep, "", ".")]
    for idx, part in enumerate(parts):
        if part == "..":
            try:
                st = os.lstat(cur)
            except FileNotFoundError:
                cur = cur.parent
                continue
            except OSError as exc:
                raise ValueError(f"Invalid parent path '{cur}': {exc}") from exc
            if _stat.S_ISLNK(st.st_mode):
                try:
                    os.stat(cur)
                    canon = cur.resolve(strict=True)
                except OSError as exc:
                    raise ValueError(f"Cannot resolve symlink parent '{cur}': {exc}") from exc
                if not canon.is_dir():
                    raise ValueError(f"Parent path is not a directory: {cur}")
                try:
                    os.lstat(canon / "..")
                except OSError as exc:
                    raise ValueError(f"Cannot traverse parent '{cur}': {exc}") from exc
                cur = canon.parent
            elif not _stat.S_ISDIR(st.st_mode):
                raise ValueError(f"Parent path is not a directory: {cur}")
            else:
                try:
                    os.lstat(cur / "..")
                except OSError as exc:
                    raise ValueError(f"Cannot traverse parent '{cur}': {exc}") from exc
                cur = cur.parent
            continue
        try:
            st = os.lstat(cur)
        except FileNotFoundError:
            st = None
        except OSError as exc:
            raise ValueError(f"Invalid parent path '{cur}': {exc}") from exc
        if st is not None:
            if _stat.S_ISLNK(st.st_mode):
                try:
                    mst = os.stat(cur)
                except OSError as exc:
                    raise ValueError(f"Cannot traverse dangling symlink '{cur}': {exc}") from exc
                if not _stat.S_ISDIR(mst.st_mode):
                    raise ValueError(f"Parent path is not a directory: {cur}")
                try:
                    cur = cur.resolve(strict=True)
                except OSError as exc:
                    raise ValueError(f"Cannot resolve symlink parent '{cur}': {exc}") from exc
            elif not _stat.S_ISDIR(st.st_mode):
                raise ValueError(f"Parent path is not a directory: {cur}")
        cur = cur / part
        try:
            cst = os.lstat(cur)
        except FileNotFoundError:
            continue
        except OSError as exc:
            raise ValueError(f"Invalid path '{cur}': {exc}") from exc
        if _stat.S_ISLNK(cst.st_mode):
            try:
                os.stat(cur)
            except OSError as exc:
                raise ValueError(f"Cannot traverse dangling or looped symlink '{cur}': {exc}") from exc
        elif idx < len(parts) - 1 and _stat.S_ISDIR(cst.st_mode):
            try:
                cur = cur.resolve(strict=True)
            except OSError:
                pass
    return cur


def _preflight_output_paths(args) -> None:
    paths = []
    for dest in (args.output, args.save_blend):
        if not dest:
            continue
        norm = _check_no_nondir_parent_traversal(dest)
        if norm.is_symlink():
            raise ValueError(f"Output path must not be a symlink: {dest}")
        paths.append(norm)
    for path in paths:
        _check_writable_parent(path)


def _check_outputs(args, src, live_project):
    if args.info and (args.save_blend or args.output):
        raise ValueError("--info is read-only. Request file outputs separately.")
    if args.allow_in_place and not args.save_blend:
        raise ValueError("--allow-in-place requires --save-blend")
    if args.engine not in ("CYCLES", "BLENDER_EEVEE", "BLENDER_EEVEE_NEXT"):
        raise ValueError(f"Unsupported render engine {args.engine!r}; expected 'CYCLES', 'BLENDER_EEVEE', or 'BLENDER_EEVEE_NEXT'")
    if not isinstance(args.camera, str) or not args.camera.strip():
        raise ValueError("Camera option must be a non-empty string")
    if type(args.width) is not int or not (4 <= args.width <= 65536):
        raise ValueError("Render width must be an integer between 4 and 65536")
    if args.height is not None and (type(args.height) is not int or not (4 <= args.height <= 65536)):
        raise ValueError("Render height must be an integer between 4 and 65536")
    if type(args.samples) is not int or args.samples <= 0:
        raise ValueError("Render samples must be a positive integer")
    if isinstance(args.fov, bool) or not isinstance(args.fov, (int, float)) or not math.isfinite(args.fov) or not (0.0 < args.fov < 180.0):
        raise ValueError("Camera FOV must be strictly between 0 and 180 degrees")
    if isinstance(args.sky_strength, bool) or not isinstance(args.sky_strength, (int, float)) or not math.isfinite(args.sky_strength) or args.sky_strength < 0.0:
        raise ValueError("--sky-strength must be a non-negative finite number")
    if isinstance(args.exposure, bool) or not isinstance(args.exposure, (int, float)) or not math.isfinite(args.exposure):
        raise ValueError("--exposure must be a finite number")
    if args.sun_elevation is not None and (isinstance(args.sun_elevation, bool) or not isinstance(args.sun_elevation, (int, float)) or not math.isfinite(args.sun_elevation)):
        raise ValueError("--sun-elevation must be a finite number")
    if args.sun_rotation is not None and (isinstance(args.sun_rotation, bool) or not isinstance(args.sun_rotation, (int, float)) or not math.isfinite(args.sun_rotation)):
        raise ValueError("--sun-rotation must be a finite number")
    if args.eye is not None and not isinstance(args.eye, str):
        raise ValueError("--eye must be a 'x,y,z' coordinate string")
    if args.target is not None and not isinstance(args.target, str):
        raise ValueError("--target must be a 'x,y,z' coordinate string")
    if args.eye and args.target:
        eye = parse_vec3(args.eye)
        target = parse_vec3(args.target)
        if math.dist(eye, target) <= 1e-9:
            raise ValueError("Camera --eye and --target must be distinct points")
        _validate_f32_camera_pose(eye, target)
    if args.output and args.save_blend:
        # Each output must be a file, so neither may need the other as a
        # directory. Check before opening an input or replacing a live scene.
        png = _check_no_nondir_parent_traversal(args.output)
        scene = _check_no_nondir_parent_traversal(args.save_blend)
        if (_same_file(png, scene) or any(_same_file(png, parent) for parent in scene.parents)
                or any(_same_file(scene, parent) for parent in png.parents)):
            raise ValueError("Render and scene outputs must be separate files, not nested paths")
    for dest, suffix in [(args.output, ".png"), (args.save_blend, ".blend")]:
        if not dest:
            continue
        _check_no_nondir_parent_traversal(dest)
        resolved = dest.resolve()
        if dest.suffix.lower() != suffix or resolved.suffix.lower() != suffix:
            raise ValueError(f"Expected a {suffix} output path: {dest}")
        if resolved.exists() and not resolved.is_file():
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


def _image_candidate_paths(bpy, image) -> list[Path]:
    """Return all on-disk file paths belonging to a FILE, TILED (UDIM), or SEQUENCE image."""
    raw = bpy.path.abspath(image.filepath, library=image.library)
    base = Path(raw)
    base_name_nfc = unicodedata.normalize("NFC", base.name)
    candidates = [base]
    source = getattr(image, "source", "FILE")
    re_flags = re.IGNORECASE if sys.platform in ("darwin", "win32") else 0
    if source == "TILED":
        tile_numbers = [getattr(t, "number", None) for t in getattr(image, "tiles", ())]
        tile_numbers = [n for n in tile_numbers if isinstance(n, int)]
        if "<UDIM>" in raw:
            for num in tile_numbers:
                candidates.append(Path(raw.replace("<UDIM>", str(num))))
            if not tile_numbers:
                candidates.append(Path(raw.replace("<UDIM>", "1001")))
            # Also match any existing 4-digit UDIM tiles matching the pattern in parent dir.
            parent = base.parent
            if parent.is_dir():
                pat = re.compile(
                    "^" + re.escape(base_name_nfc).replace(re.escape("<UDIM>"), r"\d{4}") + "$",
                    re_flags,
                )
                try:
                    for entry in parent.iterdir():
                        if pat.match(unicodedata.normalize("NFC", entry.name)):
                            candidates.append(entry)
                except OSError:
                    pass
        else:
            # Blender may store the concrete first tile (e.g. tile.1001.png) in filepath.
            m = re.search(r"(\d{4})(?=\.[^.]+$)", base_name_nfc)
            if m:
                prefix = base_name_nfc[: m.start(1)]
                suffix = base_name_nfc[m.end(1) :]
                for num in tile_numbers:
                    candidates.append(base.with_name(f"{prefix}{num}{suffix}"))
                if base.parent.is_dir():
                    pat = re.compile(
                        "^" + re.escape(prefix) + r"\d{4}" + re.escape(suffix) + "$",
                        re_flags,
                    )
                    try:
                        for entry in base.parent.iterdir():
                            if pat.match(unicodedata.normalize("NFC", entry.name)):
                                candidates.append(entry)
                    except OSError:
                        pass
    elif source == "SEQUENCE":
        # Match numbered frames in the same directory sharing prefix + digit run + suffix.
        m = re.search(r"(\d+)(?=\.[^.]+$)", base_name_nfc)
        if m and base.parent.is_dir():
            prefix = base_name_nfc[: m.start(1)]
            suffix = base_name_nfc[m.end(1) :]
            pat = re.compile("^" + re.escape(prefix) + r"\d+" + re.escape(suffix) + "$", re_flags)
            try:
                for entry in base.parent.iterdir():
                    if pat.match(unicodedata.normalize("NFC", entry.name)):
                        candidates.append(entry)
            except OSError:
                pass
    return candidates


def _movieclip_candidate_paths(bpy, clip) -> list[Path]:
    """Return all on-disk file paths belonging to a MovieClip (movie or PNG/image sequence)."""
    raw = bpy.path.abspath(clip.filepath, library=clip.library)
    base = Path(raw)
    base_name_nfc = unicodedata.normalize("NFC", base.name)
    candidates = [base]
    re_flags = re.IGNORECASE if sys.platform in ("darwin", "win32") else 0
    if getattr(clip, "source", "") == "SEQUENCE" or base.suffix.lower() in {
        ".png", ".jpg", ".jpeg", ".tif", ".tiff", ".tga", ".bmp", ".exr", ".webp", ".dpx", ".cin", ".hdr"
    }:
        m = re.search(r"(\d+)(?=\.[^.]+$)", base_name_nfc)
        if m and base.parent.is_dir():
            prefix = base_name_nfc[: m.start(1)]
            suffix = base_name_nfc[m.end(1) :]
            pat = re.compile("^" + re.escape(prefix) + r"\d+" + re.escape(suffix) + "$", re_flags)
            try:
                for entry in base.parent.iterdir():
                    if pat.match(unicodedata.normalize("NFC", entry.name)):
                        candidates.append(entry)
            except OSError:
                pass
    return candidates


def _check_save_blend_libraries(bpy, save_blend: Path | None) -> None:
    if not save_blend:
        return
    for lib in getattr(bpy.data, "libraries", ()):
        fpath = getattr(lib, "filepath", "")
        if not fpath:
            continue
        lib_path = Path(bpy.path.abspath(fpath, library=getattr(lib, "library", None)))
        if _same_file(save_blend, lib_path):
            raise ValueError(f"--save-blend conflicts with linked library {lib_path}")


def _image_has_unpacked_conflict(bpy, image, output: Path) -> bool:
    if not image.filepath or image.source not in {"FILE", "SEQUENCE", "TILED"}:
        return False
    if image.source != "TILED":
        if image.packed_file:
            return False
        return any(_same_file(output, cand) for cand in _image_candidate_paths(bpy, image))
    # For UDIM (TILED) images, individual tiles may be packed while sibling tiles remain unpacked.
    packed_paths = []
    for pf in getattr(image, "packed_files", ()):
        pf_path = getattr(pf, "filepath", "")
        if pf_path:
            packed_paths.append(Path(bpy.path.abspath(pf_path, library=image.library)))
    for cand in _image_candidate_paths(bpy, image):
        if _same_file(output, cand):
            if not any(_same_file(cand, pp) for pp in packed_paths):
                return True
    return False


def _check_external_images(bpy, scene, output):
    if not output:
        return
    # Use exactly the path _render_png will replace, including a parent
    # step after a nonexistent directory.
    output = output.resolve()
    if not output.is_file():
        return
    # Walk sequencer strips (including nested SceneStrips) and collect all scenes in use.
    active_scenes = set()
    scene_queue = [scene]
    while scene_queue:
        cur = scene_queue.pop()
        if cur is None or cur in active_scenes:
            continue
        active_scenes.add(cur)
        cur_lib = getattr(cur, "library", None)
        seq_ed = getattr(cur, "sequence_editor", None)
        if seq_ed is None:
            continue
        strips = getattr(seq_ed, "strips_all", None)
        if strips is None:
            strips = getattr(seq_ed, "sequences_all", ())
        for strip in strips:
            stype = getattr(strip, "type", "")
            if stype == "IMAGE":
                base_dir = Path(bpy.path.abspath(getattr(strip, "directory", ""), library=cur_lib))
                for elem in getattr(strip, "elements", ()):
                    fname = getattr(elem, "filename", "")
                    if fname and _same_file(output, base_dir / fname):
                        raise ValueError(f"Render output conflicts with an external image used by this scene: {output}")
            elif stype == "MOVIE":
                fpath = getattr(strip, "filepath", "")
                if fpath and _same_file(output, Path(bpy.path.abspath(fpath, library=cur_lib))):
                    raise ValueError(f"Render output conflicts with an external media file used by this scene: {output}")
            elif stype == "CLIP":
                clip = getattr(strip, "clip", None)
                if clip is not None and getattr(clip, "filepath", ""):
                    if any(_same_file(output, cand) for cand in _movieclip_candidate_paths(bpy, clip)):
                        raise ValueError(f"Render output conflicts with an external movieclip used by this scene: {output}")
            elif stype == "SCENE":
                sub_scene = getattr(strip, "scene", None)
                if sub_scene is not None and sub_scene not in active_scenes:
                    scene_queue.append(sub_scene)
    # Imported material paths are known only after loading the model. Trace
    # users through node groups and instances, ignoring unrelated previews.
    pending = {
        image for image in bpy.data.images
        if _image_has_unpacked_conflict(bpy, image, output)
    }
    pending.update(
        clip for clip in getattr(bpy.data, "movieclips", ())
        if getattr(clip, "filepath", "")
        and any(_same_file(output, cand) for cand in _movieclip_candidate_paths(bpy, clip))
    )
    if not pending:
        return
    users = bpy.data.user_map()
    seen = set()
    while pending:
        block = pending.pop()
        if block in active_scenes:
            raise ValueError(f"Render output conflicts with an external image used by this scene: {output}")
        seen.add(block)
        pending.update(users.get(block, set()) - seen)


def _watch_output(path: Path):
    """Do not replace an external revision that arrived during a long render."""
    def version():
        target = _check_no_nondir_parent_traversal(path)
        if target.is_symlink():
            raise ValueError(f"Output path must not be a symlink: {path}")
        try:
            stat = target.stat()
        except FileNotFoundError:
            return target, None
        if target.is_dir():
            raise IsADirectoryError(str(path))
        if not target.is_file():
            raise ValueError(f"Output is not a regular file: {path}")
        return target, (stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns)

    initial = version()
    # A new file has no identity yet. Remember the nearest existing
    # directory as well, allowing us to create missing subdirectories.
    anchor = initial[0].parent
    while not anchor.exists() and anchor != anchor.parent:
        anchor = anchor.parent
    directory = anchor.stat()

    def check():
        try:
            same_directory = os.path.samestat(directory, anchor.stat())
        except FileNotFoundError:
            same_directory = False
        if not same_directory or version() != initial:
            raise RuntimeError(f"Output changed during rendering, not replacing it: {path}")
        _check_writable_parent(initial[0])

    return check


def _render_png(bpy, sc, path: Path, *, camera_view=False, save_scene=None):
    requested = path
    path = _check_no_nondir_parent_traversal(requested)
    if path.is_symlink():
        raise ValueError(f"Output path must not be a symlink: {path}")
    parent = path.parent.resolve()
    parent.mkdir(parents=True, exist_ok=True)
    path = parent / path.name
    # Observe the original spelling, including directory links, even
    # though the actual render is staged in the resolved directory.
    check_output = _watch_output(requested)
    render = sc.render
    image = render.image_settings
    expected = (render.resolution_x, render.resolution_y)
    # Blender 5 separates movies and multi-layer EXR from still formats.
    # Changing media or format can also coerce color and stereo settings.
    before = {key: getattr(image, key)
              for key in ("media_type", "file_format", "color_mode", "color_depth", "views_format")
              if hasattr(image, key)}
    original_path, multiview = render.filepath, render.use_multiview
    with tempfile.TemporaryDirectory(dir=path.parent, ignore_cleanup_errors=True) as temp, ExitStack() as restore:
        staged = Path(temp) / "render.png"
        if camera_view:
            # A video strip replaces the still entirely, and a timeline marker
            # can switch cameras when Blender evaluates the current frame.
            if render.use_sequencer and sc.sequence_editor:
                restore.callback(setattr, render, "use_sequencer", True)
                render.use_sequencer = False
            markers = [m for m in sc.timeline_markers if m.camera]
            if markers:
                camera = sc.camera
                restore.callback(setattr, sc, "camera", camera)
                for marker in markers:
                    restore.callback(setattr, marker, "camera", marker.camera)
                    marker.camera = None
                sc.camera = camera
        try:
            render.use_multiview = False
            if "media_type" in before:
                image.media_type = "IMAGE"
            image.file_format = "PNG"
            if render.film_transparent:
                image.color_mode = "RGBA"
            render.filepath = str(staged)
            _require_finished(bpy.ops.render.render(write_still=True), f"render {path}")
            with staged.open("rb") as stream:
                header = stream.read(24)
            if len(header) != 24 or not header.startswith(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"):
                raise RuntimeError(f"Invalid PNG output for {path}")
            actual = struct.unpack(">II", header[16:24])
            if actual != expected:
                raise RuntimeError(f"Rendered PNG dimensions {actual} differ from requested {expected}")
        finally:
            render.filepath = original_path
            render.use_multiview = multiview
            for key, value in before.items():
                setattr(image, key, value)

        # Finish rendering and restore camera cuts, movie settings and the
        # original scene output path before saving the .blend. Keep the
        # previous preview intact if that save fails.
        restore.close()
        check_output()
        if save_scene is not None:
            save_scene()
            check_output()
        staged.replace(path)
        return list(actual)


_LIVE_ROLLBACK_COLLECTIONS = (
    "objects",
    "collections",
    "meshes",
    "curves",
    "lights",
    "cameras",
    "materials",
    "images",
    "textures",
    "worlds",
    "node_groups",
    "armatures",
    "actions",
    "libraries",
    "palettes",
    "linestyles",
    "metaballs",
    "lattices",
    "volumes",
    "grease_pencils",
    "grease_pencils_v3",
    "pointclouds",
    "hair_curves",
    "fonts",
    "speakers",
    "lightprobes",
    "cache_files",
    "movieclips",
    "masks",
    "paint_curves",
    "particles",
    "texts",
)


def _snapshot_live_append_state(bpy):
    sc = bpy.context.scene
    vl = bpy.context.view_layer
    before_ids = {}
    for attr in _LIVE_ROLLBACK_COLLECTIONS:
        coll = getattr(bpy.data, attr, None)
        if coll is not None and hasattr(coll, "remove"):
            before_ids[attr] = set(coll)
    selected = []
    for obj in sc.objects:
        try:
            if obj.select_get():
                selected.append(obj)
        except Exception:
            pass
    cam_clips = [
        (cam, cam.clip_start, cam.clip_end)
        for cam in getattr(bpy.data, "cameras", ())
    ]
    render_attrs = {
        k: getattr(sc.render, k)
        for k in ("engine", "resolution_x", "resolution_y", "resolution_percentage", "use_border")
        if hasattr(sc.render, k)
    }
    view_attrs = {
        k: getattr(sc.view_settings, k)
        for k in ("view_transform", "exposure")
        if hasattr(sc.view_settings, k)
    }
    cycles_attrs = {
        k: getattr(sc.cycles, k)
        for k in ("samples", "use_adaptive_sampling", "adaptive_threshold", "use_denoising", "device")
        if hasattr(sc, "cycles") and hasattr(sc.cycles, k)
    }
    eevee_attrs = {
        k: getattr(sc.eevee, k)
        for k in ("taa_render_samples", "use_raytracing")
        if hasattr(sc, "eevee") and hasattr(sc.eevee, k)
    }
    return {
        "scene": sc,
        "camera": sc.camera,
        "world": sc.world,
        "world_fake_user": sc.world.use_fake_user if sc.world is not None else None,
        "active": getattr(vl.objects, "active", None),
        "selected": selected,
        "cam_clips": cam_clips,
        "render_attrs": render_attrs,
        "view_attrs": view_attrs,
        "cycles_attrs": cycles_attrs,
        "eevee_attrs": eevee_attrs,
        "ids": before_ids,
    }


def _restore_live_append_state(bpy, snap) -> None:
    sc = snap["scene"]
    try:
        sc.camera = snap["camera"]
    except Exception:
        pass
    try:
        sc.world = snap["world"]
        if snap["world"] is not None and snap["world_fake_user"] is not None:
            snap["world"].use_fake_user = snap["world_fake_user"]
    except Exception:
        pass
    for cam, clip_start, clip_end in snap["cam_clips"]:
        try:
            cam.clip_start = clip_start
            cam.clip_end = clip_end
        except Exception:
            pass
    for target, attrs in (
        (sc.render, snap["render_attrs"]),
        (sc.view_settings, snap["view_attrs"]),
        (getattr(sc, "cycles", None), snap["cycles_attrs"]),
        (getattr(sc, "eevee", None), snap["eevee_attrs"]),
    ):
        if target is None:
            continue
        for k, v in attrs.items():
            try:
                setattr(target, k, v)
            except Exception:
                pass
    added_ids = []
    for attr, before_set in snap["ids"].items():
        coll = getattr(bpy.data, attr, None)
        if coll is None:
            continue
        for item in list(coll):
            if item not in before_set:
                added_ids.append((attr, item))
    if added_ids:
        if hasattr(bpy.data, "batch_remove"):
            try:
                bpy.data.batch_remove(ids=[item for _, item in added_ids])
                added_ids = []
            except Exception:
                pass
        for attr, item in added_ids:
            coll = getattr(bpy.data, attr, None)
            if coll is None:
                continue
            try:
                coll.remove(item, do_unlink=True)
            except TypeError:
                try:
                    coll.remove(item)
                except Exception:
                    pass
            except Exception:
                pass
    try:
        vl = bpy.context.view_layer
        for obj in sc.objects:
            try:
                obj.select_set(obj in snap["selected"])
            except Exception:
                pass
        if snap["active"] is None or snap["active"].name in bpy.data.objects:
            vl.objects.active = snap["active"]
    except Exception:
        pass


def _run_in_blender(args: argparse.Namespace, raw_argv: list[str], *, live=False, replace_scene=False) -> dict:
    import bpy
    from mathutils import Matrix, Vector

    if args.input:
        _check_no_nondir_parent_traversal(args.input)
        try:
            os.stat(args.input)
        except OSError as exc:
            raise FileNotFoundError(f"Input file not found: {args.input}") from exc
        src = args.input.resolve(strict=True)
    else:
        src = None
    if src is not None and not src.is_file():
        raise FileNotFoundError(f"Input file not found: {src}")
    incoming_cameras = _check_metadata_files(args, src=src)
    active = Path(bpy.data.filepath) if live and bpy.data.filepath else None
    _check_outputs(args, src, active)
    if bool(args.eye) != bool(args.target):
        raise ValueError("Specify both --eye and --target together")
    if src is not None and not live and not args.info and not args.output and not args.save_blend:
        raise ValueError("Specify at least one of --output, --save-blend, or --info")
    # Check symlinks and writable parents BEFORE opening/importing a new file so a live
    # Blender session is never mutated or wiped on invalid output paths.
    # When src is None (rendering the already-open live scene), defer until after
    # _check_external_images/_check_save_blend_libraries (zero mutation occurs in between).
    if src is not None and not args.info:
        _preflight_output_paths(args)

    ext = src.suffix.lower() if src else ""
    is_blend = ext == ".blend"
    pre_flags = {opt.partition("=")[0] for opt in raw_argv if opt.startswith("--")}
    pre_sky_flags = {"--sky-strength", "--sun-elevation", "--sun-rotation", "--sun"}
    pre_preserve_append = live and not replace_scene and pre_flags <= {"--save-blend", "--allow-in-place", "--cameras", "--lights", "--no-sky"} | pre_sky_flags
    if not args.info and not pre_preserve_append:
        _prevalidate_camera_and_resolution(bpy, args, src, ext, live, replace_scene, incoming_cameras)
    if live and not replace_scene and not args.info and src is not None:
        # Check live scene textures & linked libraries BEFORE importing `src` so a conflict
        # never pollutes the artist's open Blender session.
        _check_external_images(bpy, bpy.context.scene, args.output)
        _check_save_blend_libraries(bpy, args.save_blend)
    if live and src and args.info:
        # Inspect external files in their own process, without touching the artist's session.
        proc = subprocess.run(_blender_command(bpy.app.binary_path, [str(src), "--info"]),
                              capture_output=True, text=True, encoding="utf-8", errors="replace")
        if proc.returncode:
            raise RuntimeError(f"Blender inspection failed: {proc.stderr[-1200:]}")
        for line in proc.stdout.splitlines():
            if line.startswith("BLENDER_OK: "):
                return json.loads(line.removeprefix("BLENDER_OK: "))
        raise RuntimeError("Blender inspection returned no scene summary")

    live_append_snap = _snapshot_live_append_state(bpy) if (live and not replace_scene and not args.info) else None
    restore_prefs = ExitStack() if live else None
    try:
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
        if args.info:
            bounds = _scene_bounds(bpy, sc, Vector, include_hidden=True)
            return _scene_summary(bpy, sc, src, args, bounds)
        _check_external_images(bpy, sc, args.output)
        _check_save_blend_libraries(bpy, args.save_blend)
        _preflight_output_paths(args)
        if ext == ".obj":
            _tune_obj_materials(set(bpy.data.materials) - existing_materials)

        cams_path = args.cameras or (src.with_name(f"{src.stem}_cameras.json") if (src and ext == ".obj") else None)
        lights_path = args.lights or (src.with_name(f"{src.stem}_lights.json") if (src and ext == ".obj") else None)
        sun_path = args.sun or (src.with_name(f"{src.stem}_sun.json") if (src and ext == ".obj") else None)

        flags = {opt.partition("=")[0] for opt in raw_argv if opt.startswith("--")}
        sky_flags = {"--sky-strength", "--sun-elevation", "--sun-rotation", "--sun"}
        angles = _load_sun_angles(sun_path, explicit=bool(args.sun)) if sun_path and sun_path.is_file() and not args.no_sky else None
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
            bounds = _scene_bounds(bpy, sc, Vector, include_hidden=False)
            if not args.no_sky and flags & sky_flags:
                _setup_sky_world(bpy, sc, elevation, rotation, args.sky_strength)
            if args.save_blend:
                save_copy = bool(not (active and _same_file(args.save_blend, active)))
                _save_scene(bpy, args.save_blend, copy=save_copy)
            return _scene_summary(bpy, sc, src, args, bounds)

        if args.eye and args.target:
            aspect = _set_custom_camera(bpy, sc, parse_vec3(args.eye), parse_vec3(args.target), args.fov, Matrix, Vector)
        else:
            aspect = _select_camera(sc, args.camera, imported)
        need_bird = not args.eye and (args.camera.strip().lower() == "birdseye" or sc.camera is None)
        bounds = _scene_bounds(bpy, sc, Vector, include_hidden=False, framing=True, birdseye=need_bird)
        # Keep wire-only models usable for editing without promising a visible PNG.
        if need_bird and bounds[0] is None and not args.output:
            bounds = _scene_bounds(bpy, sc, Vector, include_hidden=False, framing=True)
        bounds_min, bounds_max = bounds
        if need_bird and bounds_min is None:
            raise ValueError("Bird's-eye framing requires geometry bounds")
        # Auto-detected OBJ sunlight belongs to a fresh import. Picking a camera
        # or rendering an append must not replace the artist's existing world.
        preserve_world = is_blend or (live and not replace_scene)
        if not args.no_sky and (not preserve_world or flags & sky_flags):
            _setup_sky_world(bpy, sc, elevation, rotation, args.sky_strength)
        elif not preserve_world and sc.world is None:
            w = bpy.data.worlds.new("World")
            if w.node_tree is None:
                w.use_nodes = True
            # The default node name follows the user's Blender interface language.
            background = next(n for n in w.node_tree.nodes if n.bl_idname == "ShaderNodeBackground")
            background.inputs["Strength"].default_value = 0.3
            sc.world = w

        device_used = _configure_render(bpy, sc, args.engine, args.samples, args.width, args.height,
                                        aspect, args.exposure, restore_prefs=restore_prefs)

        if need_bird:
            _ensure_birdseye_camera(bpy, sc, bounds_min, bounds_max, Matrix, Vector)
        _apply_camera_clipping(sc, bounds_min, bounds_max, Vector)

        # Default .blend renders retain the original edit. An explicit camera or
        # freshly synthesized Auto_Birdseye requests that 3D view for the still only.
        # Render BEFORE saving --save-blend so a render failure never leaves a
        # mutated .blend on disk or overwrites the artist's open file.
        camera_view = bool(args.eye or args.camera.strip().lower() != "auto" or imported or need_bird)
        check_blend = _watch_output(args.save_blend) if args.save_blend and args.output else None

        def save_configured_scene():
            if check_blend:
                check_blend()
            save_copy = bool(live and not replace_scene and not (active and _same_file(args.save_blend, active)))
            _save_scene(bpy, args.save_blend, copy=save_copy)

        rendered_size = None
        if args.output:
            rendered_size = _render_png(bpy, sc, args.output, camera_view=camera_view,
                                        save_scene=save_configured_scene if args.save_blend else None)
        elif args.save_blend:
            save_configured_scene()
        return _scene_summary(bpy, sc, src, args, bounds, device_used, rendered_size)
    except Exception:
        if live_append_snap is not None:
            _restore_live_append_state(bpy, live_append_snap)
        raise
    finally:
        if restore_prefs is not None:
            restore_prefs.close()


def _start_empty_file(bpy):
    # File > New with the factory startup data, but keep the loaded preferences.
    # read_factory_settings would also reset preferences and reload every add-on,
    # which in a Live session disables the MCP add-on that is running this code.
    _require_finished(bpy.ops.wm.read_homefile(use_empty=True, use_factory_startup=True), "start an empty file")


def _require_finished(status, operation):
    if "FINISHED" not in status:
        raise RuntimeError(f"Failed to {operation}: {status}")


def _check_writable_parent(path: Path) -> None:
    cur = path.parent
    while not cur.exists():
        parent = cur.parent
        if parent == cur:
            break
        cur = parent
    if cur.exists() and not os.access(cur, os.W_OK | os.X_OK):
        raise PermissionError(f"Output directory is not writable: {cur}")


def _save_scene(bpy, path, *, copy: bool = False):
    path = _check_no_nondir_parent_traversal(path)
    if path.is_symlink():
        raise ValueError(f"Output path must not be a symlink: {path}")
    parent = path.parent.resolve()
    parent.mkdir(parents=True, exist_ok=True)
    path = parent / path.name
    _require_finished(bpy.ops.wm.save_as_mainfile(filepath=str(path), copy=copy), f"save {path}")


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
        "samples": sc.cycles.samples if cycles else (
            sc.eevee.taa_render_samples if sc.render.engine in EEVEE_ENGINES else None
        ),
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
    if not all(math.isfinite(c) for vec in (eye, target, up) for c in vec):
        raise ValueError("Camera eye, target, or up overflows float32 precision")
    if not all(math.isfinite(c) for c in up) or not math.isfinite(up.length) or up.length < 1e-6:
        raise ValueError("Camera up vector collapses or overflows in float32 precision")
    diff = target - eye
    if not all(math.isfinite(c) for c in diff) or not math.isfinite(diff.length) or diff.length < 1e-6:
        raise ValueError("Camera eye and target collapse or overflow in float32 precision; use distinct finite points")
    f = diff.normalized()
    r = f.cross(up)
    if not all(math.isfinite(c) for c in r) or not math.isfinite(r.length):
        raise ValueError("Camera orientation overflows float32 precision")
    if r.length < 1e-6:
        fallback = Vector((1.0, 0.0, 0.0)) if abs(f.y) > 0.9 else Vector((0.0, 1.0, 0.0))
        r = f.cross(fallback)
    if not all(math.isfinite(c) for c in r) or not math.isfinite(r.length) or r.length < 1e-6:
        raise ValueError("Camera orientation overflows or collapses in float32 precision")
    r.normalize()
    u = r.cross(f)
    if not all(math.isfinite(c) for vec in (f, r, u) for c in vec):
        raise ValueError("Camera basis overflows float32 precision")
    obj.matrix_world = Matrix((
        (r.x, u.x, -f.x, eye.x),
        (r.y, u.y, -f.y, eye.y),
        (r.z, u.z, -f.z, eye.z),
        (0.0, 0.0, 0.0, 1.0),
    ))


def _load_cameras(bpy, sc, cams_path: Path, Matrix, Vector):
    cameras = json.loads(cams_path.read_text(encoding="utf-8"), parse_constant=_reject_nonfinite_json)
    if not isinstance(cameras, list):
        raise ValueError(f"Camera JSON must be a list of camera objects: {cams_path}")
    imported = []
    for idx, c in enumerate(cameras):
        if not isinstance(c, dict):
            raise ValueError(f"Camera entry #{idx} must be a JSON object")
        name = c.get("name")
        if not isinstance(name, str) or not name.strip():
            raise ValueError(f"Camera entry #{idx} must have a non-empty string 'name'")
        if "eye" not in c or "target" not in c:
            raise ValueError(f"Camera {name!r} requires 'eye' and 'target' vectors")
        eye_v = c["eye"]
        tgt_v = c["target"]
        up_v = c.get("up") if c.get("up") is not None else (0.0, 0.0, 1.0)
        for label, vec in (("eye", eye_v), ("target", tgt_v), ("up", up_v)):
            if not isinstance(vec, (list, tuple)) or len(vec) != 3 or not all(
                isinstance(x, (int, float)) and not isinstance(x, bool) and math.isfinite(x) for x in vec
            ):
                raise ValueError(f"Camera {name!r} has invalid {label} vector")
        if math.dist(eye_v, tgt_v) <= 1e-6:
            raise ValueError(f"Camera {name!r} eye and target must be distinct points")
        if math.hypot(up_v[0], up_v[1], up_v[2]) <= 1e-6:
            raise ValueError(f"Camera {name!r} up vector must be non-zero")
        _validate_f32_camera_pose(
            (eye_v[0] / 1000.0, eye_v[1] / 1000.0, eye_v[2] / 1000.0),
            (tgt_v[0] / 1000.0, tgt_v[1] / 1000.0, tgt_v[2] / 1000.0),
            up_v,
        )
        persp = c.get("perspective", True)
        if not isinstance(persp, bool):
            raise ValueError(f"Camera {name!r} 'perspective' must be a boolean")
        data = bpy.data.cameras.new(name)
        data.sensor_fit = "VERTICAL"
        if persp:
            fov = c.get("fov")
            if fov is None:
                fov = 38.0
            if not (isinstance(fov, (int, float)) and not isinstance(fov, bool) and math.isfinite(fov) and 0.0 < fov < 180.0):
                raise ValueError(f"Camera {name!r} FOV must be finite and in (0, 180)")
            data.angle_y = math.radians(fov)
        else:
            hm = c.get("height_mm")
            if hm is not None and not (isinstance(hm, (int, float)) and not isinstance(hm, bool) and math.isfinite(hm) and hm > 0.0):
                raise ValueError(f"Camera {name!r} height_mm must be finite and positive")
            data.type = "ORTHO"
            data.ortho_scale = (hm or 10000.0) / 1000.0
        cam = bpy.data.objects.new(name, data)
        aspect = c.get("aspect")
        if aspect is not None and not (isinstance(aspect, (int, float)) and not isinstance(aspect, bool) and math.isfinite(aspect) and aspect > 0.0):
            raise ValueError(f"Camera {name!r} aspect must be finite and positive")
        cam["_su_aspect"] = aspect or 1.7778
        sc.collection.objects.link(cam)
        _look_at(
            cam,
            Vector((eye_v[0] / 1000.0, eye_v[1] / 1000.0, eye_v[2] / 1000.0)),
            Vector((tgt_v[0] / 1000.0, tgt_v[1] / 1000.0, tgt_v[2] / 1000.0)),
            Vector(up_v),
            Matrix,
            Vector,
        )
        imported.append((name, cam))
    return imported


def _load_lights(bpy, sc, lights_path: Path) -> None:
    lights = json.loads(lights_path.read_text(encoding="utf-8"), parse_constant=_reject_nonfinite_json)
    if not isinstance(lights, list):
        raise ValueError("Lights JSON must be a list of light objects")
    if not lights:
        return
    # Collection names are file-wide. Reusing one could edit a different scene.
    coll = bpy.data.collections.new("LT lights")
    sc.collection.children.link(coll)
    for i, lt in enumerate(lights):
        if not isinstance(lt, dict):
            raise ValueError(f"Light entry {i} must be an object")
        tag = lt.get("tag")
        if not isinstance(tag, str) or not tag.strip():
            raise ValueError(f"Light entry {i} requires a non-empty string 'tag'")
        ps = lt.get("plan_size")
        ctr = lt.get("center")
        bottom = lt.get("bottom")
        yaw = lt.get("yaw", 0.0)
        if not (isinstance(ps, (list, tuple)) and len(ps) == 2 and all(
            isinstance(x, (int, float)) and not isinstance(x, bool) and math.isfinite(x) and x >= 0 for x in ps
        )):
            raise ValueError(f"Light entry {i} has invalid plan_size")
        if not (isinstance(ctr, (list, tuple)) and len(ctr) >= 2 and all(
            isinstance(x, (int, float)) and not isinstance(x, bool) and math.isfinite(x) for x in ctr[:3]
        )):
            raise ValueError(f"Light entry {i} has invalid center")
        if not (isinstance(bottom, (int, float)) and not isinstance(bottom, bool) and math.isfinite(bottom)):
            raise ValueError(f"Light entry {i} has invalid bottom")
        if not (isinstance(yaw, (int, float)) and not isinstance(yaw, bool) and math.isfinite(yaw)):
            raise ValueError(f"Light entry {i} has invalid yaw")
        d = bpy.data.lights.new(f"{tag} {i + 1}", "AREA")
        d.shape = "RECTANGLE"
        d.size = max(ps[0] / 1000.0, 0.05)
        d.size_y = max(ps[1] / 1000.0, 0.05)
        d.energy = 20.0
        d.color = (1.0, 0.93, 0.84)
        ob = bpy.data.objects.new(d.name, d)
        ob.location = (ctr[0] / 1000.0, ctr[1] / 1000.0, bottom / 1000.0 - 0.005)
        ob.rotation_euler = (0.0, 0.0, math.radians(yaw))
        if hasattr(ob, "visible_camera"):
            ob.visible_camera = False
        coll.objects.link(ob)


def _render_objects(roots, visible=None):
    # A link through any enabled collection path is enough. Viewport hiding
    # alone does not exclude a mesh or a collection instance from a render.
    pending = list(roots)
    objects = set()
    while pending:
        node = pending.pop()
        # View layers expose LayerCollection, instancers expose Collection.
        collection = getattr(node, "collection", node)
        if getattr(node, "exclude", False) or collection.hide_render:
            continue
        if visible is not None:
            visible.add(collection)
            visible.add(node)
        objects.update(obj for obj in collection.objects if not obj.hide_render)
        pending.extend(node.children)
    return objects


def _match_render_visibility(collections, objects, restore):
    # Python exposes a viewport graph. Match the render switches only while
    # measuring, including render-only collections and instanced children.
    def change(target, key, value):
        old = getattr(target, key)
        if value != old:
            setattr(target, key, value)
            restore.callback(setattr, target, key, old)

    for node in collections:
        change(node, "hide_viewport", False)
    for obj in objects:
        change(obj, "hide_viewport", False)
        for mod in obj.modifiers:
            change(mod, "show_viewport", mod.show_render)


def _scene_bounds(bpy, sc, Vector, *, include_hidden, framing=False, birdseye=False):
    from mathutils import Matrix

    geometry = {"MESH", "CURVE", "SURFACE", "FONT", "META", "VOLUME", "CURVES", "POINTCLOUD"}
    low, high = [math.inf] * 3, [-math.inf] * 3

    def include(obj, transform):
        if obj.type not in geometry or (obj.hide_render and not include_hidden):
            return
        if birdseye:
            if not obj.visible_camera or (obj.type == "MESH" and not obj.data.polygons):
                return
            # Measure the evaluated surface. A bare camera rail has bounds,
            # but no faces. Filled 2D outlines and beveled curves have both.
            if obj.type == "CURVE":
                if obj not in curve_surfaces:
                    mesh = obj.to_mesh()
                    try:
                        curve_surfaces[obj] = mesh is None or bool(mesh.polygons)
                    finally:
                        obj.to_mesh_clear()
                if not curve_surfaces[obj]:
                    return
        for corner in obj.bound_box:
            for axis, value in enumerate(transform @ Vector(corner)):
                low[axis] = min(low[axis], value)
                high[axis] = max(high[axis], value)

    def world_matrix(obj):
        # A viewport-disabled object's cached world matrix can be identity
        # after reopening the file. Read its saved transform without unhiding it.
        if obj.is_evaluated or obj.parent_type != "OBJECT":
            return obj.matrix_world
        if obj.parent is None:
            return obj.matrix_basis
        parent = obj.parent.evaluated_get(graph)
        return world_matrix(parent) @ obj.matrix_parent_inverse @ obj.matrix_basis

    # A viewport graph can omit a renderable instancer or include a disabled
    # child collection. Walk collection placements using their saved offsets.
    members = {}
    visible = set() if framing else None

    def collection_members(source):
        if source not in members:
            # Only skip actual collection members in the graph below. Geometry
            # Nodes can generate extra instances inside the same placement.
            listed = set(source.all_objects)
            for child in tuple(listed):
                if child.instance_type == "COLLECTION" and child.instance_collection:
                    listed.update(collection_members(child.instance_collection)[1])
            members[source] = (_render_objects([source], visible), listed)
        return members[source]

    def include_object(original, placement=None):
        obj = original.evaluated_get(graph)
        transform = world_matrix(obj)
        if placement is not None:
            transform = placement @ transform
        include(obj, transform)
        source = original.instance_collection
        if not include_hidden and original.instance_type == "COLLECTION" and source:
            if birdseye and not obj.visible_camera:
                return
            origin = transform @ Matrix.Translation(-source.instance_offset)
            for child in collection_members(source)[0]:
                include_object(child, origin)

    layers = ([bpy.context.view_layer] if include_hidden or sc.render.use_single_layer
              else [v for v in sc.view_layers if v.use])
    by_layer = [(layer, sc.objects if include_hidden else _render_objects([layer.layer_collection], visible))
                for layer in layers]
    with ExitStack() as restore:
        if framing:
            all_objects = set()
            for layer, objects in by_layer:
                restore.callback(layer.update)
                all_objects.update(objects)
            for obj in all_objects:
                if obj.instance_type == "COLLECTION" and obj.instance_collection:
                    collection_members(obj.instance_collection)
            for children, _ in members.values():
                all_objects.update(children)
            _match_render_visibility(visible, all_objects, restore)
        for layer, objects in by_layer:
            # An object excluded in the active layer can belong to another
            # enabled layer. Use the graph of the layer being measured.
            layer.update()
            graph = layer.depsgraph
            curve_surfaces = {}
            for original in objects:
                include_object(original)
            for item in graph.object_instances:
                if not item.is_instance:
                    continue
                if not include_hidden and item.parent:
                    parent = item.parent.original
                    if parent not in objects or (birdseye and not item.parent.visible_camera):
                        continue
                    if (parent.instance_type == "COLLECTION" and parent.instance_collection
                            and item.object.original in collection_members(parent.instance_collection)[1]):
                        continue
                include(item.object, item.matrix_world)
    return (Vector(low), Vector(high)) if low[0] != math.inf else (None, None)


def _bounds_corners(bmin, bmax, Vector):
    return (Vector((x, y, z)) for x in (bmin.x, bmax.x)
            for y in (bmin.y, bmax.y) for z in (bmin.z, bmax.z))


def _ensure_birdseye_camera(bpy, sc, bmin, bmax, Matrix, Vector) -> None:
    if bmin is None:
        raise ValueError("Bird's-eye framing requires geometry bounds")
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
    near = min(cam.data.clip_start, max(0.05, min(0.5, diag * 0.0005)))
    far = max(cam.data.clip_end, 1000.0, diag * 10.0)
    if bmin is not None:
        # Orthographic and perspective cameras both look down local -Z.
        eye = cam.matrix_world.translation
        forward = -cam.matrix_world.to_3x3().col[2].normalized()
        depths = [(corner - eye).dot(forward) for corner in _bounds_corners(bmin, bmax, Vector)]
        # Leave room for close-ups and retain an artist's nearer clipping plane.
        first = min(depths)
        if first > 0:
            near = min(near, first * 0.5)
        else:
            near = min(near, max(0.001, diag * 0.0005))
        far = max(far, max(depths) * 1.01)
    cam.data.clip_start = near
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


def _set_render_engine(sc, engine: str) -> str:
    """Set Blender render engine, transparently mapping EEVEE between 4.5 LTS (BLENDER_EEVEE_NEXT) and 5.x (BLENDER_EEVEE)."""
    if engine in EEVEE_ENGINES:
        alt = "BLENDER_EEVEE_NEXT" if engine == "BLENDER_EEVEE" else "BLENDER_EEVEE"
        candidates = (engine, alt)
    else:
        candidates = (engine,)
    last_err = None
    for cand in candidates:
        try:
            sc.render.engine = cand
            return sc.render.engine
        except TypeError as exc:
            last_err = exc
    raise ValueError(f"Unsupported render engine {engine!r}") from last_err


def _configure_render(bpy, sc, engine: str, samples: int, width: int, height: int | None, aspect,
                      exposure: float, *, restore_prefs: ExitStack | None = None) -> str:
    resolved_engine = _set_render_engine(sc, engine)
    device_used = "CPU"
    if resolved_engine == "CYCLES":
        sc.cycles.samples = samples
        sc.cycles.use_adaptive_sampling = True
        sc.cycles.adaptive_threshold = 0.02 if samples >= 64 else 0.05
        sc.cycles.use_denoising = True
        try:
            prefs = bpy.context.preferences.addons["cycles"].preferences
            if restore_prefs is not None:
                # Live renders may choose a GPU backend for this scene, but the backend
                # and device switches belong to the whole Blender session.
                restore_prefs.callback(setattr, prefs, "compute_device_type", prefs.compute_device_type)
            enabled_snapshot = None
            selected_backend = None
            selected_devs = []
            for backend in _preferred_cycles_backends():
                try:
                    prefs.compute_device_type = backend
                    prefs.refresh_devices()
                except Exception:
                    continue
                if restore_prefs is not None and enabled_snapshot is None:
                    # Device discovery can reallocate the RNA collection.
                    enabled_snapshot = {(d.type, d.id): d.use for d in prefs.devices}

                    @restore_prefs.callback
                    def restore_devices(_enabled=enabled_snapshot):
                        for device in prefs.devices:
                            key = (device.type, device.id)
                            if key in _enabled:
                                device.use = _enabled[key]

                devs = [d for d in prefs.devices if d.type == backend]
                if devs:
                    selected_backend = backend
                    selected_devs = devs
                    break
            if selected_backend and selected_devs:
                for d in prefs.devices:
                    d.use = d.type == selected_backend
                sc.cycles.device = "GPU"
                device_used = f"{selected_backend}:{selected_devs[0].name}"
            else:
                sc.cycles.device = "CPU"
        except Exception:
            sc.cycles.device = "CPU"
    elif resolved_engine in EEVEE_ENGINES:
        sc.eevee.taa_render_samples = samples
        if hasattr(sc.eevee, "use_raytracing"):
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


def run(input_path: str | Path | None = None, *, replace_scene: bool = False, **kwargs) -> dict:
    """In-Blender entry point (for live blender-mcp execute_blender_code calls)."""
    if not isinstance(replace_scene, bool):
        raise ValueError("Option 'replace_scene' must be a boolean")
    ns = parse_args([])
    defaults = vars(parse_args([]))
    ns.input = Path(input_path) if input_path else None
    for path_key in ("output", "save_blend"):
        if kwargs.get(path_key) is not None:
            kwargs[path_key] = _parse_output_path(kwargs[path_key])
    for path_key in ("cameras", "lights", "sun"):
        if kwargs.get(path_key) is not None:
            kwargs[path_key] = Path(kwargs[path_key])
    raw_argv = []
    for k, v in kwargs.items():
        if k == "self_test" or not hasattr(ns, k):
            raise ValueError(f"Unknown option {k!r}")
        if k == "input":
            ns.input = Path(v) if v is not None else None
            continue
        if isinstance(defaults[k], bool) and not isinstance(v, bool):
            raise ValueError(f"Option {k!r} must be a boolean")
        setattr(ns, k, v)
        # Do not synthesize explicit CLI flags for unset `None` or false-default bool kwargs;
        # otherwise live replace_scene=False calls would clobber the artist's world/render settings.
        if v is None and defaults[k] is None:
            continue
        if isinstance(defaults[k], bool) and v is False and defaults[k] is False:
            continue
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
