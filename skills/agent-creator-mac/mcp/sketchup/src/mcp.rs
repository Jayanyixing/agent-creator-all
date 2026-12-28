//! Unified JSON-RPC 2.0 MCP stdio server combining:
//! 1. Native Rust Headless Engine (`skp_headless_*`) via `SketchUpAPI.framework` (never spawns Node or desktop SketchUp).
//! 2. Lazy upstream `2ez4gcx/sketchup-mcp` Node bridge + all 12 enhanced desktop live tools.

use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::{json, Map, Value};
use tempfile::TempDir;

use crate::headless::{
    headless_export_obj, headless_find, headless_hierarchy, headless_info, headless_save_version,
    headless_scenes, headless_tags_materials, read_skp_header_version,
};
use crate::ruby_ops::{
    build_capture_views, build_edit_material, build_export_obj_with_options, build_find_entities,
    build_fix_geometry, build_get_hierarchy, build_inspect_entity, build_list_scenes,
    build_manage_scene, build_read_shadow_sun, build_save_model_versioned, build_set_camera,
    build_set_shadow_info, build_set_visibility, build_sync_undo, JSON_SENTINEL,
};
use crate::tools::{
    decorate_stock_tools, headless_tools, is_headless_tool, EXTRA_INSTRUCTIONS,
};

pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct McpConfig {
    pub upstream_path: PathBuf,
    pub enhanced: bool,
}

impl McpConfig {
    pub fn resolve(upstream_override: Option<PathBuf>) -> Self {
        let upstream_path = upstream_override
            .or_else(|| {
                env::var("SKETCHUP_MCP_UPSTREAM")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| {
                let home = env::var("HOME").unwrap_or_else(|_| "/tmp".into());
                PathBuf::from(home).join(".local/share/sketchup-mcp/server/index.mjs")
            });
        let enhanced = env::var("SKETCHUP_MCP_ENHANCED")
            .map(|v| v.trim() != "0")
            .unwrap_or(true);
        Self {
            upstream_path,
            enhanced,
        }
    }
}

fn find_node_binary() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("SKETCHUP_MCP_NODE") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join("node");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    let home = env::var("HOME").unwrap_or_default();
    let fallbacks = [
        format!("{home}/nodejs/bin/node"),
        "/opt/homebrew/bin/node".to_string(),
        "/usr/local/bin/node".to_string(),
        "/Applications/ChatGPT.app/Contents/Resources/node".to_string(),
    ];
    for f in fallbacks {
        let p = PathBuf::from(f);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn find_sketchup_app(explicit: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    let mut versions: Vec<(u32, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir("/Applications") {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if let Some(rest) = s.strip_prefix("SketchUp ") {
                if let Ok(year) = rest.parse::<u32>() {
                    let app = entry.path().join("SketchUp.app");
                    if app.exists() {
                        versions.push((year, app));
                    }
                }
            }
        }
    }
    versions.sort_by_key(|a| std::cmp::Reverse(a.0));
    versions.into_iter().next().map(|(_, p)| p)
}

fn parse_jsonish(v: Value) -> Value {
    if let Value::String(ref s) = v {
        let t = s.trim();
        if (t.starts_with('[') && t.ends_with(']')) || (t.starts_with('{') && t.ends_with('}')) {
            if let Ok(parsed) = serde_json::from_str::<Value>(t) {
                return parsed;
            }
        }
    }
    v
}

fn normalize_args(raw: Option<Value>) -> Value {
    let Some(Value::Object(map)) = raw else {
        return json!({});
    };
    let mut out = Map::new();
    for (k, v) in map {
        out.insert(k, parse_jsonish(v));
    }
    Value::Object(out)
}

fn ok_text(data: Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": serde_json::to_string(&data).unwrap_or_else(|_| "{}".into()) }]
    })
}

fn err_text(msg: impl AsRef<str>) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": msg.as_ref() }]
    })
}

fn parse_ruby_json_result(tool_res: &Value) -> Result<Value, String> {
    let blocks = tool_res
        .get("content")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let raw_text: String = blocks
        .iter()
        .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
        .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
        .collect::<Vec<_>>()
        .join("\n");

    if tool_res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
        return Err(if raw_text.is_empty() {
            "SketchUp run_ruby failed".to_string()
        } else {
            raw_text
        });
    }

    let stdout_str = serde_json::from_str::<Value>(&raw_text)
        .ok()
        .and_then(|v| v.get("stdout").and_then(|s| s.as_str()).map(String::from))
        .unwrap_or_else(|| raw_text.clone());

    let Some(idx) = stdout_str.rfind(JSON_SENTINEL) else {
        let preview: String = raw_text.chars().take(300).collect();
        return Err(format!(
            "Unexpected SketchUp Ruby response (missing JSON payload): {preview}"
        ));
    };
    let rest = &stdout_str[idx + JSON_SENTINEL.len()..];
    let first_line = rest.lines().next().unwrap_or("");
    serde_json::from_str(first_line)
        .map_err(|e| format!("Failed to parse Ruby JSON payload: {e}"))
}

// ---- Lazy Upstream Child Client ----

struct UpstreamClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    init_result: Value,
}

impl UpstreamClient {
    fn spawn(upstream_path: &Path, init_params: &Value) -> Result<Self, String> {
        if !upstream_path.is_file() {
            return Err(format!(
                "Upstream sketchup-mcp script not found at {}",
                upstream_path.display()
            ));
        }
        let node = find_node_binary().ok_or_else(|| {
            "Could not locate Node.js binary to launch upstream sketchup-mcp (set SKETCHUP_MCP_NODE)."
                .to_string()
        })?;
        let mut child = Command::new(&node)
            .arg(upstream_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("Failed to spawn {} {}: {e}", node.display(), upstream_path.display()))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Failed to acquire upstream stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to acquire upstream stdout".to_string())?;

        let mut client = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            init_result: Value::Null,
        };
        let init_res = client.request("initialize", Some(init_params.clone()))?;
        client.notify("notifications/initialized", None)?;
        client.init_result = init_res;
        Ok(client)
    }

    fn notify(&mut self, method: &str, params: Option<Value>) -> Result<(), String> {
        let msg = if let Some(p) = params {
            json!({ "jsonrpc": "2.0", "method": method, "params": p })
        } else {
            json!({ "jsonrpc": "2.0", "method": method })
        };
        writeln!(self.stdin, "{msg}").map_err(|e| format!("Upstream write failed: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("Upstream flush failed: {e}"))
    }

    fn request(&mut self, method: &str, params: Option<Value>) -> Result<Value, String> {
        let id = format!("su_rs_{}", self.next_id);
        self.next_id += 1;
        let msg = if let Some(p) = params {
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": p })
        } else {
            json!({ "jsonrpc": "2.0", "id": id, "method": method })
        };
        writeln!(self.stdin, "{msg}").map_err(|e| format!("Upstream write failed: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("Upstream flush failed: {e}"))?;

        let mut line = String::new();
        loop {
            line.clear();
            let n = self
                .stdout
                .read_line(&mut line)
                .map_err(|e| format!("Upstream read failed: {e}"))?;
            if n == 0 {
                return Err("Upstream sketchup-mcp closed stdout unexpectedly".to_string());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(resp) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if resp.get("id").and_then(|v| v.as_str()) == Some(id.as_str()) {
                if let Some(err) = resp.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Upstream MCP error");
                    return Err(msg.to_string());
                }
                return Ok(resp.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}

impl Drop for UpstreamClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---- Server State ----

struct McpServer {
    cfg: McpConfig,
    init_params: Value,
    upstream: Option<UpstreamClient>,
}

impl McpServer {
    fn new(cfg: McpConfig) -> Self {
        Self {
            cfg,
            init_params: json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "sketchup-mcp-rs", "version": SERVER_VERSION }
            }),
            upstream: None,
        }
    }

    fn ensure_upstream(&mut self) -> Result<&mut UpstreamClient, String> {
        if self.upstream.is_none() {
            let client = UpstreamClient::spawn(&self.cfg.upstream_path, &self.init_params)?;
            self.upstream = Some(client);
        }
        Ok(self.upstream.as_mut().unwrap())
    }

    fn call_upstream_tool(&mut self, name: &str, args: Value) -> Result<Value, String> {
        self.ensure_upstream()?
            .request("tools/call", Some(json!({ "name": name, "arguments": args })))
    }

    fn run_ruby_json(&mut self, code: String, undo_step: bool) -> Result<Value, String> {
        let res = self.call_upstream_tool(
            "run_ruby",
            json!({ "code": code, "undo_step": undo_step }),
        )?;
        parse_ruby_json_result(&res)
    }

    fn handle_headless_tool(&self, name: &str, args: &Value) -> Result<Value, String> {
        let req_path = |key: &str| -> Result<PathBuf, String> {
            let s = args
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("'{key}' is required"))?;
            Ok(PathBuf::from(s))
        };

        match name {
            "skp_headless_info" => {
                let p = req_path("path")?;
                let expected = args.get("expected_version").and_then(|v| v.as_str());
                let req_thumb = args
                    .get("require_thumbnail")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let ext_thumb = args
                    .get("extract_thumbnail")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from);
                headless_info(&p, expected, req_thumb, ext_thumb.as_deref())
            }
            "skp_headless_scenes" => {
                let p = req_path("path")?;
                let filter = args.get("filter").and_then(|v| v.as_str());
                let inc_cam = args
                    .get("include_camera")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let inc_tags = args
                    .get("include_hidden_tags")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
                headless_scenes(&p, filter, inc_cam, inc_tags, limit)
            }
            "skp_headless_tags_materials" => {
                let p = req_path("path")?;
                let filter = args.get("filter").and_then(|v| v.as_str());
                let inc_defs = args
                    .get("include_definitions")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
                headless_tags_materials(&p, filter, inc_defs, limit)
            }
            "skp_headless_hierarchy" => {
                let p = req_path("path")?;
                let max_depth = args.get("max_depth").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
                let max_nodes = args.get("max_nodes").and_then(|v| v.as_u64()).unwrap_or(250) as usize;
                let inc_hidden = args
                    .get("include_hidden")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let inc_bounds = args
                    .get("include_bounds")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                headless_hierarchy(&p, max_depth, max_nodes, inc_hidden, inc_bounds)
            }
            "skp_headless_find" => {
                let p = req_path("path")?;
                let within = args
                    .get("within_bounds_mm")
                    .and_then(|v| v.as_array())
                    .and_then(|arr| {
                        if arr.len() == 6 {
                            let mut b = [0.0f64; 6];
                            for (i, item) in arr.iter().enumerate() {
                                b[i] = item.as_f64()?;
                            }
                            Some(b)
                        } else {
                            None
                        }
                    });
                headless_find(
                    &p,
                    args.get("name").and_then(|v| v.as_str()),
                    args.get("tag").and_then(|v| v.as_str()),
                    args.get("definition").and_then(|v| v.as_str()),
                    args.get("type").and_then(|v| v.as_str()),
                    args.get("hidden").and_then(|v| v.as_bool()),
                    within,
                    args.get("max_depth").and_then(|v| v.as_u64()).unwrap_or(6) as usize,
                    args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize,
                )
            }
            "skp_headless_export_obj" => {
                let p = req_path("path")?;
                let folder = req_path("folder")?;
                headless_export_obj(
                    &p,
                    &folder,
                    args.get("name").and_then(|v| v.as_str()),
                    args.get("scene").and_then(|v| v.as_str()),
                    args.get("doublesided_faces")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    args.get("export_cameras")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true),
                    args.get("export_sun")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true),
                    args.get("export_lights")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true),
                    args.get("overwrite")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                )
            }
            "skp_headless_save_version" => {
                let p = req_path("path")?;
                let out_p = req_path("output_path")?;
                let ver = args
                    .get("version")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "'version' is required".to_string())?;
                headless_save_version(
                    &p,
                    &out_p,
                    ver,
                    args.get("fix_errors")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    args.get("orient_faces")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    args.get("purge_unused")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    args.get("overwrite")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                )
            }
            _ => Err(format!("Unknown headless tool '{name}'")),
        }
    }

    fn handle_capture_views(&mut self, args: &Value) -> Result<Value, String> {
        let keep_dir = args
            .get("output_dir")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let temp_dir = if keep_dir.is_none() {
            Some(
                TempDir::new()
                    .map_err(|e| format!("Failed to create temp dir for capture_views: {e}"))?,
            )
        } else {
            None
        };
        let work_dir = keep_dir
            .as_deref()
            .unwrap_or_else(|| temp_dir.as_ref().unwrap().path());

        let mut merged = args.clone();
        if let Value::Object(ref mut m) = merged {
            m.insert(
                "output_dir".into(),
                json!(work_dir.to_string_lossy().to_string()),
            );
        }
        let data = self.run_ruby_json(build_capture_views(&merged), false)?;
        let mut content: Vec<Value> = Vec::new();
        let mut meta_caps: Vec<Value> = Vec::new();

        if let Some(caps) = data.get("captures").and_then(|v| v.as_array()) {
            for cap in caps {
                let fp = cap.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let fmt = cap.get("format").and_then(|v| v.as_str()).unwrap_or("jpg");
                let bytes = fs::read(fp)
                    .map_err(|e| format!("Failed to read captured image '{fp}': {e}"))?;
                let mime = if fmt == "png" {
                    "image/png"
                } else {
                    "image/jpeg"
                };
                content.push(json!({
                    "type": "image",
                    "data": B64.encode(&bytes),
                    "mimeType": mime
                }));
                let mut m = Map::new();
                m.insert("label".into(), cap["label"].clone());
                m.insert("width".into(), cap["width"].clone());
                m.insert("height".into(), cap["height"].clone());
                m.insert("size_bytes".into(), cap["size_bytes"].clone());
                m.insert("format".into(), cap["format"].clone());
                if keep_dir.is_some() {
                    m.insert("path".into(), cap["path"].clone());
                }
                meta_caps.push(Value::Object(m));
            }
        }
        content.push(json!({
            "type": "text",
            "text": serde_json::to_string(&json!({
                "count": meta_caps.len(),
                "restored": data.get("restored").and_then(|v| v.as_bool()).unwrap_or(false),
                "captures": meta_caps
            })).unwrap()
        }));
        Ok(json!({ "content": content }))
    }

    fn handle_ping(&mut self, args: Value) -> Result<Value, String> {
        let res = self.call_upstream_tool("ping", args)?;
        let raw = res
            .get("content")
            .and_then(|c| c.as_array())
            .and_then(|a| {
                a.iter()
                    .find(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
            })
            .and_then(|b| b.get("text").and_then(|t| t.as_str()))
            .unwrap_or("");
        if res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
            let low = raw.to_ascii_lowercase();
            if low.contains("undefined method") && low.contains("title") && low.contains("nil") {
                return Ok(ok_text(json!({
                    "connected": true,
                    "model": null,
                    "welcome_screen": true,
                    "engine": format!("sketchup-mcp-rs/{SERVER_VERSION}"),
                    "note": "SketchUp bridge is running on the Welcome screen with no active model. Call open_model or new_model first (or use skp_headless_* without desktop SketchUp)."
                })));
            }
            return Ok(res);
        }
        if let Ok(Value::Object(mut parsed)) = serde_json::from_str::<Value>(raw) {
            parsed.insert(
                "engine".into(),
                json!(format!("sketchup-mcp-rs/{SERVER_VERSION}")),
            );
            parsed.insert("headless_available".into(), json!(true));
            return Ok(ok_text(Value::Object(parsed)));
        }
        Ok(res)
    }

    fn handle_tool_call(&mut self, name: &str, raw_args: Option<Value>) -> Value {
        let args = normalize_args(raw_args);

        // 1. Native Rust headless tools (zero Node spawn, zero desktop SketchUp required!)
        if is_headless_tool(name) {
            return match self.handle_headless_tool(name, &args) {
                Ok(val) => ok_text(val),
                Err(e) => err_text(e),
            };
        }

        // 2. Enhanced desktop live tools & decorated upstream tools
        let result: Result<Value, String> = (|| match name {
            "ping" => self.handle_ping(args),
            "ensure_sketchup" => {
                let first = self.handle_ping(json!({}))?;
                let first_err = first.get("isError").and_then(|v| v.as_bool()) == Some(true);
                let first_text = first
                    .pointer("/content/0/text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !first_err {
                    let parsed: Value =
                        serde_json::from_str(first_text).unwrap_or_else(|_| json!(first_text));
                    let req_path = args.get("path").and_then(|v| v.as_str());
                    let no_model = parsed.get("model").is_none_or(|v| v.is_null())
                        || parsed.get("welcome_screen").and_then(|v| v.as_bool()) == Some(true);
                    if let Some(p) = req_path {
                        if no_model {
                            let _ = self.call_upstream_tool("open_model", json!({ "path": p }))?;
                            let info = self.call_upstream_tool("model_info", json!({}))?;
                            let info_json: Value = info
                                .pointer("/content/0/text")
                                .and_then(|v| v.as_str())
                                .and_then(|s| serde_json::from_str(s).ok())
                                .unwrap_or(Value::Null);
                            return Ok(ok_text(json!({
                                "launched": false,
                                "opened": p,
                                "status": parsed,
                                "model_info": info_json
                            })));
                        }
                    }
                    return Ok(ok_text(json!({
                        "launched": false,
                        "already_running": true,
                        "status": parsed
                    })));
                }

                let app = find_sketchup_app(args.get("app_path").and_then(|v| v.as_str()))
                    .ok_or_else(|| {
                        "Could not locate SketchUp.app under /Applications/SketchUp YYYY."
                            .to_string()
                    })?;
                let mut cmd = Command::new("open");
                cmd.arg("-a").arg(&app);
                if let Some(p) = args.get("path").and_then(|v| v.as_str()) {
                    cmd.arg(p);
                }
                let st = cmd
                    .status()
                    .map_err(|e| format!("Failed to launch SketchUp: {e}"))?;
                if !st.success() {
                    return Err(format!("open -a {} failed with status {st}", app.display()));
                }
                let wait_sec = args
                    .get("wait_sec")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(25)
                    .clamp(2, 120);
                let deadline = Instant::now() + Duration::from_secs(wait_sec);
                while Instant::now() < deadline {
                    thread::sleep(Duration::from_secs(1));
                    if let Ok(probe) = self.handle_ping(json!({})) {
                        if probe.get("isError").and_then(|v| v.as_bool()) != Some(true) {
                            let t = probe
                                .pointer("/content/0/text")
                                .and_then(|v| v.as_str())
                                .unwrap_or("{}");
                            let status: Value =
                                serde_json::from_str(t).unwrap_or_else(|_| json!(t));
                            return Ok(ok_text(json!({
                                "launched": true,
                                "app": app.to_string_lossy(),
                                "opened": args.get("path").cloned().unwrap_or(Value::Null),
                                "status": status
                            })));
                        }
                    }
                }
                Err(format!(
                    "Launched {}, but SU MCP Bridge did not respond within {wait_sec}s. Check Extensions > SU MCP Bridge > Status (or dismiss the Welcome screen).",
                    app.display()
                ))
            }
            "get_hierarchy" => Ok(ok_text(self.run_ruby_json(build_get_hierarchy(&args), false)?)),
            "find_entities" => Ok(ok_text(self.run_ruby_json(build_find_entities(&args), false)?)),
            "inspect_entity" => Ok(ok_text(self.run_ruby_json(build_inspect_entity(&args), false)?)),
            "list_scenes" => Ok(ok_text(self.run_ruby_json(build_list_scenes(&args), false)?)),
            "manage_scene" => {
                let ro = args.get("action").and_then(|v| v.as_str()) == Some("activate");
                Ok(ok_text(self.run_ruby_json(build_manage_scene(&args), !ro)?))
            }
            "set_camera" => Ok(ok_text(self.run_ruby_json(build_set_camera(&args), false)?)),
            "set_visibility" => Ok(ok_text(self.run_ruby_json(build_set_visibility(&args), true)?)),
            "set_shadow_info" => {
                let has_writes = args
                    .as_object()
                    .is_some_and(|m| m.values().any(|v| !v.is_null()));
                Ok(ok_text(
                    self.run_ruby_json(build_set_shadow_info(&args), has_writes)?,
                ))
            }
            "capture_views" => self.handle_capture_views(&args),
            "edit_material" => Ok(ok_text(self.run_ruby_json(build_edit_material(&args), true)?)),
            "fix_geometry" => Ok(ok_text(self.run_ruby_json(build_fix_geometry(&args), true)?)),
            "save_model" => {
                let target = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from);
                let overwrite = args
                    .get("overwrite")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Some(ref tp) = target {
                    if !overwrite && tp.exists() {
                        return Err(format!(
                            "{} already exists: ask the user before replacing it (overwrite=true), or choose another file name.",
                            tp.display()
                        ));
                    }
                    if let Some(parent) = tp.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                }
                let ver = args
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if !ver.is_empty() && !ver.eq_ignore_ascii_case("current") {
                    let mut r = self.run_ruby_json(
                        build_save_model_versioned(&json!({
                            "path": target.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
                            "version": ver
                        })),
                        false,
                    )?;
                    if let Some(sp) = r.get("path").and_then(|v| v.as_str()) {
                        let hv = read_skp_header_version(Path::new(sp));
                        r["skp_header_version"] = json!(hv);
                    }
                    return Ok(ok_text(r));
                }
                let mut up_args = Map::new();
                if let Some(ref tp) = target {
                    up_args.insert("path".into(), json!(tp.to_string_lossy()));
                }
                if let Some(ov) = args.get("overwrite") {
                    up_args.insert("overwrite".into(), ov.clone());
                }
                let up_res = self.call_upstream_tool("save_model", Value::Object(up_args))?;
                if up_res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
                    return Ok(up_res);
                }
                let txt = up_res
                    .pointer("/content/0/text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("{}");
                if let Ok(Value::Object(mut parsed)) = serde_json::from_str::<Value>(txt) {
                    let saved_path = parsed
                        .get("path")
                        .and_then(|v| v.as_str())
                        .map(PathBuf::from)
                        .or(target);
                    let ok = parsed.get("ok").and_then(|v| v.as_bool()) == Some(true);
                    let Some(sp) = saved_path else {
                        return Err(format!("SketchUp save_model failed ({txt})."));
                    };
                    if !ok || !sp.is_file() {
                        return Err(format!("SketchUp save_model failed ({txt})."));
                    }
                    let sz = fs::metadata(&sp).map(|m| m.len()).unwrap_or(0);
                    let hv = read_skp_header_version(&sp);
                    parsed.insert("path".into(), json!(sp.to_string_lossy()));
                    parsed.insert("size_bytes".into(), json!(sz));
                    parsed.insert("skp_header_version".into(), json!(hv));
                    return Ok(ok_text(Value::Object(parsed)));
                }
                Ok(up_res)
            }
            "screenshot"
                if args
                    .get("format")
                    .and_then(|v| v.as_str())
                    .unwrap_or("png")
                    .eq_ignore_ascii_case("jpeg") =>
            {
                let w = args.get("width").and_then(|v| v.as_u64());
                let h = args.get("height").and_then(|v| v.as_u64());
                let max_size = match (w, h) {
                    (Some(a), Some(b)) => a.max(b),
                    (Some(a), None) => a,
                    (None, Some(b)) => b,
                    (None, None) => args.get("max_size").and_then(|v| v.as_u64()).unwrap_or(1024),
                };
                let view = args
                    .get("view")
                    .and_then(|v| v.as_str())
                    .unwrap_or("current");
                let quality = args.get("quality").and_then(|v| v.as_f64()).unwrap_or(0.85);
                self.handle_capture_views(&json!({
                    "views": [view],
                    "format": "jpeg",
                    "max_size": max_size,
                    "quality": quality
                }))
            }
            "undo" => match self.run_ruby_json(build_sync_undo(), false) {
                Ok(r) => Ok(ok_text(r)),
                Err(_) => self.call_upstream_tool("undo", args),
            },
            "export_for_render" => {
                let export_sun = args
                    .get("export_sun")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let doublesided = args
                    .get("doublesided_faces")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let blender_script = args
                    .get("blender_script")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut rest = args.as_object().cloned().unwrap_or_default();
                rest.remove("export_sun");
                rest.remove("doublesided_faces");
                rest.insert("blender_script".into(), json!(blender_script));

                let up_res = self.call_upstream_tool("export_for_render", Value::Object(rest))?;
                if up_res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
                    return Ok(up_res);
                }
                let txt = up_res
                    .pointer("/content/0/text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("{}");
                let Ok(mut parsed) = serde_json::from_str::<Value>(txt) else {
                    return Ok(up_res);
                };
                if let Some(obj_path) = parsed
                    .pointer("/files/obj")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                {
                    if doublesided {
                        let ds = self.run_ruby_json(
                            build_export_obj_with_options(
                                &json!({ "path": obj_path, "doublesided_faces": true }),
                            ),
                            false,
                        )?;
                        parsed["doublesided_faces"] = json!(
                            ds.get("doublesided_faces").and_then(|v| v.as_bool()) == Some(true)
                        );
                        parsed["faces_given_inherited_material"] =
                            ds["faces_given_inherited_material"].clone();
                    }
                    if export_sun {
                        match self.run_ruby_json(build_read_shadow_sun(), false) {
                            Ok(sun) => {
                                let sun_path = if obj_path.to_ascii_lowercase().ends_with(".obj") {
                                    format!("{}_sun.json", &obj_path[..obj_path.len() - 4])
                                } else {
                                    format!("{obj_path}_sun.json")
                                };
                                let _ = fs::write(
                                    &sun_path,
                                    serde_json::to_string_pretty(&sun).unwrap_or_else(|_| "{}".into()),
                                );
                                if let Some(files) =
                                    parsed.get_mut("files").and_then(|v| v.as_object_mut())
                                {
                                    files.insert("sun".into(), json!(sun_path));
                                }
                                parsed["sun"] = json!({
                                    "display": sun["display"],
                                    "sun_elevation_deg": sun["sun_elevation_deg"],
                                    "sun_azimuth_deg": sun["sun_azimuth_deg"],
                                    "time_local_iso": sun["time_local_iso"]
                                });
                            }
                            Err(e) => {
                                let mut notes = parsed
                                    .get("notes")
                                    .and_then(|v| v.as_array())
                                    .cloned()
                                    .unwrap_or_default();
                                notes.push(json!(format!("Sun metadata not exported: {e}")));
                                parsed["notes"] = Value::Array(notes);
                            }
                        }
                    }
                }
                Ok(ok_text(parsed))
            }
            _ => self.call_upstream_tool(name, args),
        })();

        match result {
            Ok(v) => v,
            Err(e) => err_text(e),
        }
    }

    fn handle_request(&mut self, msg: Value) -> Option<Value> {
        let id = msg.get("id")?.clone();
        let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = msg.get("params").cloned();

        if !self.cfg.enhanced {
            let res = self
                .ensure_upstream()
                .and_then(|up| up.request(method, params));
            return Some(match res {
                Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
                Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": e } }),
            });
        }

        let res: Result<Value, String> = match method {
            "initialize" => {
                if let Some(p) = params {
                    self.init_params = p;
                }
                let proto = self
                    .init_params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-03-26");
                // Fast native Rust initialize (does not spawn Node until tools/list or a desktop tool is called).
                Ok(json!({
                    "protocolVersion": proto,
                    "serverInfo": {
                        "name": "sketchup",
                        "version": SERVER_VERSION
                    },
                    "capabilities": {
                        "tools": {}
                    },
                    "instructions": EXTRA_INSTRUCTIONS.trim()
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => {
                match self
                    .ensure_upstream()
                    .and_then(|up| up.request("tools/list", params))
                {
                    Ok(mut up_res) => {
                        let stock = up_res
                            .get("tools")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();
                        let decorated = decorate_stock_tools(stock);
                        up_res["tools"] = Value::Array(decorated);
                        Ok(up_res)
                    }
                    Err(_) => {
                        // Graceful headless-only fallback if upstream sketchup-mcp isn't installed
                        Ok(json!({ "tools": headless_tools() }))
                    }
                }
            }
            "tools/call" => {
                let name = params
                    .as_ref()
                    .and_then(|p| p.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let arguments = params.as_ref().and_then(|p| p.get("arguments")).cloned();
                Ok(self.handle_tool_call(name, arguments))
            }
            _ => self
                .ensure_upstream()
                .and_then(|up| up.request(method, params)),
        };

        Some(match res {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(e) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": e } })
            }
        })
    }
}

pub fn run_mcp_stdio(cfg: McpConfig) -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut server = McpServer::new(cfg);

    for line_res in stdin.lock().lines() {
        let line = line_res.map_err(|e| format!("stdin read error: {e}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if msg.get("id").is_none() {
            // Notification: forward to upstream only if already spawned
            if let Some(ref mut up) = server.upstream {
                if let Some(method) = msg.get("method").and_then(|v| v.as_str()) {
                    let _ = up.notify(method, msg.get("params").cloned());
                }
            }
            continue;
        }
        if let Some(resp) = server.handle_request(msg) {
            writeln!(out, "{resp}").map_err(|e| format!("stdout write error: {e}"))?;
            out.flush().map_err(|e| format!("stdout flush error: {e}"))?;
        }
    }
    Ok(())
}
