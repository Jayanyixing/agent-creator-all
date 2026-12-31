//! MCP tool schemas and annotations for both headless (SketchUpAPI.framework FFI)
//! and enhanced desktop live SketchUp tools.

use serde_json::{json, Value};

pub const HEADLESS_TOOL_NAMES: &[&str] = &[
    "skp_headless_info",
    "skp_headless_extract_thumbnail",
    "skp_headless_scenes",
    "skp_headless_tags_materials",
    "skp_headless_hierarchy",
    "skp_headless_find",
    "skp_headless_export_obj",
    "skp_headless_save_version",
];

pub fn is_headless_tool(name: &str) -> bool {
    HEADLESS_TOOL_NAMES.contains(&name)
}

pub fn headless_tools() -> Vec<Value> {
    let read = json!({ "readOnlyHint": true, "openWorldHint": false });
    let write_destructive =
        json!({ "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false });

    vec![
        json!({
            "name": "skp_headless_info",
            "description": "Headless, strictly read-only (no desktop SketchUp required): read .skp file metadata, exact build version, container ZIP integrity & SHA-256 audit, units, global bounds (mm), entity statistics, active camera, and ShadowInfo (local solar time + sun elevation/azimuth). Returns isError=true if expected_version or container audit fails.",
            "annotations": read,
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to .skp file" },
                    "expected_version": { "type": "string", "description": "Optional version assertion (e.g. '2026', '2021+', 'latest', 'current', 'versionless', '2020', '2018')" },
                    "require_thumbnail": { "type": "boolean", "default": false },
                    "verify_sdk": { "type": "boolean", "default": true, "description": "Open model via SketchUpAPI.framework to verify SDK readability (default: true; false runs container-only audit)" },
                    "bypass_cache": { "type": "boolean", "default": false, "description": "Bypass in-process SDK model cache and force a fresh SketchUpAPI.framework open (default: false)" }
                }
            }
        }),
        json!({
            "name": "skp_headless_extract_thumbnail",
            "description": "Headless (no desktop SketchUp required): safely extract the embedded PNG thumbnail from a 2021+ .skp container to output_path. Refuses overwriting the input .skp (including via symlinks/hardlinks) and defaults to overwrite=false (create-new only).",
            "annotations": write_destructive,
            "inputSchema": {
                "type": "object",
                "required": ["path", "output_path"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to source .skp file" },
                    "output_path": { "type": "string", "description": "Absolute output path for extracted PNG thumbnail (must not alias path)" },
                    "overwrite": { "type": "boolean", "default": false }
                }
            }
        }),
        json!({
            "name": "skp_headless_scenes",
            "description": "Headless (no desktop SketchUp required): list scenes (pages) in a .skp file with active flag, saved flags, hidden tags, and exact camera parameters (mm, FOV, aspect). Supports NFC-safe regex filter.",
            "annotations": read,
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to .skp file" },
                    "filter": { "type": "string", "description": "Optional case-insensitive regex/substring filter on scene name" },
                    "include_camera": { "type": "boolean", "default": true },
                    "include_hidden_tags": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 200 }
                }
            }
        }),
        json!({
            "name": "skp_headless_tags_materials",
            "description": "Headless (no desktop SketchUp required): list all tags (layers with folder paths, visibility, and recursive entity counts), materials (RGBA, opacity, texture dimensions in mm), and optionally component definitions in a .skp file.",
            "annotations": read,
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to .skp file" },
                    "filter": { "type": "string", "description": "Optional case-insensitive regex filter on tag/material/definition name" },
                    "include_definitions": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 200 }
                }
            }
        }),
        json!({
            "name": "skp_headless_hierarchy",
            "description": "Headless (no desktop SketchUp required): C-speed group and component instance hierarchy tree of a .skp file with entity/persistent IDs, tags, hidden/locked flags, child counts, and world bounding boxes (mm).",
            "annotations": read,
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to .skp file" },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": 12, "default": 3 },
                    "max_nodes": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 250 },
                    "include_hidden": { "type": "boolean", "default": true },
                    "include_bounds": { "type": "boolean", "default": true }
                }
            }
        }),
        json!({
            "name": "skp_headless_find",
            "description": "Headless (no desktop SketchUp required): paged recursive entity search across a .skp file by NFC-normalized name, tag, component definition, entity type, hidden state, or 3D bounding box (mm). Follow next_cursor even on empty pages. If truncation_reasons includes max_depth, restart with greater depth to cover skipped branches.",
            "annotations": read,
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to .skp file" },
                    "name": { "type": "string", "description": "Case-insensitive regex match on entity name" },
                    "tag": { "type": "string", "description": "Case-insensitive regex match on tag name" },
                    "definition": { "type": "string", "description": "Case-insensitive regex match on component definition name" },
                    "type": { "type": "string", "enum": ["Group", "ComponentInstance", "SectionPlane", "Face", "Edge"] },
                    "hidden": { "type": "boolean" },
                    "within_bounds_mm": {
                        "type": "array", "items": { "type": "number" }, "minItems": 6, "maxItems": 6,
                        "description": "[min_x, min_y, min_z, max_x, max_y, max_z] in mm"
                    },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": crate::headless::MAX_NESTING, "default": 6 },
                    "cursor": { "type": "string", "description": "Pass next_cursor unchanged with the same model, filters and max_depth." },
                    "max_scan": { "type": "integer", "minimum": 1, "maximum": crate::headless::MAX_SCAN, "default": crate::headless::MAX_SCAN, "description": "New nodes visited per page, including traversed groups and instances." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 100 }
                }
            }
        }),
        json!({
            "name": "skp_headless_export_obj",
            "description": "Headless (no desktop SketchUp required): tessellate a .skp file natively via SketchUpAPI.framework into Blender-ready <name>.obj (meters, Y-up, triangulated, inherited materials & UVs), <name>.mtl + textures, <name>_cameras.json, <name>_lights.json, and <name>_sun.json for direct handoff to scripts/blender_render.py. Cycles or nesting beyond 128 levels abort publication.",
            "annotations": write_destructive,
            "inputSchema": {
                "type": "object",
                "required": ["path", "folder"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to input .skp file" },
                    "folder": { "type": "string", "description": "Absolute output directory (created if missing)" },
                    "name": { "type": "string", "description": "Output base filename without extension (default: .skp stem)" },
                    "scene": { "type": "string", "description": "Optional scene name whose hidden layers/objects determine exported visibility" },
                    "doublesided_faces": { "type": "boolean", "default": false, "description": "Emit back faces as well as front faces" },
                    "export_cameras": { "type": "boolean", "default": true },
                    "export_sun": { "type": "boolean", "default": true },
                    "export_lights": { "type": "boolean", "default": true },
                    "overwrite": { "type": "boolean", "default": false, "description": "Replace this export and remove its previous JSON companions only for explicitly disabled export options." }
                }
            }
        }),
        json!({
            "name": "skp_headless_save_version",
            "description": "Headless (no desktop SketchUp required): convert a .skp file to another SketchUp format version (e.g. '2020', '2018', '2017', '8', '2021'/'current') with optional headless model repair (fix_errors), consistent face orientation (orient_faces), and purge_unused.",
            "annotations": write_destructive,
            "inputSchema": {
                "type": "object",
                "required": ["path", "output_path", "version"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to source .skp file" },
                    "output_path": { "type": "string", "description": "Absolute path to output .skp file" },
                    "version": { "type": "string", "description": "Target SKP format version ('3'..'8', '2013'..'2021', 'current')" },
                    "fix_errors": { "type": "boolean", "default": false },
                    "orient_faces": { "type": "boolean", "default": false },
                    "purge_unused": { "type": "boolean", "default": false },
                    "overwrite": { "type": "boolean", "default": false }
                }
            }
        }),
    ]
}

pub fn desktop_extra_tools() -> Vec<Value> {
    let read = json!({ "readOnlyHint": true, "openWorldHint": false });
    let edit_idem = json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false });
    let destructive =
        json!({ "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false });

    vec![
        json!({
            "name": "ensure_sketchup",
            "description": "Check if SketchUp + SU MCP Bridge is online; if not, launch SketchUp (optionally opening a .skp file directly to bypass the Welcome screen) and wait until the bridge responds.",
            "annotations": edit_idem,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional absolute .skp path to open when launching SketchUp" },
                    "wait_sec": { "type": "integer", "minimum": 2, "maximum": 120, "default": 25 },
                    "app_path": { "type": "string", "description": "Optional path to SketchUp.exe (Windows) or SketchUp.app (macOS); auto-detects latest installed version" }
                }
            }
        }),
        json!({
            "name": "get_hierarchy",
            "description": "Read-only tree of groups and components in the live desktop SketchUp session (does not dirty model or Undo stack).",
            "annotations": read,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "parent_id": { "type": "integer" },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": 8, "default": 2 },
                    "max_nodes": { "type": "integer", "minimum": 1, "maximum": 500, "default": 200 },
                    "include_hidden": { "type": "boolean", "default": true },
                    "include_bounds": { "type": "boolean", "default": true }
                }
            }
        }),
        json!({
            "name": "find_entities",
            "description": "Read-only recursive search for entities in live desktop SketchUp by name, tag, definition, type, hidden state, or 3D bounding box (mm). NFC-normalized.",
            "annotations": read,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "tag": { "type": "string" },
                    "definition": { "type": "string" },
                    "type": { "type": "string", "enum": ["Group", "ComponentInstance", "Face", "Edge", "SectionPlane"] },
                    "hidden": { "type": "boolean" },
                    "within_bounds_mm": { "type": "array", "items": { "type": "number" }, "minItems": 6, "maxItems": 6 },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": 16, "default": 4 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 300, "default": 100 }
                }
            }
        }),
        json!({
            "name": "inspect_entity",
            "description": "Read-only deep inspection of one entity by id in live desktop SketchUp: bounds (local/world mm), origin, scale, manifold/solid volume, child summary, and inner face material coverage.",
            "annotations": read,
            "inputSchema": {
                "type": "object",
                "required": ["entity_id"],
                "properties": {
                    "entity_id": { "type": "integer" },
                    "children_limit": { "type": "integer", "minimum": 0, "maximum": 200, "default": 50 },
                    "include_attributes": { "type": "boolean", "default": false }
                }
            }
        }),
        json!({
            "name": "list_scenes",
            "description": "Read-only list of scenes (pages) in live desktop SketchUp with active flag, camera parameters, saved property flags, and hidden tag count.",
            "annotations": read,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string" },
                    "include_camera": { "type": "boolean", "default": true },
                    "include_hidden_tags": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 200 }
                }
            }
        }),
        json!({
            "name": "manage_scene",
            "description": "Activate (instant, without animation or Undo pollution), create, update, or delete a named SketchUp scene in live desktop SketchUp.",
            "annotations": destructive,
            "inputSchema": {
                "type": "object",
                "required": ["action", "name"],
                "properties": {
                    "action": { "type": "string", "enum": ["activate", "create", "update", "delete"] },
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "flags": {
                        "type": "object",
                        "properties": {
                            "camera": { "type": "boolean" },
                            "hidden_layers": { "type": "boolean" },
                            "hidden_objects": { "type": "boolean" },
                            "shadow_info": { "type": "boolean" },
                            "style": { "type": "boolean" },
                            "section_planes": { "type": "boolean" },
                            "axes": { "type": "boolean" }
                        }
                    }
                }
            }
        }),
        json!({
            "name": "set_camera",
            "description": "Set an exact camera (eye/target/up/fov/perspective in mm) OR tightly frame specific entities (zoom_to_ids + direction) without dirtying the Undo stack.",
            "annotations": edit_idem,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "eye": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "target": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "up": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "perspective": { "type": "boolean" },
                    "fov": { "type": "number", "minimum": 1, "maximum": 120 },
                    "height_mm": { "type": "number", "exclusiveMinimum": 0 },
                    "zoom_to_ids": { "type": "array", "items": { "type": "integer" }, "minItems": 1 },
                    "direction": { "oneOf": [{ "type": "string" }, { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }] },
                    "margin": { "type": "number", "minimum": 1.0, "maximum": 5.0, "default": 1.25 }
                }
            }
        }),
        json!({
            "name": "set_visibility",
            "description": "Show, hide, or solo tags (NFC-safe) and/or hide/show specific entity ids in one Undo step.",
            "annotations": edit_idem,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "show_tags": { "type": "array", "items": { "type": "string" } },
                    "hide_tags": { "type": "array", "items": { "type": "string" } },
                    "solo_tags": { "type": "array", "items": { "type": "string" } },
                    "show_ids": { "type": "array", "items": { "type": "integer" } },
                    "hide_ids": { "type": "array", "items": { "type": "integer" } },
                    "unhide_all": { "type": "boolean", "default": false }
                }
            }
        }),
        json!({
            "name": "set_shadow_info",
            "description": "Read (when called with no params) or configure SketchUp ShadowInfo (latitude, longitude, north_angle, tz_offset, local solar time_iso, display) and return exact sun elevation & azimuth angles.",
            "annotations": edit_idem,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "display": { "type": "boolean" },
                    "latitude": { "type": "number", "minimum": -90, "maximum": 90 },
                    "longitude": { "type": "number", "minimum": -180, "maximum": 180 },
                    "north_angle": { "type": "number" },
                    "display_north": { "type": "boolean" },
                    "tz_offset": { "type": "number", "minimum": -12, "maximum": 14 },
                    "time_iso": { "type": "string" },
                    "daylight_savings": { "type": "boolean" },
                    "dark": { "type": "integer", "minimum": 0, "maximum": 100 },
                    "light": { "type": "integer", "minimum": 0, "maximum": 100 },
                    "use_sun_for_all_shading": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "capture_views",
            "description": "Batch-capture 1 to 8 views (existing scene names, standard views, custom cameras, entity close-ups, per-view tag solos, or sunlight time steps) in ONE call, returning decoded-verified JPEG (default) or PNG images while restoring the user camera, scene, tags, and shadows afterwards. Default (without output_dir): preview-only using an ephemeral scratch directory (writes no files to user paths). When output_dir is explicitly provided: validates decoded images and safely publishes them to disk (refusing to overwrite existing files unless overwrite=true).",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "required": ["views"],
                "properties": {
                    "views": {
                        "type": "array", "minItems": 1, "maxItems": 8,
                        "items": { "oneOf": [{ "type": "string" }, { "type": "object" }] }
                    },
                    "format": { "type": "string", "enum": ["jpeg", "png"], "default": "jpeg" },
                    "max_size": { "type": "integer", "minimum": 128, "maximum": 4096, "default": 960 },
                    "quality": { "type": "number", "minimum": 0.3, "maximum": 1.0, "default": 0.85 },
                    "transparent": { "type": "boolean", "default": false },
                    "output_dir": { "type": "string", "description": "Optional directory to persist captured images on disk (omit for preview-only in-memory return)" },
                    "overwrite": { "type": "boolean", "default": false, "description": "When output_dir is specified, allow overwriting existing image files (default: false)" }
                }
            }
        }),
        json!({
            "name": "edit_material",
            "description": "Create or update a material with color, alpha transparency, image texture path & physical size (mm), and apply to entities with optional inner-face material clearing.",
            "annotations": edit_idem,
            "inputSchema": {
                "type": "object",
                "required": ["material"],
                "properties": {
                    "material": { "type": "string" },
                    "color": { "oneOf": [{ "type": "string" }, { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }] },
                    "alpha": { "type": "number", "minimum": 0, "maximum": 1 },
                    "texture_path": { "type": "string" },
                    "texture_width_mm": { "type": "number", "exclusiveMinimum": 0 },
                    "texture_height_mm": { "type": "number", "exclusiveMinimum": 0 },
                    "entity_ids": { "type": "array", "items": { "type": "integer" } },
                    "back_too": { "type": "boolean", "default": false },
                    "clear_inner_face_materials": { "type": "boolean", "default": false },
                    "update_existing": { "type": "boolean", "default": true }
                }
            }
        }),
        json!({
            "name": "fix_geometry",
            "description": "High-frequency geometry operations in one Undo step: orient_faces, copy (linear/radial array or mirror), explode, or import_file (non-interactive DWG/DXF/OBJ/SKP import with auto-grouping, tagging, locking, and large-coordinate check).",
            "annotations": destructive,
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["orient_faces", "copy", "explode", "import_file"] },
                    "entity_ids": { "type": "array", "items": { "type": "integer" } },
                    "count": { "type": "integer", "minimum": 1, "maximum": 100, "default": 1 },
                    "translate": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 3 },
                    "rotate_deg": { "type": "number" },
                    "axis": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "pivot": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 3 },
                    "mirror_axis": { "type": "string", "enum": ["x", "y", "z"] },
                    "path": { "type": "string" },
                    "group_name": { "type": "string" },
                    "tag": { "type": "string" },
                    "lock": { "type": "boolean", "default": true },
                    "show_summary": { "type": "boolean", "default": false }
                }
            }
        }),
    ]
}

pub const EXTRA_INSTRUCTIONS: &str = "\nSketchUp Dual-Engine MCP (sketchup-mcp-rs — Rust Headless + Desktop Live):\n\
- Headless engine (skp_headless_*): reads .skp files directly via SketchUpAPI (SketchUpAPI.dll on Windows / SketchUpAPI.framework on macOS) WITHOUT opening desktop SketchUp (info/audit/thumbnail, scenes, tags & materials, hierarchy, recursive NFC search, Blender-ready OBJ/MTL/textures/cameras/sun export, and format version conversion / repair / purge).\n\
- Choose skp_headless_* for on-disk data or desktop tools for live model state and viewport work.\n\
- Choose desktop tools that fit the task. Use run_ruby for custom operations, supplementary queries, or independent checks.\n\
- When calling run_ruby for read-only inspection, ALWAYS pass undo_step=false so the model is not dirtied.\n\
- Use capture_views (JPEG default) for multi-angle or sunlight-sequence verification in a single call.\n\
- Keep existing tag/group schemes on architectural or revision models instead of forcing interior BOQ codes (FL/WL/SK).\n\
- save_model supports optional version (e.g. '2021', '2020', '2018') and creates parent folders automatically.\n\
- export_for_render defaults blender_script=false and writes <name>_sun.json for automatic Blender sky sync.";

pub fn decorate_stock_tools(stock_tools: Vec<Value>) -> Vec<Value> {
    let has_run_ruby = stock_tools
        .iter()
        .any(|t| t.get("name").and_then(|v| v.as_str()) == Some("run_ruby"));
    let mut out: Vec<Value> = stock_tools
        .into_iter()
        .map(|mut t| {
            let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if name == "save_model" {
                if let Some(desc) = t.get("description").and_then(|v| v.as_str()).map(String::from) {
                    if has_run_ruby {
                        t["description"] = json!(format!(
                            "{desc} Enhanced: auto-creates parent folder, verifies written size/header, and supports optional SketchUp format version (e.g. '2021', '2020', '2018'). For legacy formats (2020 and earlier), provide a new path or set overwrite=true to convert the current file in place."
                        ));
                    } else {
                        t["description"] = json!(format!(
                            "{desc} Enhanced: auto-creates parent folder and verifies written size/header."
                        ));
                    }
                }
                if has_run_ruby {
                    if let Some(props) = t.pointer_mut("/inputSchema/properties").and_then(|v| v.as_object_mut()) {
                        props.insert(
                            "version".into(),
                            json!({
                                "type": "string",
                                "description": "Optional SKP format version (e.g. 'current', '2021', '2020', '2018', '2017', '8')"
                            }),
                        );
                    }
                }
            } else if name == "screenshot" && has_run_ruby {
                if let Some(desc) = t.get("description").and_then(|v| v.as_str()).map(String::from) {
                    t["description"] = json!(format!(
                        "{desc} Enhanced: supports format='jpeg' (smaller/faster preview) and quality."
                    ));
                }
                if let Some(props) = t.pointer_mut("/inputSchema/properties").and_then(|v| v.as_object_mut()) {
                    props.insert("format".into(), json!({ "type": "string", "enum": ["png", "jpeg"], "default": "png" }));
                    props.insert("quality".into(), json!({ "type": "number", "minimum": 0.3, "maximum": 1.0, "default": 0.85 }));
                }
            } else if name == "export_for_render" {
                if let Some(desc) = t.get("description").and_then(|v| v.as_str()).map(String::from) {
                    if has_run_ruby {
                        t["description"] = json!(format!(
                            "{desc} Enhanced: defaults blender_script=false (use scripts/blender_render.py), writes <name>_sun.json for sun/shadow sync (export_sun=true), and supports doublesided_faces=true. With overwrite=true, setting export_cameras, export_lights or export_sun to false removes the matching prior JSON in the same transaction."
                        ));
                    } else {
                        t["description"] = json!(format!(
                            "{desc} Enhanced: defaults blender_script=false (use scripts/blender_render.py). With overwrite=true, setting export_cameras or export_lights to false removes the matching prior JSON in the same transaction."
                        ));
                    }
                }
                if let Some(props) = t.pointer_mut("/inputSchema/properties").and_then(|v| v.as_object_mut()) {
                    if let Some(bs) = props.get_mut("blender_script").and_then(|v| v.as_object_mut()) {
                        bs.insert("default".into(), json!(false));
                    } else {
                        props.insert("blender_script".into(), json!({ "type": "boolean", "default": false }));
                    }
                    props.insert("export_cameras".into(), json!({ "type": "boolean", "default": true, "description": "Publish <name>_cameras.json" }));
                    props.insert("export_lights".into(), json!({ "type": "boolean", "default": true, "description": "Publish <name>_lights.json" }));
                    if has_run_ruby {
                        props.insert("export_sun".into(), json!({ "type": "boolean", "default": true, "description": "Write <name>_sun.json with SketchUp ShadowInfo & solar elevation/azimuth" }));
                        props.insert("doublesided_faces".into(), json!({ "type": "boolean", "default": false, "description": "Export both front and back faces to prevent dark/missing reversed faces in Blender" }));
                    }
                }
            }
            t
        })
        .collect();

    let mut existing: std::collections::HashSet<String> = out
        .iter()
        .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
        .collect();

    for extra in desktop_extra_tools() {
        let name = extra["name"].as_str().unwrap_or("");
        if existing.contains(name) {
            continue;
        }
        if name != "ensure_sketchup" && !has_run_ruby {
            continue;
        }
        existing.insert(name.to_string());
        out.push(extra);
    }

    for headless in headless_tools() {
        let name = headless["name"].as_str().unwrap_or("");
        if existing.contains(name) {
            continue;
        }
        existing.insert(name.to_string());
        out.push(headless);
    }

    out
}
