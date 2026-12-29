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
        if diff_vis or diff_levels or diff_steps or diff_ocean or adaptive:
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
            divergent_modifiers.append(item)
    render_geometry_may_differ = bool(divergent_modifiers)
    evaluated = obj.evaluated_get(bpy.context.evaluated_depsgraph_get())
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
        out["warning"] = (
            "Viewport and render modifier settings differ; section pass withheld "
            "because viewport evaluation may not match rendered geometry."
        )
    return out


if __name__ == "__main__":
    result = measure(parse(sys.argv[sys.argv.index("--") + 1:]))
    print("@@JSON@@" + json.dumps(result, allow_nan=False, separators=(",", ":")))
