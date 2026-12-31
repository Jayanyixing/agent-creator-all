//! Native Rust JSON-RPC 2.0 MCP stdio server exposing all 13 `autocad` / `cad-dxf` tools.

use std::io::{self, BufRead, Write};
use std::sync::{mpsc, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

use crate::accore::{
    autocad_accoreconsole_switches, autocad_convert, autocad_run_lisp, autocad_status,
    RunLispOptions,
};
use crate::dxf::summary::summary;
use crate::live;
use crate::render::{preview, PreviewOptions};
use crate::worker;
use crate::FULL_VERSION;

/// Build the full list of all 13 MCP tool definitions matching `server.py`.
pub fn tool_definitions() -> Vec<Value> {
    catalog().to_vec()
}

fn catalog() -> &'static [Value] {
    static TOOLS: OnceLock<Vec<Value>> = OnceLock::new();
    TOOLS.get_or_init(build_catalog)
}

fn build_catalog() -> Vec<Value> {
    let mut tools = vec![
        // Engine 1: DXF File Engine
        json!({
            "name": "drawing_run",
            "description": "Create, query, or edit a DXF drawing using Python + ezdxf in an isolated warm worker subprocess with timeout enforcement and atomic file saves. Pre-bound names: doc, msp, ezdxf, emit(*args).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "Python source, e.g. msp.add_line((0,0),(100,0))" },
                    "path": { "type": "string", "default": "", "description": "Existing .dxf to open. Empty creates a new drawing." },
                    "save_as": { "type": "string", "default": "", "description": ".dxf to write atomically. Empty means do not save." },
                    "dxfversion": { "type": "string", "default": "R2010", "description": "Format for a NEW drawing (R12..R2018; default R2010)." },
                    "timeout": { "type": "integer", "default": 60, "description": "Max execution seconds before terminating worker (default 60)." }
                },
                "required": ["code"]
            }
        }),
        json!({
            "name": "drawing_summary",
            "description": "Rich structural overview of a DXF drawing: units, ModelSpace entities, PaperSpace layouts & viewports, detailed layer states (color/lineweight/on/frozen/locked), blocks, XREFs, proxy entity count, extents, and optional audit. Check incomplete and warnings for partial extents caused by block cycles or expansion limits. Powered by native Rust parser with in-memory LRU read cache.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Source .dxf file path." },
                    "include_layouts": { "type": "boolean", "default": true },
                    "include_layers_detail": { "type": "boolean", "default": true },
                    "include_audit": { "type": "boolean", "default": false },
                    "compute_extents": { "type": "boolean", "default": true },
                    "timeout": { "type": "integer", "default": 60 }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "drawing_preview",
            "description": "Render a DXF drawing (ModelSpace or any named PaperSpace layout) to a high-contrast white-paper PNG or SVG preview in native Rust without modifying the source DXF. Check incomplete and warnings for skipped block geometry or viewport limitations even when ok is true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Source .dxf file path." },
                    "output_path": { "type": "string", "default": "", "description": "Target .png or .svg path (defaults to a temp .png path)." },
                    "layout": { "type": "string", "default": "Model", "description": "\"Model\" (default) or any PaperSpace layout name." },
                    "mono": { "type": "boolean", "default": false, "description": "True for black-and-white monochrome." },
                    "dpi": { "type": "integer", "default": 150, "description": "Raster resolution for .png output (default 150)." },
                    "width_in": { "type": "number", "default": 16.0, "description": "Figure width in inches for .png output." },
                    "height_in": { "type": "number", "default": 12.0, "description": "Figure height in inches for .png output." },
                    "stroke_px": { "type": "number", "default": 1.4, "description": "Minimum stroke width in pixels for .svg output." },
                    "timeout": { "type": "integer", "default": 60, "description": "Max render seconds before aborting preview (default 60)." }
                },
                "required": ["path"]
            }
        }),
        // Engine 2: Headless Native AutoCAD Engine (AcCoreConsole)
        json!({
            "name": "autocad_status",
            "description": "Check availability of BOTH headless AcCoreConsole and live Desktop AutoCAD bridge.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "autocad_accoreconsole_switches",
            "description": "Return AcCoreConsole's real /? usage output on this platform.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "autocad_run_lisp",
            "description": "Run AutoLISP headlessly in AutoCAD's native AcCoreConsole engine inside an isolated ASCII scratch directory with sibling XREF/CTB staging, process-group timeout cleanup, optional /readonly readback verification, and atomic save.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "AutoLISP source (avoid Windows-only COM calls on macOS)." },
                    "input_dwg": { "type": "string", "default": "", "description": "Local .dwg or .dxf to open. Empty starts from a blank R2010 DXF." },
                    "output_dwg": { "type": "string", "default": "", "description": "Local path to write atomically (.dwg for year, .dxf for \"DXF\")." },
                    "dwg_version": { "type": "string", "default": "2018", "description": "SAVEAS keyword (\"2018\", \"2013\", \"2010\", ..., or \"DXF\")." },
                    "timeout": { "type": "integer", "default": 180, "description": "Seconds to allow AcCoreConsole to run." },
                    "keep_workdir": { "type": "boolean", "default": false },
                    "readonly": { "type": "boolean", "default": false },
                    "verify": { "type": "boolean", "default": false },
                    "stage_siblings": { "type": "boolean", "default": true }
                },
                "required": ["code"]
            }
        }),
        json!({
            "name": "autocad_convert",
            "description": "Verified headless conversion between DXF and native DWG via AcCoreConsole with sibling staging, /readonly readback verification, and atomic replace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input_path": { "type": "string" },
                    "output_path": { "type": "string" },
                    "version": { "type": "string", "default": "2018", "description": "DXF accepts R12 or year with optional R (2000 to 2018). Unsupported versions fail before conversion. Verification includes the final file." },
                    "verify": { "type": "boolean", "default": true },
                    "timeout": { "type": "integer", "default": 120 }
                },
                "required": ["input_path", "output_path"]
            }
        }),
        // Engine 3: Live AutoCAD Desktop Bridge
        json!({
            "name": "autocad_live_status",
            "description": "Check connection to the live AutoCAD Desktop bridge (AcMcpBridge.bundle Unix socket on macOS; win_com_bridge.py localhost TCP COM bridge on Windows).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "auto_launch": { "type": "boolean", "default": false }
                }
            }
        }),
        json!({
            "name": "autocad_live_documents",
            "description": "Manage open drawing tabs in live AutoCAD Desktop without GUI automation (list, open, new, activate, close).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "default": "list" },
                    "path": { "type": "string", "default": "" },
                    "title": { "type": "string", "default": "" },
                    "index": { "type": "integer", "default": -1 },
                    "template": { "type": "string", "default": "acadiso.dwt" }
                }
            }
        }),
        json!({
            "name": "autocad_live_doc_info",
            "description": "Inspect the currently open active drawing in AutoCAD Desktop (~30ms, zero undo impact).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "timeout": { "type": "integer", "default": 20 }
                }
            }
        }),
        json!({
            "name": "autocad_live_get_selection",
            "description": "Read entities currently selected on screen by the user in AutoCAD Desktop (pickfirst ssget '_I').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_entities": { "type": "integer", "default": 200 },
                    "timeout": { "type": "integer", "default": 20 }
                }
            }
        }),
        json!({
            "name": "autocad_live_run_lisp",
            "description": "Execute AutoLISP directly in the currently open AutoCAD Desktop drawing with optional undo group and fast eval mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string" },
                    "undo_group": { "type": "boolean", "default": true, "description": "Wrap commands in an undo group in normal mode. For cadmac:run, set undo_group=false and fast=false because it owns its undo group." },
                    "fast": { "type": "boolean", "default": false, "description": "Direct evaluation without an undo group. Use normal mode for (command ...) or grouped changes." },
                    "timeout": { "type": "integer", "default": 60 }
                },
                "required": ["code"]
            }
        }),
        json!({
            "name": "autocad_live_snapshot",
            "description": "Capture a visual snapshot of the currently open AutoCAD Desktop drawing via headless DXFOUT + native Rust white-paper preview (or macOS window screencapture).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "output_path": { "type": "string", "default": "" },
                    "mode": { "type": "string", "default": "dxf_preview" },
                    "mono": { "type": "boolean", "default": false },
                    "layout": { "type": "string", "default": "" },
                    "dpi": { "type": "integer", "default": 150 },
                    "timeout": { "type": "integer", "default": 40 }
                }
            }
        }),
    ];
    for t in &mut tools {
        let readonly = matches!(
            t["name"].as_str(),
            Some(
                "drawing_summary"
                    | "autocad_status"
                    | "autocad_accoreconsole_switches"
                    | "autocad_live_doc_info"
                    | "autocad_live_get_selection"
            )
        );
        t["annotations"] = json!({"readOnlyHint":readonly,"destructiveHint":!readonly});
        let schema = &mut t["inputSchema"];
        schema["additionalProperties"] = json!(false);
        if let Some(bound) = schema.pointer_mut("/properties/timeout") {
            bound["minimum"] = json!(1);
            bound["maximum"] = json!(crate::accore::MAX_TIMEOUT);
        }
    }
    tools
}

// Validate at the stdio boundary too: some clients send requests without
// consulting tools/list. Only omitted fields may select a default.
fn validate_args(name: &str, args: &Value) -> Result<(), String> {
    let obj = args.as_object().ok_or("arguments must be an object")?;
    let Some(tool) = catalog().iter().find(|t| t["name"] == name) else {
        return Ok(());
    };
    let schema = &tool["inputSchema"];
    if let Some(required) = schema["required"].as_array() {
        for key in required.iter().filter_map(Value::as_str) {
            if !obj.contains_key(key) {
                return Err(format!("Missing required argument '{key}'"));
            }
        }
    }
    for (key, v) in obj {
        let spec = &schema["properties"][key.as_str()];
        let kind = spec["type"]
            .as_str()
            .ok_or_else(|| format!("Unknown argument '{key}' for {name}"))?;
        let valid = match kind {
            "integer" => v
                .as_f64()
                .is_some_and(|n| n.fract() == 0. && n >= i32::MIN as f64 && n <= i32::MAX as f64),
            "number" => v.as_f64().is_some_and(f64::is_finite),
            "string" => v.is_string(),
            "boolean" => v.is_boolean(),
            _ => false,
        };
        if !valid {
            return Err(format!("'{key}' must be a {kind}"));
        }
        if key == "timeout"
            && !(1.0..=crate::accore::MAX_TIMEOUT as f64).contains(&v.as_f64().unwrap_or_default())
        {
            return Err(format!(
                "timeout must be 1..={} seconds",
                crate::accore::MAX_TIMEOUT
            ));
        }
        if key == "index" && v.as_f64().is_some_and(|n| n < -1.0) {
            return Err("index must be -1 or a nonnegative integer".into());
        }
    }
    Ok(())
}

fn arg_str<'a>(args: &'a Value, key: &str, default: &'a str) -> &'a str {
    args.get(key).and_then(|v| v.as_str()).unwrap_or(default)
}

fn arg_bool(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn arg_i64(args: &Value, key: &str, default: i64) -> i64 {
    args.get(key)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(default)
}

fn arg_u64(args: &Value, key: &str, default: u64) -> u64 {
    args.get(key)
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_i64().map(|i| i.max(0) as u64))
                .or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
        })
        .unwrap_or(default)
}

fn arg_f64(args: &Value, key: &str, default: f64) -> f64 {
    args.get(key).and_then(|v| v.as_f64()).unwrap_or(default)
}

fn wrap_tool_json(val: Value) -> Value {
    let text = serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": val.get("ok").and_then(Value::as_bool) == Some(false)
    })
}

/// Dispatch a single MCP tool call and return the MCP `tools/call` result object.
pub fn dispatch_tool(name: &str, raw_args: Option<&Value>) -> Value {
    let empty = json!({});
    let args = raw_args.unwrap_or(&empty);

    if let Err(e) = validate_args(name, args) {
        return wrap_tool_json(json!({"ok":false,"error":e}));
    }
    let payload = match name {
        "drawing_run" => {
            let Some(code) = args.get("code").and_then(|v| v.as_str()) else {
                return wrap_tool_json(
                    json!({ "ok": false, "error": "Missing required argument 'code'" }),
                );
            };
            let path = arg_str(args, "path", "");
            let save_as = arg_str(args, "save_as", "");
            let dxfversion = arg_str(args, "dxfversion", "R2010");
            let timeout = arg_u64(args, "timeout", 60);
            worker::drawing_run(code, path, save_as, dxfversion, timeout)
        }
        "drawing_summary" => {
            let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
                return wrap_tool_json(
                    json!({ "ok": false, "error": "Missing required argument 'path'" }),
                );
            };
            let include_layouts = arg_bool(args, "include_layouts", true);
            let include_layers_detail = arg_bool(args, "include_layers_detail", true);
            let include_audit = arg_bool(args, "include_audit", false);
            let compute_extents = arg_bool(args, "compute_extents", true);
            let timeout = arg_u64(args, "timeout", 60);
            let path = crate::accore::expand_path(path)
                .to_string_lossy()
                .into_owned();
            let (tx, rx) = mpsc::sync_channel(1);
            // Summary is read-only. Bound the wait even for slow volume I/O.
            match std::thread::Builder::new()
                .name("drawing-summary".into())
                .spawn(move || {
                    let _ = tx.send(summary(
                        &path,
                        include_layouts,
                        include_layers_detail,
                        include_audit,
                        compute_extents,
                    ));
                }) {
                Err(e) => json!({"ok":false,"error":format!("Cannot start summary: {e}")}),
                Ok(_) => match rx.recv_timeout(Duration::from_secs(timeout)) {
                    Ok(report) => report,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        json!({"ok":false,"error":format!("drawing_summary timed out after {timeout}s")})
                    }
                    Err(_) => json!({"ok":false,"error":"drawing_summary worker stopped"}),
                },
            }
        }
        "drawing_preview" => {
            let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
                return wrap_tool_json(
                    json!({ "ok": false, "error": "Missing required argument 'path'" }),
                );
            };
            let output_path = arg_str(args, "output_path", "").to_string();
            let timeout = arg_u64(args, "timeout", 60);
            let opts = PreviewOptions {
                layout: arg_str(args, "layout", "Model").to_string(),
                mono: arg_bool(args, "mono", false),
                dpi: arg_u64(args, "dpi", 150).clamp(24, 1200) as u32,
                width_in: arg_f64(args, "width_in", 16.0),
                height_in: arg_f64(args, "height_in", 12.0),
                stroke_px: arg_f64(args, "stroke_px", 1.4),
                display_px: 800.0,
                timeout_secs: Some(timeout),
            };
            let path = path.to_string();
            let (tx, rx) = mpsc::sync_channel(1);
            match std::thread::Builder::new()
                .name("drawing-preview".into())
                .spawn(move || {
                    let _ = tx.send(preview(&path, &output_path, &opts));
                }) {
                Err(e) => json!({"ok":false,"error":format!("Cannot start preview: {e}")}),
                Ok(_) => match rx.recv_timeout(Duration::from_secs(timeout)) {
                    Ok(report) => report,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        json!({"ok":false,"error":format!("drawing_preview timed out after {timeout}s")})
                    }
                    Err(_) => json!({"ok":false,"error":"drawing_preview worker stopped"}),
                },
            }
        }
        "autocad_status" => autocad_status(),
        "autocad_accoreconsole_switches" => autocad_accoreconsole_switches(),
        "autocad_run_lisp" => {
            let Some(code) = args.get("code").and_then(|v| v.as_str()) else {
                return wrap_tool_json(
                    json!({ "ok": false, "error": "Missing required argument 'code'" }),
                );
            };
            let opts = RunLispOptions {
                input_dwg: arg_str(args, "input_dwg", "").to_string(),
                output_dwg: arg_str(args, "output_dwg", "").to_string(),
                dwg_version: arg_str(args, "dwg_version", "2018").to_string(),
                timeout: arg_u64(args, "timeout", 180),
                keep_workdir: arg_bool(args, "keep_workdir", false),
                readonly: arg_bool(args, "readonly", false),
                verify: arg_bool(args, "verify", false),
                stage_siblings: arg_bool(args, "stage_siblings", true),
            };
            autocad_run_lisp(code, &opts)
        }
        "autocad_convert" => {
            let Some(input_path) = args.get("input_path").and_then(|v| v.as_str()) else {
                return wrap_tool_json(
                    json!({ "ok": false, "error": "Missing required argument 'input_path'" }),
                );
            };
            let Some(output_path) = args.get("output_path").and_then(|v| v.as_str()) else {
                return wrap_tool_json(
                    json!({ "ok": false, "error": "Missing required argument 'output_path'" }),
                );
            };
            let version = arg_str(args, "version", "2018");
            let verify = arg_bool(args, "verify", true);
            let timeout = arg_u64(args, "timeout", 120);
            autocad_convert(input_path, output_path, version, verify, timeout)
        }
        "autocad_live_status" => {
            let auto_launch = arg_bool(args, "auto_launch", false);
            live::status(auto_launch)
        }
        "autocad_live_documents" => {
            let action = arg_str(args, "action", "list");
            let path = arg_str(args, "path", "");
            let title = arg_str(args, "title", "");
            let index = arg_i64(args, "index", -1);
            let template = arg_str(args, "template", "acadiso.dwt");
            live::documents(action, path, title, index, template, 30.0)
        }
        "autocad_live_doc_info" => {
            let timeout = arg_f64(args, "timeout", 20.0);
            live::doc_info(timeout)
        }
        "autocad_live_get_selection" => {
            let max_entities = arg_i64(args, "max_entities", 200);
            let timeout = arg_f64(args, "timeout", 20.0);
            live::get_selection(max_entities, timeout)
        }
        "autocad_live_run_lisp" => {
            let Some(code) = args.get("code").and_then(|v| v.as_str()) else {
                return wrap_tool_json(
                    json!({ "ok": false, "error": "Missing required argument 'code'" }),
                );
            };
            let undo_group = arg_bool(args, "undo_group", true);
            let fast = arg_bool(args, "fast", false);
            let timeout = arg_f64(args, "timeout", 60.0);
            live::run_lisp(code, undo_group, fast, timeout)
        }
        "autocad_live_snapshot" => {
            let output_path = arg_str(args, "output_path", "");
            let mode = arg_str(args, "mode", "dxf_preview");
            let mono = arg_bool(args, "mono", false);
            let layout = arg_str(args, "layout", "");
            let dpi = arg_u64(args, "dpi", 150).clamp(24, 1200) as u32;
            let timeout = arg_f64(args, "timeout", 40.0);
            live::snapshot(output_path, mode, mono, layout, dpi, timeout)
        }
        other => {
            return json!({
                "isError": true,
                "content": [{ "type": "text", "text": format!("Unknown tool: {other}") }]
            });
        }
    };

    wrap_tool_json(payload)
}

/// Handle a single JSON-RPC 2.0 request object and return an optional JSON-RPC response.
pub fn handle_jsonrpc_message(msg: &Value) -> Option<Value> {
    if !msg.is_object() {
        return Some(json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": {
                "code": -32600,
                "message": "Invalid Request: expected JSON object"
            }
        }));
    }
    let id = msg.get("id")?.clone();
    if !(id.is_string() || id.is_number()) {
        return Some(json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": {
                "code": -32600,
                "message": "Invalid Request: request id must be a string or number"
            }
        }));
    }
    let Some(method) = msg
        .get("method")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    else {
        return Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32600,
                "message": "Invalid Request: missing or non-string method"
            }
        }));
    };
    let params = msg.get("params");

    let response = match method {
        "initialize" => {
            let proto = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str())
                .unwrap_or("2024-11-05");
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": proto,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "autocad",
                        "version": FULL_VERSION
                    }
                }
            })
        }
        "ping" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": tool_definitions()
            }
        }),
        "tools/call" => {
            let Some(params_obj) = params.and_then(Value::as_object) else {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32602,
                        "message": "Invalid params: tools/call requires an object params"
                    }
                }));
            };
            let Some(name) = params_obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32602,
                        "message": "Invalid params: tools/call requires a non-empty string 'name'"
                    }
                }));
            };
            let arguments = params_obj.get("arguments");
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": dispatch_tool(name, arguments)
            })
        }
        "resources/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "resources": [] }
        }),
        "prompts/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "prompts": [] }
        }),
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": "Method not found"
            }
        }),
    };

    Some(response)
}

/// Run the MCP server over stdin/stdout until EOF.
pub fn run_mcp_stdio() -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut out = stdout.lock();
    let mut raw_buf = Vec::new();

    loop {
        raw_buf.clear();
        let n = reader
            .read_until(b'\n', &mut raw_buf)
            .map_err(|e| format!("stdin read error: {e}"))?;
        if n == 0 {
            break;
        }
        let line = match std::str::from_utf8(&raw_buf) {
            Ok(s) => s,
            Err(_) => {
                writeln!(
                    out,
                    "{}",
                    json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": -32700,
                            "message": "Parse error: invalid UTF-8"
                        }
                    })
                )
                .map_err(|e| format!("stdout write error: {e}"))?;
                out.flush()
                    .map_err(|e| format!("stdout flush error: {e}"))?;
                continue;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg = match serde_json::from_str::<Value>(trimmed) {
            Ok(v) => v,
            Err(_) => {
                writeln!(
                    out,
                    "{}",
                    json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": -32700,
                            "message": "Parse error"
                        }
                    })
                )
                .map_err(|e| format!("stdout write error: {e}"))?;
                out.flush()
                    .map_err(|e| format!("stdout flush error: {e}"))?;
                continue;
            }
        };
        if let Some(resp) = handle_jsonrpc_message(&msg) {
            writeln!(out, "{resp}").map_err(|e| format!("stdout write error: {e}"))?;
            out.flush()
                .map_err(|e| format!("stdout flush error: {e}"))?;
        }
    }

    worker::shutdown_worker();
    Ok(())
}
