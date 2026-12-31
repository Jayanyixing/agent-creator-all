"""Read evaluated Blender geometry and capture reference-review evidence.

MCP: runpy.run_path(path, init_globals={"PROBE": {"out": "/fresh/path"}})
CLI: blender -b scene.blend --python-exit-code 1 --python scene_probe.py -- --out /fresh/path
No scene saves, preference changes, repairs, or external Python dependencies.
"""
import argparse
import json
import math
import os
from pathlib import Path
import re
import stat
import sys
import unicodedata
import uuid

import bpy
from bpy_extras.object_utils import world_to_camera_view
from mathutils import Vector


MESH_TYPES = {"MESH", "CURVE", "SURFACE", "FONT", "META"}
RENDER_TYPES = MESH_TYPES | {"CURVES", "POINTCLOUD", "VOLUME", "GREASEPENCIL"}
SPEC_KEYS = {"out", "overwrite", "objects", "cameras", "render", "width", "height", "samples", "landmarks"}


def matrix_values(matrix):
    return [list(row) for row in matrix]


def checked_json(value):
    """Fail explicitly on nonfinite geometry instead of emitting invalid JSON."""
    return json.dumps(value, indent=2, allow_nan=False)


def _check_no_nondir_parent_traversal(path: Path) -> None:
    """Reject `<regular_file>/..`, `<regular_file>/child`, and dangling/looped symlinks before `Path.resolve()`."""
    cur = Path("/") if path.is_absolute() else Path.cwd()
    parts = [p for p in path.parts if p not in ("/", os.sep, "", ".")]
    for part in parts:
        if part == "..":
            try:
                st = os.lstat(cur)
            except FileNotFoundError:
                cur = cur.parent
                continue
            except OSError as exc:
                raise ValueError(f"Invalid output path '{cur}': {exc}") from exc
            if stat.S_ISLNK(st.st_mode):
                try:
                    target_st = os.stat(cur)
                except OSError as exc:
                    raise ValueError(f"Output path traverses through dangling symlink parent: {path}") from exc
                if not stat.S_ISDIR(target_st.st_mode):
                    raise ValueError(f"Output path traverses through non-directory parent: {path}")
                canon = Path(os.path.realpath(cur))
                try:
                    os.lstat(canon / "..")
                except OSError as exc:
                    raise ValueError(f"Output path cannot traverse parent '{cur}': {exc}") from exc
                cur = canon.parent
            else:
                if not stat.S_ISDIR(st.st_mode):
                    raise ValueError(f"Output path traverses through non-directory parent: {path}")
                try:
                    os.lstat(cur / "..")
                except OSError as exc:
                    raise ValueError(f"Output path cannot traverse parent '{cur}': {exc}") from exc
                cur = cur.parent
        else:
            try:
                st = os.lstat(cur)
            except FileNotFoundError:
                st = None
            except OSError as exc:
                raise ValueError(f"Invalid output path '{cur}': {exc}") from exc
            if st is not None:
                if stat.S_ISLNK(st.st_mode):
                    try:
                        target_st = os.stat(cur)
                    except OSError as exc:
                        raise ValueError(f"Output path traverses through dangling symlink parent: {path}") from exc
                    if not stat.S_ISDIR(target_st.st_mode):
                        raise ValueError(f"Output path traverses through non-directory parent: {path}")
                elif not stat.S_ISDIR(st.st_mode):
                    raise ValueError(f"Output path traverses through non-directory parent: {path}")
            cur = cur / part
            try:
                cst = os.lstat(cur)
            except FileNotFoundError:
                continue
            except OSError as exc:
                raise ValueError(f"Invalid output path '{cur}': {exc}") from exc
            if stat.S_ISLNK(cst.st_mode):
                try:
                    os.stat(cur)
                except OSError as exc:
                    raise ValueError(f"Output path traverses through dangling symlink: {path}") from exc


def _same_file(a: Path, b: Path) -> bool:
    a, b = a.resolve(), b.resolve()
    if a == b or (a.exists() and b.exists() and a.samefile(b)):
        return True
    if sys.platform == "darwin":
        return unicodedata.normalize("NFC", str(a)).casefold() == unicodedata.normalize("NFC", str(b)).casefold()
    return False


def protect_source(*paths):
    if bpy.data.filepath:
        source = Path(bpy.data.filepath)
        if any(_same_file(path, source) for path in paths):
            raise ValueError("Probe output must not replace the source Blender file.")


def atomic_report(path, report):
    if path.exists() and path.is_dir():
        raise IsADirectoryError(f"Report path is a directory: {path}")
    text = checked_json(report) + "\n"
    pending = path.with_name(f".{path.name}-{uuid.uuid4().hex}.tmp")
    protect_source(path, pending)
    try:
        with pending.open("x", encoding="utf-8") as stream:
            stream.write(text)
        pending.replace(path)
    except BaseException:
        try:
            pending.unlink(missing_ok=True)
        except OSError:
            pass
        raise


def capture_path(out, camera, index):
    safe_name = re.sub(r"[^a-zA-Z0-9_-]+", "_", camera.name).strip("_") or "camera"
    return out / f"{index:02d}-{safe_name}.png"


def count_components(vertex_count, edges):
    parents = list(range(vertex_count))

    def root(vertex):
        while vertex != parents[vertex]:
            parents[vertex] = parents[parents[vertex]]
            vertex = parents[vertex]
        return vertex

    for edge in edges:
        a, b = (root(v) for v in edge.vertices)
        parents[a] = b
    return len({root(v) for v in range(vertex_count)})


def object_world_matrix(obj, depsgraph):
    """Resolve an object's world matrix even when hide_viewport omits it from the viewport depsgraph."""
    evaluated = obj.evaluated_get(depsgraph)
    if evaluated.is_evaluated or evaluated.parent_type != "OBJECT":
        return evaluated.matrix_world.copy()
    if evaluated.parent is None:
        return evaluated.matrix_basis.copy()
    return (
        object_world_matrix(evaluated.parent, depsgraph)
        @ evaluated.matrix_parent_inverse
        @ evaluated.matrix_basis
    )


def _output_has_active_link(out) -> bool:
    if not getattr(out, "is_linked", False):
        return False
    links = getattr(out, "links", ())
    return (not links) or any(
        not getattr(lk, "is_muted", False) and getattr(lk, "is_valid", True)
        for lk in links
    )


def _nodes_tree_uses_is_viewport(node_tree, visited=None) -> bool:
    if node_tree is None:
        return False
    if visited is None:
        visited = set()
    if node_tree in visited:
        return False
    visited.add(node_tree)
    for node in getattr(node_tree, "nodes", ()):
        if getattr(node, "mute", False):
            continue
        if getattr(node, "bl_idname", "") == "GeometryNodeIsViewport" or getattr(node, "type", "") == "IS_VIEWPORT":
            if any(_output_has_active_link(out) for out in getattr(node, "outputs", ())):
                return True
        if getattr(node, "bl_idname", "") == "GeometryNodeGroup" or getattr(node, "type", "") == "GROUP":
            if _nodes_tree_uses_is_viewport(getattr(node, "node_tree", None), visited):
                return True
    return False


def _material_has_true_displacement(mat) -> bool:
    if mat is None:
        return False
    if getattr(mat, "displacement_method", None) not in ("DISPLACEMENT", "BOTH"):
        return False
    nt = getattr(mat, "node_tree", None)
    if nt is None:
        return False
    outputs = []
    if hasattr(nt, "get_output_node"):
        out_node = nt.get_output_node("CYCLES")
        if out_node is not None:
            outputs.append(out_node)
    if not outputs:
        outputs = [
            n for n in getattr(nt, "nodes", ())
            if getattr(n, "type", "") == "OUTPUT_MATERIAL"
            and getattr(n, "target", "ALL") in ("ALL", "CYCLES")
        ]
    for out_node in outputs:
        if getattr(out_node, "mute", False):
            continue
        disp = out_node.inputs.get("Displacement") if hasattr(out_node, "inputs") else None
        if disp and getattr(disp, "is_linked", False):
            links = getattr(disp, "links", ())
            if not links or any(not getattr(lk, "is_muted", False) and getattr(lk, "is_valid", True) for lk in links):
                return True
    return False


def _cycles_displacement_materials(evaluated, converted_mesh=None) -> list[str]:
    seen = set()
    names = []
    slots = list(getattr(evaluated, "material_slots", ()))
    candidates = [slot.material for slot in slots if slot.material is not None]
    if converted_mesh is not None:
        for idx, mat in enumerate(getattr(converted_mesh, "materials", ())):
            if mat is None:
                continue
            if idx < len(slots) and getattr(slots[idx], "link", "DATA") == "OBJECT":
                continue
            candidates.append(mat)
    for mat in candidates:
        key = getattr(mat, "name_full", mat.name)
        if key in seen:
            continue
        seen.add(key)
        if _material_has_true_displacement(mat):
            names.append(key)
    return names


def audit_object(obj, depsgraph):
    evaluated = obj.evaluated_get(depsgraph)
    matrix = object_world_matrix(obj, depsgraph)
    scene_render = depsgraph.scene.render
    is_cycles = scene_render.engine == "CYCLES"
    use_simplify = bool(getattr(scene_render, "use_simplify", False))
    simp_vp = getattr(scene_render, "simplify_subdivision", None)
    simp_ren = getattr(scene_render, "simplify_subdivision_render", None)
    last_render_mod = next((m for m in reversed(obj.modifiers) if m.show_render), None)
    modifiers = []
    for modifier in obj.modifiers:
        item = {"name": modifier.name, "type": modifier.type,
                "show_viewport": modifier.show_viewport, "show_render": modifier.show_render}
        for key in ("levels", "render_levels", "sculpt_levels", "steps", "render_steps",
                    "viewport_resolution", "resolution"):
            if hasattr(modifier, key):
                item[key] = getattr(modifier, key)
        both_active = bool(modifier.show_viewport and modifier.show_render)
        diff_levels = False
        if both_active and "levels" in item and "render_levels" in item:
            eff_vp = min(item["levels"], simp_vp) if (use_simplify and simp_vp is not None) else item["levels"]
            eff_ren = min(item["render_levels"], simp_ren) if (use_simplify and simp_ren is not None) else item["render_levels"]
            if use_simplify:
                item["effective_levels"] = eff_vp
                item["effective_render_levels"] = eff_ren
            diff_levels = eff_vp != eff_ren
        diff_steps = both_active and "steps" in item and "render_steps" in item and item["steps"] != item["render_steps"]
        diff_ocean = (
            both_active
            and "viewport_resolution" in item
            and "resolution" in item
            and item["viewport_resolution"] != item["resolution"]
        )
        adaptive = (
            is_cycles
            and modifier.type == "SUBSURF"
            and modifier.show_render
            and bool(getattr(modifier, "use_adaptive_subdivision", False))
            and modifier == last_render_mod
        )
        if adaptive:
            item["use_adaptive_subdivision"] = True
        gn_is_viewport = (
            both_active
            and modifier.type == "NODES"
            and _nodes_tree_uses_is_viewport(getattr(modifier, "node_group", None))
        )
        if gn_is_viewport:
            item["uses_is_viewport"] = True
        item["viewport_render_divergence"] = (
            modifier.show_viewport != modifier.show_render
            or diff_levels
            or diff_steps
            or diff_ocean
            or adaptive
            or gn_is_viewport
        )
        modifiers.append(item)
    displacement_materials = _cycles_displacement_materials(evaluated) if is_cycles else []
    data = getattr(obj, "data", None)
    data_divergence = {}
    if data is not None:
        if obj.type in ("CURVE", "SURFACE", "FONT"):
            ru = getattr(data, "resolution_u", None)
            rru = getattr(data, "render_resolution_u", None)
            if ru is not None and rru is not None and rru > 0 and rru != ru:
                data_divergence["resolution_u"] = ru
                data_divergence["render_resolution_u"] = rru
            if obj.type == "SURFACE":
                rv = getattr(data, "resolution_v", None)
                rrv = getattr(data, "render_resolution_v", None)
                if rv is not None and rrv is not None and rrv > 0 and rrv != rv:
                    data_divergence["resolution_v"] = rv
                    data_divergence["render_resolution_v"] = rrv
        elif obj.type == "META":
            res = getattr(data, "resolution", None)
            rres = getattr(data, "render_resolution", None)
            if res is not None and rres is not None and abs(float(res) - float(rres)) > 1e-9:
                data_divergence["resolution"] = float(res)
                data_divergence["render_resolution"] = float(rres)
    result = {
        "name": obj.name_full, "type": obj.type,
        "library": obj.library.filepath if obj.library else None,
        "matrix_world": matrix_values(matrix),
        "local_location": list(obj.location), "local_scale": list(obj.scale),
        "local_rotation_mode": obj.rotation_mode,
        "local_rotation_quaternion": list(obj.rotation_quaternion),
        "local_rotation_euler": list(obj.rotation_euler),
        "local_rotation_axis_angle": list(obj.rotation_axis_angle),
        "world_determinant": matrix.to_3x3().determinant(),
        "hide_render": obj.hide_render, "hide_viewport": obj.hide_viewport,
        "visible_in_view_layer": obj.visible_get(), "modifiers": modifiers,
        "render_geometry_may_differ": (
            any(m["viewport_render_divergence"] for m in modifiers)
            or bool(data_divergence)
            or bool(displacement_materials)
        ),
    }
    if data_divergence:
        result["data_resolution_divergence"] = data_divergence
    if displacement_materials:
        result["displacement_materials"] = displacement_materials
    if obj.type not in MESH_TYPES:
        result["geometry"] = {"status": "not_audited", "reason": "Object type is not supported for mesh conversion."}
        return result
    # A viewport-disabled object can be absent from the graph. Blender then
    # returns the original mesh, silently dropping modifiers such as Array.
    if not evaluated.is_evaluated:
        result["geometry"] = {"status": "not_audited", "reason": "Object is not evaluated in the active viewport dependency graph."}
        return result
    mesh = None
    try:
        mesh = evaluated.to_mesh()
        if mesh is None:
            result["geometry"] = {"status": "not_audited", "reason": "Evaluated object produced no mesh."}
            return result
        if is_cycles:
            displacement_materials = _cycles_displacement_materials(evaluated, converted_mesh=mesh)
            if displacement_materials:
                result["displacement_materials"] = displacement_materials
                result["render_geometry_may_differ"] = True
        mesh.calc_loop_triangles()
        vertices = [matrix @ vertex.co for vertex in mesh.vertices]
        bounds = ([min(v[i] for v in vertices) for i in range(3)],
                  [max(v[i] for v in vertices) for i in range(3)]) if vertices else (None, None)
        dimensions = [bounds[1][i] - bounds[0][i] for i in range(3)] if vertices else [0, 0, 0]
        area_epsilon = max(sum(d * d for d in dimensions) * 1e-12, 1e-20)
        edge_faces = [0] * len(mesh.edges)
        edge_directions = [0] * len(mesh.edges)
        for polygon in mesh.polygons:
            loops = list(polygon.loop_indices)
            for index, loop_index in enumerate(loops):
                loop = mesh.loops[loop_index]
                a = loop.vertex_index
                b = mesh.loops[loops[(index + 1) % len(loops)]].vertex_index
                edge_faces[loop.edge_index] += 1
                edge_directions[loop.edge_index] += 1 if a < b else -1
        face_areas = [0.0] * len(mesh.polygons)
        # A nearby origin reduces cancellation for objects far from the world origin.
        origin = vertices[0] if vertices else Vector((0, 0, 0))
        signed_volume = 0.0
        for triangle in mesh.loop_triangles:
            a, b, c = (vertices[index] for index in triangle.vertices)
            face_areas[triangle.polygon_index] += (b - a).cross(c - a).length * 0.5
            signed_volume += (a - origin).dot((b - origin).cross(c - origin)) / 6.0
        loose = sum(n == 0 for n in edge_faces)
        boundary = sum(n == 1 for n in edge_faces)
        overfull = sum(n > 2 for n in edge_faces)
        inconsistent = sum(n == 2 and direction != 0 for n, direction in zip(edge_faces, edge_directions))
        degenerate = sum(area <= area_epsilon for area in face_areas)
        closed = bool(mesh.polygons) and all(n == 2 for n in edge_faces)
        volume_applicable = closed and not inconsistent and not degenerate
        result["geometry"] = {
            "status": "audited", "space": "world", "evaluation_mode": depsgraph.mode,
            "bounds_min": bounds[0], "bounds_max": bounds[1], "dimensions": dimensions,
            "vertices": len(mesh.vertices), "edges": len(mesh.edges),
            "faces": len(mesh.polygons), "triangles": len(mesh.loop_triangles),
            "zero_area_faces": degenerate, "zero_area_threshold_world_squared": area_epsilon,
            "loose_edges": loose, "boundary_edges": boundary,
            "edges_with_more_than_two_faces": overfull,
            "nonmanifold_edges": loose + boundary + overfull,
            "inconsistently_wound_edges": inconsistent,
            "connected_components": count_components(len(mesh.vertices), mesh.edges),
            "edge_closed": closed,
            "signed_volume_world_cubed": signed_volume if volume_applicable else None,
            "volume_qualification": (
                "Algebraic volume of an edge-closed, consistently wound mesh; self-intersections, "
                "vertex manifoldness, overlapping components and physical validity are not checked. "
                "Negative scale or reversed winding can change its sign."
                if volume_applicable else "Volume omitted: mesh is empty, open, nonmanifold at edges, inconsistently wound, or has near-zero-area faces."),
        }
        return result
    finally:
        if mesh is not None:
            evaluated.to_mesh_clear()


def resolve_scene_object(scene, name):
    """Resolve an object by exact `name_full`, or bare `name` when unambiguous in `scene.objects`."""
    exact_full = [obj for obj in scene.objects if obj.name_full == name]
    if len(exact_full) == 1:
        return exact_full[0]
    by_name = [obj for obj in scene.objects if obj.name == name]
    if len(by_name) == 1:
        return by_name[0]
    if len(by_name) > 1:
        choices = ", ".join(sorted(obj.name_full for obj in by_name))
        raise ValueError(f"Ambiguous object name {name!r}; specify full name ({choices}).")
    return None


def validate_spec(spec, scene):
    if not isinstance(spec, dict):
        raise ValueError("PROBE must be a dictionary.")
    if set(spec) - SPEC_KEYS:
        raise ValueError("Unknown PROBE keys: " + ", ".join(sorted(set(spec) - SPEC_KEYS)))
    if not spec.get("out"):
        raise ValueError("An output directory is required.")
    for key in ("render", "overwrite"):
        if key in spec and not isinstance(spec[key], bool):
            raise ValueError(f"{key} must be true or false.")
    for key in ("width", "height"):
        if key in spec and (type(spec[key]) is not int or not (4 <= spec[key] <= 65536)):
            raise ValueError(f"{key} must be an integer between 4 and 65536.")
    if "samples" in spec and (type(spec["samples"]) is not int or spec["samples"] < 1):
        raise ValueError("samples must be a positive integer.")
    for key in ("objects", "cameras"):
        if key in spec and (not isinstance(spec[key], list) or not spec[key] or
                            any(not isinstance(name, str) for name in spec[key])):
            raise ValueError(f"{key} must be a nonempty list of names when provided.")
    active_objects = set(bpy.context.view_layer.objects)
    names = spec.get("objects")
    if names:
        objects = []
        unknown = []
        for name in names:
            resolved = resolve_scene_object(scene, name)
            if resolved is None:
                unknown.append(name)
            else:
                objects.append(resolved)
        if unknown:
            raise ValueError("Unknown object names: " + ", ".join(unknown))
    else:
        objects = list(bpy.context.view_layer.objects)
    unavailable = [obj.name_full for obj in objects if obj not in active_objects]
    if unavailable:
        raise ValueError("Objects excluded from active view layer: " + ", ".join(unavailable))
    cameras = []
    if spec.get("render", True):
        if "cameras" in spec:
            cameras = [resolve_scene_object(scene, name) for name in spec["cameras"]]
        else:
            cameras = [scene.camera]
        if any(camera is None or camera.type != "CAMERA" for camera in cameras):
            raise ValueError("Every capture needs a valid scene camera; provide cameras or set the active camera.")
        if any(camera.data.type not in {"PERSP", "ORTHO"} for camera in cameras):
            raise ValueError("Only perspective and orthographic cameras are supported.")
        if scene.render.use_border or scene.render.use_crop_to_border:
            raise ValueError("Disable render borders/cropping before capture; full-frame projection is required.")
    landmarks = spec.get("landmarks", [])
    if not isinstance(landmarks, list):
        raise ValueError("landmarks must be a list.")
    seen = set()
    resolved_landmarks = []
    for landmark in landmarks:
        if not isinstance(landmark, dict) or set(landmark) != {"name", "object", "point"}:
            raise ValueError("Each landmark requires exactly name, object, point.")
        point = landmark["point"]
        if (not isinstance(landmark["name"], str) or not landmark["name"] or landmark["name"] in seen or
                not isinstance(landmark["object"], str) or not isinstance(point, (list, tuple)) or len(point) != 3 or
                any(type(v) not in (int, float) or not math.isfinite(v) for v in point)):
            raise ValueError("Landmarks need unique names, existing objects, and three finite local coordinates.")
        target_obj = resolve_scene_object(scene, landmark["object"])
        if target_obj is None:
            raise ValueError("Landmarks need unique names, existing objects, and three finite local coordinates.")
        if target_obj not in active_objects:
            raise ValueError(f"Landmark object excluded from active view layer: {target_obj.name_full}")
        seen.add(landmark["name"])
        resolved_landmarks.append((landmark, target_obj))
    return objects, cameras, resolved_landmarks


def render_settings(scene):
    render = scene.render
    settings = {
        "engine": render.engine, "resolution": [render.resolution_x, render.resolution_y],
        "resolution_percentage": render.resolution_percentage,
        "pixel_aspect": [render.pixel_aspect_x, render.pixel_aspect_y],
        "film_transparent": render.film_transparent, "file_format": render.image_settings.file_format,
        "color_mode": render.image_settings.color_mode, "color_depth": render.image_settings.color_depth,
        "display_device": scene.display_settings.display_device,
        "view_transform": scene.view_settings.view_transform, "look": scene.view_settings.look,
        "exposure": scene.view_settings.exposure, "gamma": scene.view_settings.gamma,
        "compositing": render.use_compositing, "sequencer": render.use_sequencer,
        "multiview": render.use_multiview,
    }
    if hasattr(scene, "cycles"):
        settings["cycles_samples"] = scene.cycles.samples
        settings["cycles_adaptive_sampling"] = scene.cycles.use_adaptive_sampling
    if hasattr(render.image_settings, "media_type"):
        settings["media_type"] = render.image_settings.media_type
    if render.engine == "BLENDER_WORKBENCH":
        settings["workbench_render_aa"] = scene.display.render_aa
    if render.engine in {"BLENDER_EEVEE", "BLENDER_EEVEE_NEXT"} and hasattr(scene.eevee, "taa_render_samples"):
        settings["eevee_render_samples"] = scene.eevee.taa_render_samples
    return settings


def capture(scene, camera, depsgraph, out, index, resolved_landmarks):
    scene.camera = camera
    bpy.context.view_layer.update()
    evaluated_camera = camera.evaluated_get(depsgraph)
    width, height = scene.render.resolution_x, scene.render.resolution_y
    path = capture_path(out, camera, index)
    projections = []
    for landmark, target_obj in resolved_landmarks:
        world = object_world_matrix(target_obj, depsgraph) @ Vector(landmark["point"])
        ndc = world_to_camera_view(scene, evaluated_camera, world)
        projections.append({
            **landmark, "world": list(world), "ndc": list(ndc),
            "pixel": [ndc.x * width, (1 - ndc.y) * height],
            "in_front_of_camera": ndc.z > 0,
            "inside_frame": 0 <= ndc.x <= 1 and 0 <= ndc.y <= 1,
            "occlusion": "unknown",
        })
    if path.exists() and path.is_dir():
        raise IsADirectoryError(f"Capture path is a directory: {path}")
    # A cancelled render can leave an old image in an overwrite directory.
    # Require both operator completion and a newly named file before publishing.
    pending_path = out / f".{path.stem}-{uuid.uuid4().hex}.png"
    protect_source(path, pending_path)
    scene.render.filepath = str(pending_path)
    try:
        status = bpy.ops.render.render(write_still=True)
        if "FINISHED" not in status:
            raise RuntimeError(f"Blender render did not finish: {sorted(status)}")
        if not pending_path.is_file():
            raise RuntimeError(f"Blender did not produce a fresh image: {pending_path}")
        protect_source(path)
        pending_path.replace(path)
    except BaseException:
        try:
            pending_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise
    # Fetch again after render, which may invalidate evaluated object references.
    evaluated_camera = camera.evaluated_get(bpy.context.evaluated_depsgraph_get())
    return {
        "camera": camera.name, "camera_type": camera.data.type, "image": str(path),
        "resolution": [width, height], "matrix_world": matrix_values(evaluated_camera.matrix_world),
        "projection_matrix": matrix_values(evaluated_camera.calc_matrix_camera(
            bpy.context.evaluated_depsgraph_get(), x=width, y=height,
            scale_x=scene.render.pixel_aspect_x, scale_y=scene.render.pixel_aspect_y)),
        "lens_mm": camera.data.lens, "ortho_scale": camera.data.ortho_scale,
        "clip_start": camera.data.clip_start, "clip_end": camera.data.clip_end,
        "landmarks": projections,
    }


def run(spec):
    scene = bpy.context.scene
    objects, cameras, resolved_landmarks = validate_spec(spec, scene)
    raw_out = Path(spec["out"]).expanduser()
    _check_no_nondir_parent_traversal(raw_out)
    out = raw_out.resolve()
    report_path = out / "scene-probe.json"
    protect_source(report_path, *(capture_path(out, camera, index) for index, camera in enumerate(cameras)))
    out.mkdir(parents=True, exist_ok=spec.get("overwrite", False))
    original_settings = render_settings(scene)
    saved = []
    image_settings_before = None

    def change(owner, key, value):
        saved.append((owner, key, getattr(owner, key)))
        setattr(owner, key, value)

    identity = {
        "schema": "blender-workbench.scene-probe.v1", "blender_version": bpy.app.version_string,
        "source_blend": bpy.data.filepath or None, "source_saved_by_probe": False,
        "run_id": uuid.uuid4().hex, "report": str(report_path), "output_directory": str(out),
    }
    report = {
        **identity, "status": "in_progress",
        "scene": scene.name, "view_layer": bpy.context.view_layer.name, "frame": scene.frame_current,
        "units": {"system": scene.unit_settings.system, "scale_length": scene.unit_settings.scale_length},
        "original_render_settings": original_settings,
        "pixel_convention": "Top-left origin, continuous image-edge coordinates: x=ndc.x*width, y=(1-ndc.y)*height.",
        "landmark_semantics": "Object-local coordinates transformed by evaluated object matrix; not bound to deformed vertices. Occlusion is not tested.",
        "limitations": [
            "Topology is evaluated in the active viewport dependency graph, not the render dependency graph. Render-dependent nodes, modifiers and visibility can differ.",
            "Geometry checks are diagnostics, not CAD validity, manufacturing suitability, intersection or complete manifoldness proof.",
        ], "objects": [], "captures": [],
    }
    # Invalidate any old complete report before capture files can change.
    atomic_report(report_path, {**identity, "status": "in_progress", "captures": []})
    try:
        try:
            depsgraph = bpy.context.evaluated_depsgraph_get()
            report["dependency_graph_mode"] = depsgraph.mode
            instances = sum(1 for item in depsgraph.object_instances if item.is_instance)
            report["instances"] = {"count": instances, "scope": "active view layer", "geometry_audited": False}
            if instances:
                report["limitations"].append(f"{instances} dependency-graph instances are not individually audited; they may still appear in captures.")
            report["objects"] = [audit_object(obj, depsgraph) for obj in objects]
            # Preflight finite audit values before spending time rendering.
            checked_json(report)
            if cameras:
                render = scene.render
                width = spec.get("width", max(1, render.resolution_x * render.resolution_percentage // 100))
                height = spec.get("height", max(1, render.resolution_y * render.resolution_percentage // 100))
                for key, value in (("filepath", render.filepath), ("resolution_x", width), ("resolution_y", height),
                                   ("resolution_percentage", 100), ("film_transparent", True),
                                   ("use_compositing", False), ("use_sequencer", False),
                                   ("use_multiview", False), ("use_file_extension", True)):
                    change(render, key, value)
                if render.resolution_x != width or render.resolution_y != height:
                    raise ValueError(
                        f"Requested resolution {width}x{height} was clamped by Blender to "
                        f"{render.resolution_x}x{render.resolution_y}; use values between 4 and 65536."
                    )
                # Blender 5 separates video and multilayer EXR from still images.
                # Restore the media type first, then the settings it can coerce.
                image = render.image_settings
                image_settings_before = {key: getattr(image, key)
                                         for key in ("media_type", "file_format", "color_mode", "color_depth", "views_format")
                                         if hasattr(image, key)}
                if "media_type" in image_settings_before:
                    image.media_type = "IMAGE"
                for key, value in (("file_format", "PNG"), ("color_mode", "RGBA"), ("color_depth", "8")):
                    setattr(image, key, value)
                change(scene, "camera", scene.camera)
                # Frame evaluation can switch to a timeline camera after the
                # landmarks have already been projected for the requested view.
                for marker in scene.timeline_markers:
                    if marker.camera:
                        change(marker, "camera", None)
                if "samples" in spec:
                    if render.engine == "CYCLES":
                        change(scene.cycles, "samples", spec["samples"])
                    elif render.engine in {"BLENDER_EEVEE", "BLENDER_EEVEE_NEXT"} and hasattr(scene.eevee, "taa_render_samples"):
                        change(scene.eevee, "taa_render_samples", spec["samples"])
                    elif render.engine == "BLENDER_WORKBENCH":
                        requested = str(spec["samples"])
                        options = scene.display.bl_rna.properties["render_aa"].enum_items
                        if requested in options:
                            change(scene.display, "render_aa", requested)
                        else:
                            report["limitations"].append(
                                f"Workbench does not support {requested} samples. Kept render_aa={scene.display.render_aa}.")
                    else:
                        report["limitations"].append("Requested sample override is unsupported by this render engine/version and was not applied.")
                if "objects" in spec:
                    selected = set(objects)
                    for obj in scene.objects:
                        if obj.type in RENDER_TYPES and obj not in selected:
                            change(obj, "hide_render", True)
                report["capture_semantics"] = {
                    "pass": "beauty", "compositor_and_sequencer": "temporarily disabled",
                    "alpha": "filtered_scene_alpha" if "objects" in spec else "scene_alpha",
                    "alpha_qualification": "Alpha includes material transparency and holdouts; it is not an object-ID mask. The object filter hides unselected directly listed renderable objects only; instances are not individually filtered and may remain. Existing collection/selected-object visibility is respected.",
                    "object_subset": spec.get("objects"),
                }
                report["capture_settings"] = render_settings(scene)
                for index, camera in enumerate(cameras):
                    depsgraph = bpy.context.evaluated_depsgraph_get()
                    report["captures"].append(capture(scene, camera, depsgraph, out, index, resolved_landmarks))
        finally:
            if image_settings_before is not None:
                for key, value in image_settings_before.items():
                    setattr(scene.render.image_settings, key, value)
            for owner, key, value in reversed(saved):
                setattr(owner, key, value)
            bpy.context.view_layer.update()
        report["status"] = "complete"
        atomic_report(report_path, report)
    except Exception as error:
        # Keep failure metadata finite even when invalid geometry caused failure.
        atomic_report(report_path, {
            **identity, "status": "failed",
            "error": {"type": type(error).__name__, "message": str(error)},
            "captures": [{"camera": capture["camera"], "image": capture["image"]}
                         for capture in report["captures"]],
            "limitations": ["Only listed captures completed this attempt. Other files may be partial or from an older attempt."],
        })
        raise
    print(checked_json({"report": report["report"], "images": [c["image"] for c in report["captures"]]}))
    return report


def cli():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True)
    parser.add_argument("--objects", nargs="+")
    parser.add_argument("--cameras", nargs="+")
    parser.add_argument("--landmarks", help="JSON file containing a list of named object-local landmarks.")
    parser.add_argument("--no-render", action="store_true")
    parser.add_argument("--overwrite", action="store_true")
    for key in ("width", "height", "samples"):
        parser.add_argument("--" + key, type=int)
    args = parser.parse_args(sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else [])
    spec = {key: value for key, value in vars(args).items() if value is not None and key != "no_render"}
    spec["render"] = not args.no_render
    if args.landmarks:
        lm_raw = args.landmarks
        if not lm_raw or lm_raw.endswith(("/", os.sep, "/.", "/..")) or lm_raw in (".", ".."):
            raise ValueError(f"Landmarks path is not a regular file: {lm_raw!r}")
        lm_path = Path(lm_raw).expanduser()
        if not lm_path.is_file():
            raise ValueError(f"Landmarks path is not a regular file: {lm_raw!r}")
        with open(lm_path, "rb", opener=lambda p, f: os.open(p, f | getattr(os, "O_NONBLOCK", 0))) as fh:
            if not stat.S_ISREG(os.fstat(fh.fileno()).st_mode):
                raise ValueError(f"Landmarks path is not a regular file: {lm_raw!r}")
            lm_text = fh.read().decode("utf-8")
        spec["landmarks"] = json.loads(lm_text)
    return run(spec)


if "PROBE" in globals():
    RESULT = run(PROBE)
elif __name__ == "__main__":
    RESULT = cli()
