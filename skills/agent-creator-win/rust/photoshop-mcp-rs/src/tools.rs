//! Visual tool classification, schema decoration, native tool definitions, and offline `photoshop_audit_psd`.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tempfile::TempDir;

use crate::config::find_ac_tools_binary;
use crate::win_fs;

pub const SCRIPT_TOOL: &str = "photoshop_execute_script";
pub const INSPECT_TOOL: &str = "photoshop_inspect_canvas";
pub const AUDIT_PSD_TOOL: &str = "photoshop_audit_psd";
pub const CLOSE_DOC_TOOL: &str = "photoshop_close_document";

/// Exact list of visual tools from `feedback.mjs` (plus `photoshop_(apply_|adjust_|set_text_)*`).
pub const VISIBLE_TOOLS: &[&str] = &[
    "photoshop_create_text_layer",
    "photoshop_fill_layer",
    "photoshop_fill_gradient",
    "photoshop_delete_layer",
    "photoshop_resize_image",
    "photoshop_crop_document",
    "photoshop_place_image",
    "photoshop_replace_smart_object_contents",
    "photoshop_fit_layer_to_document",
    "photoshop_scale_layer",
    "photoshop_move_layer",
    "photoshop_rotate_layer",
    "photoshop_set_layer_opacity",
    "photoshop_set_layer_blend_mode",
    "photoshop_set_layer_visibility",
    "photoshop_duplicate_layer",
    "photoshop_auto_contrast",
    "photoshop_auto_levels",
    "photoshop_desaturate",
    "photoshop_invert",
    "photoshop_update_text_content",
    "photoshop_create_layer_mask",
    "photoshop_delete_layer_mask",
    "photoshop_content_aware_fill",
    "photoshop_create_clipping_mask",
    "photoshop_release_clipping_mask",
    "photoshop_play_action",
    "photoshop_execute_script",
    "photoshop_undo",
    "photoshop_redo",
    "photoshop_move_layer_to_position",
    "photoshop_move_layer_to_top",
    "photoshop_move_layer_to_bottom",
    "photoshop_move_layer_up",
    "photoshop_move_layer_down",
    "photoshop_generative_fill",
    "photoshop_generative_remove",
    "photoshop_generative_expand",
    "photoshop_sky_replacement",
    "photoshop_create_artboard",
    "photoshop_recipe_enhance_portrait",
    "photoshop_recipe_apply_color_grade",
    "photoshop_recipe_frequency_separation",
    "photoshop_recipe_gradient_fade",
    "photoshop_recipe_sky_blend",
    "photoshop_recipe_dodge_burn",
    "photoshop_recipe_remove_distraction",
    "photoshop_recipe_sticker_outline",
];

pub const HINT: &str = concat!(
    "Keep the target document open and verify its ID. Inspect images at visual decision points. ",
    "For boards, check a sample before batching reversible edits to a known layout, then review each affected board. ",
    "Use photoshop_inspect_canvas for 1:1 checks of labels and linework. Layer bounds are left, top, right, bottom. ",
    "If a frame fails, inspect separately without repeating the edit. ",
    "In functions.exec, forward image blocks with image(block) and text with text(block.text). Do not print image bytes.",
);

pub fn server_instructions() -> String {
    format!(
        "Photoshop MCP Server (photoshop-mcp-rs native Rust proxy).\n\
         Offline PSD/PSB auditing is available via photoshop_audit_psd without launching Photoshop.\n\n\
         Canvas feedback\n{HINT}"
    )
}

pub fn is_visual_name(name: &str) -> bool {
    VISIBLE_TOOLS.contains(&name)
        || name.starts_with("photoshop_apply_")
        || name.starts_with("photoshop_adjust_")
        || name.starts_with("photoshop_set_text_")
}

fn visual_controls() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert(
        "feedback".into(),
        json!({
            "type": "string",
            "enum": ["auto", "overview", "detail", "both", "off"],
            "description": "Auto returns an overview and a 1:1 crop for small layers."
        }),
    );
    m.insert(
        "focus_rect".into(),
        json!({
            "type": "array",
            "items": { "type": "integer", "minimum": 0 },
            "minItems": 4,
            "maxItems": 4,
            "description": "Optional native crop [x,y,width,height] in canvas px, max 1536 per side."
        }),
    );
    m.insert(
        "compare".into(),
        json!({
            "type": "boolean",
            "description": "Also show previous same-size overview if cached for this document."
        }),
    );
    m
}

pub fn inspect_canvas_tool() -> Value {
    json!({
        "name": INSPECT_TOOL,
        "description": format!(
            "Inspect the active document without editing it. Require its positive ID. Request detail with focus_rect for labels or linework. Both returns overview and a native crop. {HINT}"
        ),
        "annotations": {
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        },
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["document_id"],
            "properties": {
                "document_id": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Must already be the active Photoshop document."
                },
                "feedback": {
                    "type": "string",
                    "enum": ["auto", "overview", "detail", "both"],
                    "description": "Auto returns an overview and a 1:1 crop for small layers."
                },
                "focus_rect": {
                    "type": "array",
                    "items": { "type": "integer", "minimum": 0 },
                    "minItems": 4,
                    "maxItems": 4,
                    "description": "Optional native crop [x,y,width,height] in canvas px, max 1536 per side."
                },
                "compare": {
                    "type": "boolean",
                    "description": "Also show previous same-size overview if cached for this document."
                }
            }
        }
    })
}

pub fn audit_psd_tool() -> Value {
    json!({
        "name": AUDIT_PSD_TOOL,
        "description": "Offline zero-Photoshop PSD/PSB structural auditor via ac-tools (layer/group counts, editable text coverage, off-canvas/zero-bounds text checks, layer naming and placeholder checks, and minimal container/Image Data validation). Runs locally without launching Photoshop or Node. Audit scope is layer_inventory_and_min_container (photoshop_reopen_required=true): passing confirms layer/text inventory and minimal container integrity only — final delivery must still be reopened and verified in Photoshop.",
        "annotations": {
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        },
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["path"],
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the .psd or .psb file to audit."
                },
                "expected_text": {
                    "oneOf": [
                        {
                            "type": "string",
                            "description": "Path to a UTF-8 checklist file (one expected text line per entry, repeats allowed)."
                        },
                        {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Inline list of expected editable text lines."
                        }
                    ],
                    "description": "Optional expected text checklist: either a UTF-8 file path or an inline array of strings."
                },
                "strict_structure": {
                    "type": "boolean",
                    "default": false,
                    "description": "Require at least 3 groups and 8 non-group layers. By default these counts are advisory. Editability and checklist checks still apply."
                },
                "expected_text_file": {
                    "type": "string",
                    "description": "Optional path to a UTF-8 checklist file (alias for passing a file path in expected_text)."
                }
            }
        }
    })
}

/// Decorated tool catalog returned by `decorate_tools`.
pub struct DecoratedCatalog {
    pub tools: Vec<Value>,
    /// Exact set of visual tools that are active for interception
    /// (empty when upstream lacks `photoshop_execute_script` or already registers `photoshop_inspect_canvas`).
    pub enabled_visual: HashSet<String>,
    /// True when upstream itself provides `photoshop_inspect_canvas` (do not shadow it).
    pub upstream_has_inspect: bool,
    /// True when upstream provides `photoshop_execute_script` and does not already provide `photoshop_inspect_canvas`.
    pub native_inspect_enabled: bool,
}

/// Decorate upstream stock tools with visual feedback controls and append native tools.
pub fn decorate_tools(stock: Vec<Value>) -> DecoratedCatalog {
    let mut enabled_visual = HashSet::new();
    let has_execute_script = stock
        .iter()
        .any(|t| t.get("name").and_then(|v| v.as_str()) == Some(SCRIPT_TOOL));
    let has_inspect = stock
        .iter()
        .any(|t| t.get("name").and_then(|v| v.as_str()) == Some(INSPECT_TOOL));
    let has_audit = stock
        .iter()
        .any(|t| t.get("name").and_then(|v| v.as_str()) == Some(AUDIT_PSD_TOOL));
    let native_inspect_enabled = has_execute_script && !has_inspect;

    let controls = visual_controls();
    let mut out = Vec::with_capacity(stock.len() + 2);

    for mut tool in stock {
        let name = tool
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let is_ro = tool
            .pointer("/annotations/readOnlyHint")
            .and_then(|v| v.as_bool())
            == Some(true);

        if native_inspect_enabled && is_visual_name(&name) && !is_ro {
            enabled_visual.insert(name.clone());
            if let Some(obj) = tool.as_object_mut() {
                // Inject feedback, focus_rect, compare into inputSchema.properties.
                let schema = obj
                    .entry("inputSchema".to_string())
                    .or_insert_with(|| json!({ "type": "object", "properties": {} }));
                if let Some(schema_obj) = schema.as_object_mut() {
                    let props = schema_obj
                        .entry("properties".to_string())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Some(props_obj) = props.as_object_mut() {
                        for (k, v) in &controls {
                            props_obj.insert(k.clone(), v.clone());
                        }
                    }
                }

                // Append canvas feedback hint to description.
                let desc = obj
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let suffix = if name == SCRIPT_TOOL {
                    format!("\n{HINT}")
                } else {
                    "\nReturns visual feedback for review.".to_string()
                };
                obj.insert(
                    "description".into(),
                    Value::String(format!("{desc}{suffix}")),
                );
            }
        }
        out.push(tool);
    }

    if native_inspect_enabled {
        out.push(inspect_canvas_tool());
    }
    if !has_audit {
        out.push(audit_psd_tool());
    }

    DecoratedCatalog {
        tools: out,
        enabled_visual,
        upstream_has_inspect: has_inspect,
        native_inspect_enabled,
    }
}

fn audit_error(msg: impl Into<String>, exit_code: Option<i32>) -> Value {
    let mut obj = Map::new();
    obj.insert("ok".into(), Value::Bool(false));
    obj.insert("passed".into(), Value::Bool(false));
    if let Some(code) = exit_code {
        obj.insert("exit_code".into(), json!(code));
    }
    obj.insert("error".into(), Value::String(msg.into()));
    let val = Value::Object(obj);
    let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into());
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": text }],
        "structuredContent": val
    })
}

fn validate_regular_file(path: &Path, label: &str) -> Result<win_fs::FileStat, String> {
    let meta = fs::metadata(path)
        .map_err(|e| format!("{label} not found or unreadable '{}': {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "{label} is not a regular file: '{}'",
            path.display()
        ));
    }
    win_fs::stat_path(path)
        .map_err(|e| format!("{label} not found or unreadable '{}': {e}", path.display()))
}

/// Run `ac-tools psd-audit <path> --json [--expected-text <file>] [--strict-structure]` completely offline (zero Photoshop/Node).
pub fn run_audit_psd(args: &Map<String, Value>) -> Value {
    let unknown: Vec<&str> = args
        .keys()
        .map(String::as_str)
        .filter(|k| {
            !matches!(
                *k,
                "path" | "expected_text" | "expected_text_file" | "strict_structure"
            )
        })
        .collect();
    if !unknown.is_empty() {
        return audit_error(
            format!(
                "Unknown argument(s) for photoshop_audit_psd: {}",
                unknown.join(", ")
            ),
            None,
        );
    }
    // Whitespace can be part of the filename. Trim only when checking for blank input.
    let path_str = match args.get("path").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => s,
        _ => return audit_error("'path' must be a non-empty string", None),
    };
    // A relative filename such as "-h" must not become a CLI option.
    let psd_path = if path_str.starts_with('-') {
        Path::new(".").join(path_str)
    } else {
        PathBuf::from(path_str)
    };
    let requested = match validate_regular_file(&psd_path, "PSD/PSB file") {
        Ok(meta) => meta,
        Err(e) => return audit_error(e, None),
    };

    let strict_structure = match args.get("strict_structure") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return audit_error("'strict_structure' must be a boolean", None),
    };
    let has_exp = args.contains_key("expected_text") && !args["expected_text"].is_null();
    let has_exp_file =
        args.contains_key("expected_text_file") && !args["expected_text_file"].is_null();
    if has_exp && has_exp_file {
        return audit_error(
            "Specify at most one of 'expected_text' or 'expected_text_file'",
            None,
        );
    }

    let mut _temp_dir: Option<TempDir> = None;
    let expected_file: Option<PathBuf> = if has_exp_file {
        let Some(s) = args
            .get("expected_text_file")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        else {
            return audit_error("'expected_text_file' must be a non-empty string", None);
        };
        let p = PathBuf::from(s);
        if let Err(e) = validate_regular_file(&p, "Expected text file") {
            return audit_error(e, None);
        }
        Some(p)
    } else if has_exp {
        match &args["expected_text"] {
            Value::String(s) => {
                if s.trim().is_empty() {
                    return audit_error("'expected_text' file path cannot be empty", None);
                }
                let p = PathBuf::from(s);
                if let Err(e) = validate_regular_file(&p, "Expected text file") {
                    return audit_error(e, None);
                }
                Some(p)
            }
            Value::Array(items) => {
                let mut lines = Vec::with_capacity(items.len());
                for item in items {
                    let Some(s) = item.as_str() else {
                        return audit_error(
                            "'expected_text' array elements must all be strings",
                            None,
                        );
                    };
                    lines.push(s);
                }
                let td = match tempfile::Builder::new().prefix("psaudit-").tempdir() {
                    Ok(td) => td,
                    Err(e) => return audit_error(format!("Failed to create temp dir: {e}"), None),
                };
                let fp = td.path().join("expected_text.txt");
                let body = lines.join("\n");
                if let Err(e) = fs::write(&fp, body) {
                    return audit_error(
                        format!("Failed to write temporary expected text checklist: {e}"),
                        None,
                    );
                }
                _temp_dir = Some(td);
                Some(fp)
            }
            _ => {
                return audit_error(
                    "'expected_text' must be a file path string or an array of strings",
                    None,
                );
            }
        }
    } else {
        None
    };

    let ac_tools = match find_ac_tools_binary() {
        Ok(p) => p,
        Err(e) => return audit_error(e, None),
    };

    let mut cmd = Command::new(&ac_tools);
    cmd.arg("psd-audit").arg(&psd_path).arg("--json");
    if strict_structure {
        cmd.arg("--strict-structure");
    }
    if let Some(ref exp) = expected_file {
        cmd.arg("--expected-text").arg(exp);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return audit_error(
                format!("Failed to spawn '{}': {e}", ac_tools.display()),
                None,
            );
        }
    };

    let mut child_stdout = child.stdout.take().expect("piped stdout");
    let mut child_stderr = child.stderr.take().expect("piped stderr");
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = child_stdout.read_to_end(&mut buf);
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = child_stderr.read_to_end(&mut buf);
        buf
    });

    let timeout = Duration::from_secs(60);
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return audit_error(
                        format!("ac-tools psd-audit timed out after {}s", timeout.as_secs()),
                        None,
                    );
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return audit_error(format!("Failed waiting for ac-tools: {e}"), None);
            }
        }
    };

    let stdout_bytes = out_handle.join().unwrap_or_default();
    let stderr_bytes = err_handle.join().unwrap_or_default();
    let stdout_str = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
    let stderr_str = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
    let code = status.code().unwrap_or(-1);

    // Exit code 0 = PASS, exit code 1 = FAIL (valid structural report with fail/warn arrays).
    if code == 0 || code == 1 {
        match serde_json::from_str::<Value>(&stdout_str) {
            Ok(Value::Object(mut report)) => {
                let Some(failures) = report.get("fail").and_then(Value::as_array) else {
                    return audit_error("Invalid PSD audit report: missing fail array", Some(code));
                };
                if let Some(file) = report.get("file") {
                    // Relative paths share the child's working directory. Allow real aliases,
                    // including hard links, but never substitute a same-named board.
                    let reported = file
                        .as_str()
                        .and_then(|p| win_fs::stat_path(Path::new(p)).ok());
                    if !reported.is_some_and(|st| st.id == requested.id) {
                        return audit_error(
                            "PSD audit report does not match requested file",
                            Some(code),
                        );
                    }
                }
                let passed = code == 0;
                // On a structural failure, ok can describe either execution or the verdict.
                if !failures.iter().all(Value::is_string)
                    || report.get("error").is_some_and(|e| !e.is_null())
                    || report
                        .get("ok")
                        .is_some_and(|v| !v.is_boolean() || (passed && v != true))
                    || report
                        .get("passed")
                        .is_some_and(|v| v.as_bool() != Some(passed))
                    || report
                        .get("exit_code")
                        .is_some_and(|v| v.as_i64() != Some(i64::from(code)))
                    || passed != failures.is_empty()
                {
                    return audit_error("Invalid or contradictory PSD audit result", Some(code));
                }
                report.insert("passed".into(), Value::Bool(passed));
                report.insert("exit_code".into(), json!(code));
                report
                    .entry("audit_scope".to_string())
                    .or_insert_with(|| Value::String("layer_inventory_and_min_container".into()));
                report
                    .entry("photoshop_reopen_required".to_string())
                    .or_insert(Value::Bool(true));
                let val = Value::Object(report);
                let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into());
                return json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": val
                });
            }
            Ok(_) => {
                return audit_error(
                    format!("ac-tools psd-audit returned non-object JSON (exit {code})"),
                    Some(code),
                );
            }
            Err(e) => {
                let detail = if stderr_str.is_empty() {
                    format!("Invalid JSON from ac-tools psd-audit (exit {code}): {e}")
                } else {
                    format!("ac-tools psd-audit failed (exit {code}): {stderr_str}")
                };
                return audit_error(detail, Some(code));
            }
        }
    }

    let detail = if !stderr_str.is_empty() {
        stderr_str
    } else if !stdout_str.is_empty() {
        stdout_str
    } else {
        format!("ac-tools psd-audit exited with code {code}")
    };
    audit_error(detail, Some(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_matching_covers_exact_set_and_prefixes() {
        assert_eq!(VISIBLE_TOOLS.len(), 48);
        assert!(is_visual_name("photoshop_execute_script"));
        assert!(is_visual_name("photoshop_move_layer"));
        assert!(is_visual_name("photoshop_recipe_sticker_outline"));
        assert!(is_visual_name("photoshop_apply_gaussian_blur"));
        assert!(is_visual_name("photoshop_adjust_curves"));
        assert!(is_visual_name("photoshop_set_text_font"));

        assert!(!is_visual_name("photoshop_get_state"));
        assert!(!is_visual_name("photoshop_close_document"));
        assert!(!is_visual_name("photoshop_create_document"));
        assert!(!is_visual_name("photoshop_save_document"));
    }

    #[test]
    fn decorate_tools_injects_controls_and_skips_readonly() {
        let stock = vec![
            json!({
                "name": "photoshop_execute_script",
                "description": "exec",
                "annotations": { "readOnlyHint": false },
                "inputSchema": { "type": "object", "properties": { "code": { "type": "string" } } }
            }),
            json!({
                "name": "photoshop_move_layer",
                "description": "move",
                "annotations": { "readOnlyHint": false },
                "inputSchema": { "type": "object", "properties": {} }
            }),
            json!({
                "name": "photoshop_apply_readonly_probe",
                "description": "ro",
                "annotations": { "readOnlyHint": true },
                "inputSchema": { "type": "object", "properties": {} }
            }),
            json!({
                "name": "photoshop_get_state",
                "description": "state",
                "annotations": { "readOnlyHint": true },
                "inputSchema": { "type": "object", "properties": {} }
            }),
        ];

        let catalog = decorate_tools(stock);
        let decorated = catalog.tools;
        assert!(catalog.native_inspect_enabled);
        assert!(!catalog.upstream_has_inspect);
        assert!(catalog.enabled_visual.contains("photoshop_execute_script"));
        assert!(catalog.enabled_visual.contains("photoshop_move_layer"));
        assert!(!catalog
            .enabled_visual
            .contains("photoshop_apply_readonly_probe"));
        assert!(!catalog.enabled_visual.contains("photoshop_get_state"));

        let find = |n: &str| decorated.iter().find(|t| t["name"] == n).unwrap();

        assert!(
            find("photoshop_execute_script")["inputSchema"]["properties"]
                .get("feedback")
                .is_some()
        );
        assert!(find("photoshop_execute_script")["description"]
            .as_str()
            .unwrap()
            .contains("photoshop_inspect_canvas"));
        assert!(find("photoshop_move_layer")["inputSchema"]["properties"]
            .get("focus_rect")
            .is_some());
        assert!(find("photoshop_move_layer")["description"]
            .as_str()
            .unwrap()
            .contains("Returns visual feedback"));

        // Read-only tool matching prefix MUST NOT be modified!
        assert!(
            find("photoshop_apply_readonly_probe")["inputSchema"]["properties"]
                .get("feedback")
                .is_none()
        );
        assert!(find("photoshop_get_state")["inputSchema"]["properties"]
            .get("feedback")
            .is_none());

        // Native tools present with read-only annotations
        let inspect = find("photoshop_inspect_canvas");
        assert_eq!(inspect["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(inspect["annotations"]["destructiveHint"], json!(false));
        assert_eq!(inspect["annotations"]["idempotentHint"], json!(true));
        assert_eq!(inspect["annotations"]["openWorldHint"], json!(false));

        let audit = find("photoshop_audit_psd");
        assert_eq!(audit["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(audit["annotations"]["destructiveHint"], json!(false));
        assert_eq!(audit["annotations"]["idempotentHint"], json!(true));
        assert_eq!(audit["annotations"]["openWorldHint"], json!(false));
        let strict = &audit["inputSchema"]["properties"]["strict_structure"];
        assert_eq!(strict["type"], "boolean");
        assert_eq!(strict["default"], false);
        let audit_desc = audit["description"].as_str().unwrap();
        assert!(audit_desc.contains("layer_inventory_and_min_container"));
        assert!(audit_desc.contains("reopened"));
    }

    #[test]
    fn decorate_tools_disables_visual_when_upstream_lacks_script_or_has_inspect() {
        let no_script = vec![json!({
            "name": "photoshop_move_layer",
            "description": "move",
            "annotations": { "readOnlyHint": false },
            "inputSchema": { "type": "object", "properties": {} }
        })];
        let c1 = decorate_tools(no_script);
        assert!(c1.enabled_visual.is_empty());
        assert!(!c1.native_inspect_enabled);
        assert!(!c1.upstream_has_inspect);
        assert!(c1
            .tools
            .iter()
            .all(|t| t["name"] != "photoshop_inspect_canvas"));
        assert!(c1.tools.iter().any(|t| t["name"] == "photoshop_audit_psd"));

        let already_inspect = vec![
            json!({
                "name": "photoshop_execute_script",
                "description": "exec",
                "annotations": { "readOnlyHint": false },
                "inputSchema": { "type": "object", "properties": {} }
            }),
            json!({
                "name": "photoshop_inspect_canvas",
                "description": "upstream inspect",
                "annotations": { "readOnlyHint": true },
                "inputSchema": { "type": "object", "properties": {} }
            }),
            json!({
                "name": "photoshop_move_layer",
                "description": "move",
                "annotations": { "readOnlyHint": false },
                "inputSchema": { "type": "object", "properties": {} }
            }),
        ];
        let c2 = decorate_tools(already_inspect);
        assert!(c2.enabled_visual.is_empty());
        assert!(!c2.native_inspect_enabled);
        assert!(c2.upstream_has_inspect);
    }
}
