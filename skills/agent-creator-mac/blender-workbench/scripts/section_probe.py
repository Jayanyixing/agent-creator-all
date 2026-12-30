"""Sample radial cross sections of an evaluated Blender mesh in its local XY plane."""
import argparse
import json
import math
import sys


def section(radii, heights):
    """Measure rise, deviation from the endpoint chord and sharpest change in slope."""
    if any(z is None for z in heights):
        return None
    rise = [z - heights[0] for z in heights]
    chord = [(r - radii[0]) / (radii[-1] - radii[0]) * rise[-1] for r in radii]
    slopes = [math.degrees(math.atan2(z2 - z1, r2 - r1))
              for r1, r2, z1, z2 in zip(radii, radii[1:], heights, heights[1:])]
    turns = [abs(a - b) for a, b in zip(slopes, slopes[1:])]
    return {"rise": max(rise), "bulge": max(z - c for z, c in zip(rise, chord)),
            "turn_deg": max(turns), "turn_radius": radii[1 + turns.index(max(turns))]}


def parse(args):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--object", required=True)
    parser.add_argument("--center", nargs=2, type=float, required=True, metavar=("X", "Y"))
    parser.add_argument("--radii", nargs="+", type=float, required=True)
    angles = parser.add_mutually_exclusive_group()
    angles.add_argument("--samples", type=int, default=72)
    angles.add_argument("--angles", nargs="+", type=float, help="Degrees from +X towards +Y")
    parser.add_argument("--max-rise", type=float, help="Allowed height above the innermost point")
    parser.add_argument("--max-bulge", type=float, help="Allowed height above the endpoint chord")
    parser.add_argument("--max-turn-deg", type=float, help="Largest allowed turn between adjacent segments")
    opts = parser.parse_args(args)
    opts.limits = {k: vars(opts)["max_" + k] for k in ("rise", "bulge", "turn_deg")
                   if vars(opts)["max_" + k] is not None}
    if opts.samples < 1:
        parser.error("sample count must be positive")
    if not all(math.isfinite(v) for v in [*opts.center, *opts.radii, *(opts.angles or []), *opts.limits.values()]):
        parser.error("all coordinates and limits must be finite")
    if len(opts.radii) < 3 or min(opts.radii) < 0 or opts.radii != sorted(set(opts.radii)):
        parser.error("provide at least three strictly increasing non-negative radii")
    if any(v < 0 for v in opts.limits.values()):
        parser.error("limits must be non-negative")
    return opts


def resolve_view_layer_object(view_layer, name):
    """Resolve an object by exact `name_full`, or bare `name` when unambiguous in `view_layer.objects`."""
    objs = list(view_layer.objects)
    exact_full = [obj for obj in objs if obj.name_full == name]
    if len(exact_full) == 1:
        return exact_full[0]
    by_name = [obj for obj in objs if obj.name == name]
    if len(by_name) == 1:
        return by_name[0]
    if len(by_name) > 1:
        choices = ", ".join(sorted(obj.name_full for obj in by_name))
        raise ValueError(f"Ambiguous object name {name!r}; specify full name ({choices}).")
    return None


def _output_has_active_link(out):
    if not getattr(out, "is_linked", False):
        return False
    links = getattr(out, "links", ())
    return (not links) or any(
        not getattr(lk, "is_muted", False) and getattr(lk, "is_valid", True)
        for lk in links
    )


def _nodes_tree_uses_is_viewport(node_tree, visited=None):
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


def _material_has_true_displacement(mat):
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


def _cycles_displacement_materials(evaluated):
    seen = set()
    names = []
    for slot in getattr(evaluated, "material_slots", ()):
        mat = slot.material
        if mat is None:
            continue
        key = getattr(mat, "name_full", mat.name)
        if key in seen:
            continue
        seen.add(key)
        if _material_has_true_displacement(mat):
            names.append(key)
    return names


def measure(opts):
    import bpy
    if not bpy.app.background:
        raise RuntimeError("Use a separate background Blender process")
    obj = resolve_view_layer_object(bpy.context.view_layer, opts.object)
    if not obj or obj.type != "MESH":
        raise ValueError("Specify one mesh in the active view layer")
    scene_render = bpy.context.scene.render
    is_cycles = scene_render.engine == "CYCLES"
    use_simplify = bool(getattr(scene_render, "use_simplify", False))
    simp_vp = getattr(scene_render, "simplify_subdivision", None)
    simp_ren = getattr(scene_render, "simplify_subdivision_render", None)
    last_render_mod = next((m for m in reversed(obj.modifiers) if m.show_render), None)
    divergent_modifiers = []
    for modifier in obj.modifiers:
        diff_vis = modifier.show_viewport != modifier.show_render
        both_active = bool(modifier.show_viewport and modifier.show_render)
        diff_levels = False
        diff_steps = False
        diff_ocean = False
        eff_vp = None
        eff_ren = None
        if both_active and hasattr(modifier, "levels") and hasattr(modifier, "render_levels"):
            eff_vp = min(modifier.levels, simp_vp) if (use_simplify and simp_vp is not None) else modifier.levels
            eff_ren = min(modifier.render_levels, simp_ren) if (use_simplify and simp_ren is not None) else modifier.render_levels
            diff_levels = eff_vp != eff_ren
        if both_active and hasattr(modifier, "steps") and hasattr(modifier, "render_steps"):
            diff_steps = modifier.steps != modifier.render_steps
        if both_active and hasattr(modifier, "viewport_resolution") and hasattr(modifier, "resolution"):
            diff_ocean = modifier.viewport_resolution != modifier.resolution
        adaptive = (
            is_cycles
            and modifier.type == "SUBSURF"
            and modifier.show_render
            and bool(getattr(modifier, "use_adaptive_subdivision", False))
            and modifier == last_render_mod
        )
        gn_is_viewport = (
            both_active
            and modifier.type == "NODES"
            and _nodes_tree_uses_is_viewport(getattr(modifier, "node_group", None))
        )
        if diff_vis or diff_levels or diff_steps or diff_ocean or adaptive or gn_is_viewport:
            item = {
                "name": modifier.name,
                "type": modifier.type,
                "show_viewport": modifier.show_viewport,
                "show_render": modifier.show_render,
            }
            if hasattr(modifier, "levels"):
                item["levels"] = modifier.levels
            if hasattr(modifier, "render_levels"):
                item["render_levels"] = modifier.render_levels
            if eff_vp is not None and use_simplify:
                item["effective_levels"] = eff_vp
                item["effective_render_levels"] = eff_ren
            if hasattr(modifier, "steps"):
                item["steps"] = modifier.steps
            if hasattr(modifier, "render_steps"):
                item["render_steps"] = modifier.render_steps
            if hasattr(modifier, "viewport_resolution"):
                item["viewport_resolution"] = modifier.viewport_resolution
            if hasattr(modifier, "resolution"):
                item["resolution"] = modifier.resolution
            if adaptive:
                item["use_adaptive_subdivision"] = True
            if gn_is_viewport:
                item["uses_is_viewport"] = True
            divergent_modifiers.append(item)
    evaluated = obj.evaluated_get(bpy.context.evaluated_depsgraph_get())
    displacement_materials = _cycles_displacement_materials(evaluated) if is_cycles else []
    render_geometry_may_differ = bool(divergent_modifiers or displacement_materials)
    if not evaluated.data.polygons:
        raise ValueError("Empty evaluated mesh")
    top = max(p[2] for p in evaluated.bound_box)
    start = top + max(1.0, abs(top) * 0.001)
    angles = opts.angles or [360 * i / opts.samples for i in range(opts.samples)]
    cx, cy = opts.center
    rows = []
    for angle in angles:
        theta = math.radians(angle)
        heights = []
        for r in opts.radii:
            origin = (cx + r * math.cos(theta), cy + r * math.sin(theta), start)
            hit, pos, _, _ = evaluated.ray_cast(origin, (0, 0, -1))
            heights.append(pos.z if hit else None)
        rows.append({"angle_deg": angle, "z": heights, "metrics": section(opts.radii, heights)})
    valid = [row for row in rows if row["metrics"] is not None]
    peaks = {}
    for key in ("rise", "bulge", "turn_deg"):
        if valid:
            worst = max(valid, key=lambda row: row["metrics"][key])
            peaks[key] = {"value": worst["metrics"][key], "angle_deg": worst["angle_deg"]}
    failures = {k: [row["angle_deg"] for row in valid if row["metrics"][k] > v]
                for k, v in opts.limits.items()}
    missing = [row["angle_deg"] for row in rows if row["metrics"] is None]
    accepted = (
        (not render_geometry_may_differ and not missing and not any(failures.values()))
        if opts.limits
        else None
    )
    out = {
        "ok": True,
        "pass": accepted,
        "object": opts.object,
        "space": "object_local",
        "frame": bpy.context.scene.frame_current,
        "center": opts.center,
        "radii": opts.radii,
        "limits": opts.limits,
        "peaks": peaks,
        "missing_deg": missing,
        "exceeded_deg": failures,
        "render_geometry_may_differ": render_geometry_may_differ,
        "sections": rows,
    }
    if divergent_modifiers:
        out["divergent_modifiers"] = divergent_modifiers
    if displacement_materials:
        out["displacement_materials"] = displacement_materials
    if render_geometry_may_differ:
        out["warning"] = (
            "Viewport and render geometry settings differ; section pass withheld "
            "because viewport evaluation may not match rendered geometry."
        )
    return out


if __name__ == "__main__":
    result = measure(parse(sys.argv[sys.argv.index("--") + 1:]))
    print("@@JSON@@" + json.dumps(result, allow_nan=False, separators=(",", ":")))
