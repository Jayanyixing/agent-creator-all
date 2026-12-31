//! Unified JSON-RPC 2.0 MCP stdio server combining:
//! 1. Native Rust Headless Engine (`skp_headless_*`) via `SketchUpAPI.framework` (never spawns Node or desktop SketchUp).
//! 2. Direct Rust TCP transport, 12 enhanced desktop tools and an opt-in Node compatibility proxy,
//!    with bounded timeouts, dead-child recovery (no auto-replay of writes), single-handshake passthrough,
//!    and strict receipt validation.

#[path = "../../../rust/pipe_io.rs"]
pub(crate) mod pipe_io;

use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::{json, Map, Value};
use tempfile::TempDir;

use crate::bridge::Dispatch;
use crate::ffi::FileIdentity;
use crate::headless::{
    audit_skp_container, canonicalize_strict, disabled_metadata, headless_export_obj,
    headless_extract_thumbnail, headless_find, headless_hierarchy, headless_info,
    headless_save_version, headless_scenes, headless_tags_materials, normalize_path_best_effort,
    paths_refer_to_same_file, publish_staged_files_transactionally, validate_export_stem,
    validate_jpeg_bytes, validate_png_bytes,
};
use crate::ruby_ops::{
    build_capture_views, build_edit_material, build_export_obj_with_options, build_find_entities,
    build_fix_geometry, build_get_hierarchy, build_inspect_entity, build_list_scenes,
    build_manage_scene, build_read_shadow_sun, build_save_model_versioned, build_set_camera,
    build_set_shadow_info, build_set_visibility, build_sync_undo, JSON_SENTINEL,
};
use crate::tools::{
    decorate_stock_tools, desktop_extra_tools, headless_tools, is_headless_tool, EXTRA_INSTRUCTIONS,
};
use crate::version::{parse_version_spec, SkpVersionSpec};

pub const SERVER_VERSION: &str =
    concat!(env!("CARGO_PKG_VERSION"), "+", env!("SKETCHUP_MCP_GIT_SHA"));

pub struct McpConfig {
    pub upstream_path: Option<PathBuf>,
    pub enhanced: bool,
    pub upstream_timeout_sec: u64,
}

impl McpConfig {
    pub fn resolve(upstream_override: Option<PathBuf>) -> Self {
        let upstream_path = crate::bridge::setting("SKETCHUP_MCP_UPSTREAM")
            .filter(|_| {
                crate::bridge::setting("SKETCHUP_MCP_NATIVE_BRIDGE").as_deref() != Some("1")
            })
            .map(|path| upstream_override.unwrap_or_else(|| PathBuf::from(path)));
        let enhanced = env::var("SKETCHUP_MCP_ENHANCED")
            .map(|v| v.trim() != "0")
            .unwrap_or(true);
        let upstream_timeout_sec = env::var("SKETCHUP_MCP_TIMEOUT")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(120)
            .clamp(5, 3600);
        Self {
            upstream_path,
            enhanced,
            upstream_timeout_sec,
        }
    }
}

pub(crate) fn find_node_binary() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("SKETCHUP_MCP_NODE") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            #[cfg(windows)]
            {
                let cand_exe = dir.join("node.exe");
                if cand_exe.is_file() {
                    return Some(cand_exe);
                }
            }
            let cand = dir.join("node");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    #[cfg(windows)]
    {
        let mut fallbacks: Vec<PathBuf> = Vec::new();
        for key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = env::var_os(key).filter(|v| !v.is_empty()) {
                fallbacks.push(PathBuf::from(base).join("nodejs").join("node.exe"));
            }
        }
        if let Some(local) = env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            fallbacks.push(
                PathBuf::from(local)
                    .join("Programs")
                    .join("nodejs")
                    .join("node.exe"),
            );
        }
        if let Some(home) = crate::win_fs::home_dir() {
            fallbacks.push(home.join("nodejs").join("node.exe"));
        }
        for p in fallbacks {
            if p.is_file() {
                return Some(p);
            }
        }
        return None;
    }
    #[cfg(not(windows))]
    {
        let home = crate::win_fs::home_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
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
}

fn find_sketchup_app(explicit: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    #[cfg(windows)]
    {
        if let Ok(install_dir) = env::var("SKETCHUP_INSTALL_DIR") {
            let base = PathBuf::from(install_dir.trim());
            for cand in [
                base.join("SketchUp.exe"),
                base.join("SketchUp").join("SketchUp.exe"),
            ] {
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        if let Ok(dll_path) = env::var("SKETCHUP_API_DLL") {
            if let Some(parent) = Path::new(dll_path.trim()).parent() {
                let cand = parent.join("SketchUp.exe");
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        let mut versions: Vec<(u32, String, PathBuf)> = Vec::new();
        let mut scan_roots = Vec::new();
        let pf = env::var_os("ProgramFiles")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        scan_roots.push(pf.join("SketchUp"));
        if let Some(local) = env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            scan_roots.push(PathBuf::from(local).join("Programs").join("SketchUp"));
        }
        for root in scan_roots {
            if let Ok(rd) = fs::read_dir(&root) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let year = name
                        .split(|c: char| !c.is_ascii_digit())
                        .filter(|s| !s.is_empty())
                        .last()
                        .and_then(|s| s.parse::<u32>().ok())
                        .unwrap_or(0);
                    for cand in [
                        entry.path().join("SketchUp.exe"),
                        entry.path().join("SketchUp").join("SketchUp.exe"),
                    ] {
                        if cand.is_file() {
                            versions.push((year, name.to_ascii_lowercase(), cand));
                            break;
                        }
                    }
                }
            }
        }
        versions.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        versions.into_iter().next().map(|(_, _, p)| p)
    }
    #[cfg(not(windows))]
    {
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
}

// Fields owned by the bridge use their declared types. Upstream tools handle
// their own JSON-compatible arguments. In particular, never reinterpret a
// string such as a regular expression, scene name, filename or Ruby program.
fn matches_number_bounds(n: f64, spec: &Value) -> bool {
    if !n.is_finite() {
        return false;
    }
    if let Some(min) = spec["minimum"].as_f64() {
        if n < min {
            return false;
        }
    }
    if let Some(max) = spec["maximum"].as_f64() {
        if n > max {
            return false;
        }
    }
    if let Some(ex_min) = spec["exclusiveMinimum"].as_f64() {
        if n <= ex_min {
            return false;
        }
    }
    if let Some(ex_max) = spec["exclusiveMaximum"].as_f64() {
        if n >= ex_max {
            return false;
        }
    }
    true
}

fn matches_field(value: &Value, spec: &Value) -> bool {
    if let Some(variants) = spec["oneOf"].as_array() {
        return variants.iter().any(|variant| matches_field(value, variant));
    }
    if let Some(choices) = spec["enum"].as_array() {
        return choices.contains(value);
    }
    match spec["type"].as_str() {
        Some("array") => value.as_array().is_some_and(|items| {
            let n = items.len() as u64;
            n >= spec["minItems"].as_u64().unwrap_or(0)
                && n <= spec["maxItems"].as_u64().unwrap_or(u64::MAX)
                && items.iter().all(|item| matches_field(item, &spec["items"]))
        }),
        Some("object") => value.is_object(),
        Some("string") => value.is_string(),
        Some("integer") => {
            (value.is_i64() || value.is_u64())
                && value
                    .as_f64()
                    .is_some_and(|n| matches_number_bounds(n, spec))
        }
        Some("number") => value
            .as_f64()
            .is_some_and(|n| matches_number_bounds(n, spec)),
        Some("boolean") => value.is_boolean(),
        _ => true,
    }
}

fn normalize_args(name: &str, raw: Option<Value>) -> Result<Value, String> {
    static SCHEMAS: OnceLock<Vec<Value>> = OnceLock::new();
    let schemas = SCHEMAS.get_or_init(|| {
        let mut tools = headless_tools();
        tools.extend(desktop_extra_tools());
        tools
    });
    let mut args = raw.unwrap_or_else(|| json!({}));
    let map = args
        .as_object_mut()
        .ok_or("Tool arguments must be an object")?;
    if let Some(tool) = schemas.iter().find(|tool| tool["name"] == name) {
        let schema = &tool["inputSchema"];
        if let Some(required) = schema["required"].as_array() {
            for key in required.iter().filter_map(Value::as_str) {
                if !map.contains_key(key) {
                    return Err(format!("'{key}' is required"));
                }
            }
        }
        for (key, value) in map.iter_mut() {
            let Some(spec) = schema["properties"].get(key) else {
                continue;
            };
            if let Some(raw) = value.as_str() {
                let structured = matches!(spec["type"].as_str(), Some("array" | "object"))
                    || (spec["oneOf"].is_array() && raw.trim_start().starts_with('['));
                if structured {
                    *value = serde_json::from_str(raw).map_err(|_| format!("Invalid {key}"))?;
                }
            }
            if !matches_field(value, spec) {
                return Err(format!("Invalid {key}"));
            }
        }
        if let Some(bounds) = map
            .get("within_bounds_mm")
            .and_then(Value::as_array)
            .filter(|_| matches!(name, "skp_headless_find" | "find_entities"))
        {
            if (0..3).any(|i| bounds[i].as_f64() > bounds[i + 3].as_f64()) {
                return Err(
                    "Invalid within_bounds_mm: minimum must not exceed maximum on any axis".into(),
                );
            }
        }
    } else if matches!(name, "save_model" | "export_for_render" | "screenshot") {
        for (tool, key) in [("screenshot", "view"), ("export_for_render", "name")] {
            if name == tool && map.get(key).is_some_and(Value::is_null) {
                map.remove(key);
            }
        }
        if name == "save_model"
            && map.get("path").is_some_and(|path| {
                path.is_null() || path.as_str().is_some_and(|s| s.trim().is_empty())
            })
        {
            map.remove("path");
        }
        for key in [
            "path",
            "version",
            "folder",
            "output_dir",
            "name",
            "view",
            "format",
        ] {
            if map.get(key).is_some_and(|v| !v.is_string()) {
                return Err(format!("Invalid {key}"));
            }
        }
        for key in [
            "overwrite",
            "export_cameras",
            "export_lights",
            "export_sun",
            "blender_script",
            "doublesided_faces",
        ] {
            if map.get(key).is_some_and(|v| !v.is_boolean()) {
                return Err(format!("Invalid {key}"));
            }
        }
        if name == "screenshot"
            && map
                .get("view")
                .and_then(Value::as_str)
                .is_some_and(|v| v.trim().is_empty())
        {
            map.remove("view");
        }
        if name == "screenshot" {
            if map
                .get("format")
                .is_some_and(|x| !matches!(x.as_str(), Some("png" | "jpeg")))
                || map
                    .get("quality")
                    .is_some_and(|x| !x.as_f64().is_some_and(|q| (0.3..=1.).contains(&q)))
            {
                return Err("Invalid screenshot format or quality".into());
            }
            crate::native::validate_screenshot(&args)?;
        }
    }
    Ok(args)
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

fn err_json(data: Value) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": serde_json::to_string(&data).unwrap_or_else(|_| "{}".into()) }]
    })
}

fn extract_tool_text(tool_res: &Value) -> String {
    tool_res
        .get("content")
        .and_then(|v| v.as_array())
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn parse_ruby_json_result(tool_res: &Value) -> Result<Value, String> {
    let raw_text = extract_tool_text(tool_res);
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
    serde_json::from_str(first_line).map_err(|e| format!("Failed to parse Ruby JSON payload: {e}"))
}

fn rel_within_dir(path: &Path, dir_raw: &Path, dir_canon: &Path) -> Option<PathBuf> {
    let rel = path
        .strip_prefix(dir_canon)
        .or_else(|_| path.strip_prefix(dir_raw))
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            normalize_path_best_effort(path)
                .strip_prefix(dir_canon)
                .ok()
                .map(PathBuf::from)
        })?;
    if rel.as_os_str().is_empty() {
        return None;
    }
    for comp in rel.components() {
        if !matches!(comp, Component::Normal(_)) {
            return None;
        }
    }
    Some(rel)
}

pub(crate) fn collect_staged_files(
    base_canon: &Path,
    cur: &Path,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(cur)
        .map_err(|e| format!("Failed to scan staging dir '{}': {e}", cur.display()))?
        .filter_map(|e| e.ok().map(|de| de.path()))
        .collect();
    entries.sort();
    for entry in entries {
        let meta = fs::symlink_metadata(&entry)
            .map_err(|e| format!("Failed to stat staged entry '{}': {e}", entry.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "Refusing to publish unexpected symlink from staging dir: '{}'",
                entry.display()
            ));
        }
        if meta.is_dir() {
            collect_staged_files(base_canon, &entry, out)?;
        } else if meta.is_file() {
            if rel_within_dir(&entry, base_canon, base_canon).is_none() {
                return Err(format!(
                    "Staged file '{}' escaped staging directory",
                    entry.display()
                ));
            }
            out.push(entry);
        }
    }
    Ok(())
}

fn strip_win_verbatim_str(s: &str) -> &str {
    #[cfg(windows)]
    {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            let _ = rest;
            return s;
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return rest;
        }
    }
    s
}

fn rewrite_one_prefix(mut out: String, prefix: &str, real_str: &str) -> String {
    let trimmed = if prefix.len() > 1 {
        prefix.trim_end_matches(['/', '\\'])
    } else {
        prefix
    };
    if trimmed.is_empty() {
        return out;
    }
    let real_clean = if real_str.len() > 1 {
        real_str.trim_end_matches(['/', '\\'])
    } else {
        real_str
    };
    // 1. Escaped double-backslash form (JSON / Python double-quoted literals on Windows)
    if trimmed.contains('\\') {
        let esc_from = trimmed.replace('\\', "\\\\");
        let esc_to = real_clean.replace('\\', "\\\\");
        out = out.replace(&esc_from, &esc_to);
        // 2. Forward-slash form (Ruby/Python normalized paths on Windows)
        let fwd_from = trimmed.replace('\\', "/");
        let fwd_to = real_clean.replace('\\', "/");
        out = out.replace(&fwd_from, &fwd_to);
    }
    // 3. Raw native form
    out.replace(trimmed, real_clean)
}

fn rewrite_string_prefix(
    s: &str,
    staging_canon: &str,
    staging_raw: &str,
    real_str: &str,
) -> String {
    let real_clean = strip_win_verbatim_str(real_str);
    let mut out = s.to_string();
    for cand in [
        staging_canon,
        strip_win_verbatim_str(staging_canon),
        staging_raw,
        strip_win_verbatim_str(staging_raw),
    ] {
        if !cand.is_empty() {
            out = rewrite_one_prefix(out, cand, real_clean);
        }
    }
    out
}

fn rewrite_json_paths(val: &mut Value, staging_canon: &str, staging_raw: &str, real_str: &str) {
    match val {
        Value::String(s) => {
            *s = rewrite_string_prefix(s, staging_canon, staging_raw, real_str);
        }
        Value::Array(arr) => {
            for item in arr {
                rewrite_json_paths(item, staging_canon, staging_raw, real_str);
            }
        }
        Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                rewrite_json_paths(v, staging_canon, staging_raw, real_str);
            }
        }
        _ => {}
    }
}

enum ActivePathError {
    Transient(String),
    Mismatch(String),
}

impl ActivePathError {
    fn into_string(self) -> String {
        match self {
            Self::Transient(s) | Self::Mismatch(s) => s,
        }
    }
}

fn verify_active_model_matches(
    info_res: &Value,
    requested_path: &str,
) -> Result<Value, ActivePathError> {
    let info_txt = extract_tool_text(info_res);
    if info_res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
        return Err(ActivePathError::Transient(format!(
            "model_info failed while verifying '{requested_path}': {info_txt}"
        )));
    }
    let info_json: Value = serde_json::from_str(&info_txt).map_err(|e| {
        ActivePathError::Transient(format!(
            "model_info returned invalid JSON while verifying '{requested_path}': {e}"
        ))
    })?;
    let active_path = info_json
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            ActivePathError::Transient(format!(
                "model_info returned an empty active model path (requested '{requested_path}')"
            ))
        })?;

    let req_p = Path::new(requested_path);
    let act_p = Path::new(active_path);
    let req_canon =
        canonicalize_strict(req_p).unwrap_or_else(|_| normalize_path_best_effort(req_p));
    let act_canon =
        canonicalize_strict(act_p).unwrap_or_else(|_| normalize_path_best_effort(act_p));

    if req_canon != act_canon && !paths_refer_to_same_file(req_p, act_p) {
        return Err(ActivePathError::Mismatch(format!(
            "Active SketchUp model '{}' (canonical '{}') does not match requested '{}' (canonical '{}')",
            active_path,
            act_canon.display(),
            requested_path,
            req_canon.display()
        )));
    }
    Ok(info_json)
}

// ---- Lazy Upstream Child Client with Timeout & Broken-Pipe Recovery ----

enum UpstreamErr {
    /// Transport/process died or timed out -> drop and clear the child so next call reconnects.
    Transport(String),
    /// Upstream stayed alive and returned a JSON-RPC protocol error.
    Rpc { code: i64, message: String },
}

impl UpstreamErr {
    fn into_string(self) -> String {
        match self {
            Self::Transport(s) | Self::Rpc { message: s, .. } => s,
        }
    }

    fn into_error(self) -> Value {
        let (code, message) = match self {
            Self::Transport(message) => (-32603, message),
            Self::Rpc { code, message } => (code, message),
        };
        json!({ "code": code, "message": message })
    }
}

struct UpstreamClient {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Result<String, String>>,
    next_id: u64,
}

impl UpstreamClient {
    fn spawn_raw(upstream_path: &Path) -> Result<Self, String> {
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
            .map_err(|e| {
                format!(
                    "Failed to spawn {} {}: {e}",
                    node.display(),
                    upstream_path.display()
                )
            })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Failed to acquire upstream stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to acquire upstream stdout".to_string())?;

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(Err(
                            "Upstream sketchup-mcp closed stdout unexpectedly".into()
                        ));
                        break;
                    }
                    Ok(_) => {
                        if tx.send(Ok(line.clone())).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("Upstream read failed: {e}")));
                        break;
                    }
                }
            }
        });

        Ok(Self {
            child,
            stdin,
            rx,
            next_id: 1,
        })
    }

    fn spawn_handshaked(upstream_path: &Path, init_params: &Value) -> Result<Self, String> {
        let mut client = Self::spawn_raw(upstream_path)?;
        let handshake_timeout = Duration::from_secs(15);
        let _ = client
            .request_with_timeout("initialize", Some(init_params.clone()), handshake_timeout)
            .map_err(UpstreamErr::into_string)?;
        client
            .notify("notifications/initialized", None)
            .map_err(UpstreamErr::into_string)?;
        Ok(client)
    }

    fn notify(&mut self, method: &str, params: Option<Value>) -> Result<(), UpstreamErr> {
        let msg = if let Some(p) = params {
            json!({ "jsonrpc": "2.0", "method": method, "params": p })
        } else {
            json!({ "jsonrpc": "2.0", "method": method })
        };
        pipe_io::write_line(
            &mut self.stdin,
            &msg,
            Instant::now() + Duration::from_secs(5),
            None,
        )
        .map_err(|e| UpstreamErr::Transport(format!("Upstream write failed: {e}")))
    }

    fn request_with_timeout(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, UpstreamErr> {
        let id = format!("su_rs_{}", self.next_id);
        self.next_id += 1;
        let msg = if let Some(p) = params {
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": p })
        } else {
            json!({ "jsonrpc": "2.0", "id": id, "method": method })
        };
        let deadline = Instant::now() + timeout;
        pipe_io::write_line(&mut self.stdin, &msg, deadline, None).map_err(|e| {
            UpstreamErr::Transport(format!(
                "Upstream write failed: {e}. Check state before retrying."
            ))
        })?;
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(UpstreamErr::Transport(format!(
                    "Upstream sketchup-mcp timed out after {}s on '{method}'",
                    timeout.as_secs()
                )));
            }
            let raw = match self.rx.recv_timeout(rem) {
                Ok(Ok(line)) => line,
                Ok(Err(e)) => return Err(UpstreamErr::Transport(e)),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(UpstreamErr::Transport(format!(
                        "Upstream sketchup-mcp timed out after {}s on '{method}'",
                        timeout.as_secs()
                    )));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(UpstreamErr::Transport(
                        "Upstream sketchup-mcp process exited unexpectedly".to_string(),
                    ));
                }
            };
            let trimmed = raw.trim();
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
                    return Err(UpstreamErr::Rpc {
                        code: err["code"].as_i64().unwrap_or(-32603),
                        message: msg.to_string(),
                    });
                }
                let result = resp.get("result").filter(|v| method != "tools/list" || v["tools"].is_array()).ok_or_else(|| {
                    UpstreamErr::Transport(format!("Missing or invalid response to '{method}'. Check state before retrying."))
                })?;
                if method == "tools/call"
                    && !result["content"].is_array()
                    && !result["structuredContent"].is_object()
                {
                    return Err(UpstreamErr::Transport(
                        "Missing tool result content. Check state before retrying.".into(),
                    ));
                }
                return Ok(result.clone());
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

fn parse_sketchup_app_year(raw: &str) -> Option<i64> {
    let head = raw.trim().split('.').next()?.trim();
    let n = head.parse::<i64>().ok()?;
    if (13..=99).contains(&n) {
        Some(2000 + n)
    } else if (2013..=2099).contains(&n) || (3..=8).contains(&n) {
        Some(n)
    } else {
        None
    }
}

// A save may need to create several directories. Pin the nearest existing
// ancestor, ignoring timestamp changes caused by unrelated sibling files.
fn save_parent_identity(parent: &Path) -> Result<(&Path, u64, u64), String> {
    for dir in parent.ancestors() {
        match fs::metadata(dir) {
            Ok(m) if m.is_dir() => {
                let st = crate::win_fs::stat_path(dir)
                    .map_err(|e| format!("Cannot inspect '{}': {e}", dir.display()))?;
                return Ok((dir, st.id.0, st.id.1));
            }
            Ok(_) => return Err(format!("Not a directory: '{}'", dir.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Cannot inspect '{}': {e}", dir.display())),
        }
    }
    Err(format!("No existing parent for '{}'", parent.display()))
}

struct McpServer {
    cfg: McpConfig,
    init_params: Value,
    upstream: Option<UpstreamClient>,
    native: Option<crate::native::Desktop>,
    upstream_has_run_ruby: Option<bool>,
    upstream_sketchup_year: Option<i64>,
}

impl McpServer {
    fn new(cfg: McpConfig) -> Self {
        Self {
            native: cfg
                .upstream_path
                .is_none()
                .then(|| crate::native::Desktop::new(cfg.enhanced)),
            cfg,
            init_params: json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "sketchup-mcp-rs", "version": SERVER_VERSION }
            }),
            upstream: None,
            upstream_has_run_ruby: None,
            upstream_sketchup_year: None,
        }
    }

    fn reset_upstream(&mut self) {
        self.upstream = None;
        self.upstream_has_run_ruby = None;
        self.upstream_sketchup_year = None;
    }

    fn ensure_upstream(&mut self, method: &str) -> Result<&mut UpstreamClient, String> {
        if self.upstream.is_none() {
            let path = self
                .cfg
                .upstream_path
                .as_deref()
                .ok_or("Node compatibility proxy not configured")?;
            let client = if self.cfg.enhanced || method != "initialize" {
                UpstreamClient::spawn_handshaked(path, &self.init_params)?
            } else {
                // Passthrough mode: do NOT pre-send initialize; let client handshake pass 1-to-1.
                UpstreamClient::spawn_raw(path)?
            };
            self.upstream = Some(client);
        }
        Ok(self.upstream.as_mut().unwrap())
    }

    /// Execute an upstream RPC with bounded timeout; if transport breaks or times out,
    /// drop the dead child so the next request reconnects cleanly (without auto-replaying).
    fn call_upstream(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, UpstreamErr> {
        if let Some(native) = &mut self.native {
            let res = native
                .request(method, params)
                .map_err(|(code, message)| UpstreamErr::Rpc { code, message });
            if res.is_err()
                || res
                    .as_ref()
                    .is_ok_and(|v| v.get("isError").and_then(|b| b.as_bool()) == Some(true))
            {
                self.upstream_sketchup_year = None;
            }
            return res;
        }
        let up = self
            .ensure_upstream(method)
            .map_err(UpstreamErr::Transport)?;
        let res = up.request_with_timeout(method, params, timeout);
        if matches!(res, Err(UpstreamErr::Transport(_))) {
            self.reset_upstream();
        }
        res
    }

    fn call_upstream_tool(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let timeout = Duration::from_secs(self.cfg.upstream_timeout_sec);
        self.call_upstream(
            "tools/call",
            Some(json!({ "name": name, "arguments": args })),
            timeout,
        )
        .map_err(UpstreamErr::into_string)
    }

    fn run_ruby_json(&mut self, code: String, undo_step: bool) -> Result<Value, String> {
        let res =
            self.call_upstream_tool("run_ruby", json!({ "code": code, "undo_step": undo_step }))?;
        parse_ruby_json_result(&res)
    }

    fn handle_headless_tool(&self, name: &str, args: &Value) -> Value {
        // Reject blank arguments while preserving every byte of a real
        // path. Trimming an output can select a different existing file.
        let req_path = |key: &str| -> Result<PathBuf, String> {
            let s = args
                .get(key)
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("'{key}' is required"))?;
            Ok(PathBuf::from(s))
        };

        let res: Result<Value, String> = match name {
            "skp_headless_info" => (|| {
                let p = req_path("path")?;
                let expected = args.get("expected_version").and_then(|v| v.as_str());
                let req_thumb = args
                    .get("require_thumbnail")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let verify_sdk = args
                    .get("verify_sdk")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let bypass_cache = args
                    .get("bypass_cache")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                headless_info(&p, expected, req_thumb, verify_sdk, bypass_cache)
            })(),
            "skp_headless_extract_thumbnail" => (|| {
                let p = req_path("path")?;
                let out_p = req_path("output_path")?;
                let overwrite = args
                    .get("overwrite")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                headless_extract_thumbnail(&p, &out_p, overwrite)
            })(),
            "skp_headless_scenes" => (|| {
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
            })(),
            "skp_headless_tags_materials" => (|| {
                let p = req_path("path")?;
                let filter = args.get("filter").and_then(|v| v.as_str());
                let inc_defs = args
                    .get("include_definitions")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
                headless_tags_materials(&p, filter, inc_defs, limit)
            })(),
            "skp_headless_hierarchy" => (|| {
                let p = req_path("path")?;
                let max_depth =
                    args.get("max_depth").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
                let max_nodes = args
                    .get("max_nodes")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(250) as usize;
                let inc_hidden = args
                    .get("include_hidden")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let inc_bounds = args
                    .get("include_bounds")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                headless_hierarchy(&p, max_depth, max_nodes, inc_hidden, inc_bounds)
            })(),
            "skp_headless_find" => (|| {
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
                let cursor = args
                    .get("cursor")
                    .map(|v| v.as_str().ok_or("Invalid cursor"))
                    .transpose()?;
                let max_scan = args
                    .get("max_scan")
                    .map(|v| v.as_u64().ok_or("Invalid max_scan"))
                    .transpose()?;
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
                    max_scan.map_or(crate::headless::MAX_SCAN, |n| n as usize),
                    cursor,
                )
            })(),
            "skp_headless_export_obj" => (|| {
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
            })(),
            "skp_headless_save_version" => (|| {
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
            })(),
            _ => Err(format!("Unknown headless tool '{name}'")),
        };

        match res {
            Ok(val) => {
                // Propagate audit/expected_version failure on skp_headless_info while keeping full report.
                if name == "skp_headless_info"
                    && val.get("ok").and_then(|v| v.as_bool()) == Some(false)
                {
                    err_json(val)
                } else {
                    ok_text(val)
                }
            }
            Err(e) => err_text(e),
        }
    }

    fn handle_capture_views(&mut self, args: &Value) -> Result<Value, String> {
        let views = args
            .get("views")
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty())
            .ok_or_else(|| "'views' must be a non-empty array".to_string())?;
        let views_len = views.len();
        // Validate nested view object camera/framing parameters before dispatching Ruby.
        for (idx, item) in views.iter().enumerate() {
            if item.is_object() {
                validate_camera_args(item, &format!("views[{idx}]."))?;
            }
        }
        let keep_dir = args
            .get("output_dir")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| crate::headless::normalize_dir_target(Path::new(s)))
            .transpose()?;
        if let Some(ref out_dir) = keep_dir {
            if fs::symlink_metadata(out_dir).is_ok()
                && !fs::metadata(out_dir).map(|m| m.is_dir()).unwrap_or(false)
            {
                return Err(format!(
                    "capture_views output_dir '{}' exists and is not a directory",
                    out_dir.display()
                ));
            }
        }
        let overwrite = args
            .get("overwrite")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        // ALWAYS capture into a brand-new empty scratch directory so stale files in output_dir
        // can NEVER be mistaken for fresh output.
        let scratch = TempDir::new()
            .map_err(|e| format!("Failed to create scratch dir for capture_views: {e}"))?;
        let scratch_canon =
            canonicalize_strict(scratch.path()).unwrap_or_else(|_| scratch.path().to_path_buf());

        let mut merged = args.clone();
        if let Value::Object(ref mut m) = merged {
            m.insert(
                "output_dir".into(),
                json!(scratch_canon.to_string_lossy().to_string()),
            );
            m.remove("overwrite");
        }
        let data = self.run_ruby_json(build_capture_views(&merged), false)?;
        let caps = data
            .get("captures")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "capture_views returned no 'captures' array".to_string())?;
        if caps.is_empty() || caps.len() != views_len {
            return Err(format!(
                "capture_views expected {views_len} image(s) but SketchUp returned {}",
                caps.len()
            ));
        }

        struct VerifiedShot {
            scratch_path: PathBuf,
            final_name: String,
            bytes: Vec<u8>,
            mime: &'static str,
            fmt: String,
            label: Value,
            width: u32,
            height: u32,
            size_bytes: usize,
        }

        let mut verified: Vec<VerifiedShot> = Vec::with_capacity(caps.len());
        for (idx, cap) in caps.iter().enumerate() {
            if cap.get("write_ok").and_then(|v| v.as_bool()) != Some(true) {
                return Err(format!(
                    "capture_views shot #{}: view.write_image did not confirm write_ok=true",
                    idx + 1
                ));
            }
            let fp_str = cap
                .get("path")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("capture_views shot #{} missing output path", idx + 1))?;
            let fp = PathBuf::from(fp_str);
            if rel_within_dir(&fp, scratch.path(), &scratch_canon).is_none() {
                return Err(format!(
                    "capture_views shot #{} path '{}' is outside fresh scratch directory",
                    idx + 1,
                    fp.display()
                ));
            }
            const MAX_CAPTURE_BYTES: u64 = 64 * 1024 * 1024;
            let lmeta = fs::symlink_metadata(&fp).map_err(|e| {
                format!(
                    "capture_views shot #{} missing captured file '{}': {e}",
                    idx + 1,
                    fp.display()
                )
            })?;
            if lmeta.file_type().is_symlink() || !lmeta.is_file() {
                return Err(format!(
                    "capture_views shot #{} path '{}' is not a regular file",
                    idx + 1,
                    fp.display()
                ));
            }
            let fp_canon = canonicalize_strict(&fp).map_err(|e| {
                format!(
                    "capture_views shot #{} cannot resolve '{}': {e}",
                    idx + 1,
                    fp.display()
                )
            })?;
            if !fp_canon.starts_with(&scratch_canon) {
                return Err(format!(
                    "capture_views shot #{} resolved path '{}' escapes fresh scratch directory",
                    idx + 1,
                    fp_canon.display()
                ));
            }
            if lmeta.len() > MAX_CAPTURE_BYTES {
                return Err(format!(
                    "capture_views shot #{} '{}' exceeds {} MiB safety limit",
                    idx + 1,
                    fp.display(),
                    MAX_CAPTURE_BYTES / (1024 * 1024)
                ));
            }
            let mut open_opts = fs::OpenOptions::new();
            open_opts.read(true);
            #[cfg(target_os = "macos")]
            {
                use std::os::unix::fs::OpenOptionsExt;
                // O_NONBLOCK (0x0004) + O_NOFOLLOW (0x0100) prevent FIFO hangs and TOCTOU symlink swaps.
                open_opts.custom_flags(0x0004 | 0x0100);
            }
            let mut f = open_opts
                .open(&fp_canon)
                .map_err(|e| format!("Failed to open captured image '{}': {e}", fp.display()))?;
            let fmeta = f
                .metadata()
                .map_err(|e| format!("Failed to inspect captured image '{}': {e}", fp.display()))?;
            if !fmeta.is_file() || fmeta.len() > MAX_CAPTURE_BYTES {
                return Err(format!(
                    "Captured image '{}' is not a valid regular file within size limit",
                    fp.display()
                ));
            }
            let mut bytes = Vec::with_capacity(usize::try_from(fmeta.len()).unwrap_or(0));
            std::io::Read::read_to_end(
                &mut std::io::Read::take(&mut f, MAX_CAPTURE_BYTES + 1),
                &mut bytes,
            )
            .map_err(|e| format!("Failed to read captured image '{}': {e}", fp.display()))?;
            if bytes.len() as u64 > MAX_CAPTURE_BYTES {
                return Err(format!(
                    "Captured image '{}' exceeds {} MiB safety limit",
                    fp.display(),
                    MAX_CAPTURE_BYTES / (1024 * 1024)
                ));
            }
            if bytes.is_empty() {
                return Err(format!(
                    "Captured image '{}' is empty (0 bytes)",
                    fp.display()
                ));
            }
            let fmt = cap
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("jpg")
                .to_ascii_lowercase();
            let (mime, dec_w, dec_h) = if fmt == "png" {
                let (w, h) = validate_png_bytes(&bytes).map_err(|e| {
                    format!(
                        "Captured PNG '{}' failed decode validation: {e}",
                        fp.display()
                    )
                })?;
                ("image/png", w, h)
            } else if fmt == "jpg" || fmt == "jpeg" {
                let (w, h) = validate_jpeg_bytes(&bytes).map_err(|e| {
                    format!(
                        "Captured JPEG '{}' failed decode validation: {e}",
                        fp.display()
                    )
                })?;
                ("image/jpeg", u32::from(w), u32::from(h))
            } else {
                return Err(format!("Unsupported captured image format '{fmt}'"));
            };

            let fallback_name = format!(
                "{:02}_view_{}.{}",
                idx + 1,
                idx + 1,
                if fmt == "png" { "png" } else { "jpg" }
            );
            let raw_name = cap
                .get("filename")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&fallback_name);
            let final_name = validate_export_stem(raw_name)?;

            verified.push(VerifiedShot {
                scratch_path: fp,
                final_name,
                size_bytes: bytes.len(),
                bytes,
                mime,
                fmt,
                label: cap
                    .get("label")
                    .cloned()
                    .unwrap_or_else(|| json!(format!("view_{}", idx + 1))),
                width: dec_w,
                height: dec_h,
            });
        }

        let published_paths: Option<Vec<PathBuf>> = if let Some(ref out_dir) = keep_dir {
            let staged_pairs: Vec<(PathBuf, PathBuf)> = verified
                .iter()
                .map(|s| (s.scratch_path.clone(), out_dir.join(&s.final_name)))
                .collect();
            publish_staged_files_transactionally(&staged_pairs, &[], out_dir, None, overwrite)?;
            Some(staged_pairs.into_iter().map(|(_, dst)| dst).collect())
        } else {
            None
        };

        let mut content: Vec<Value> = Vec::new();
        let mut meta_caps: Vec<Value> = Vec::new();
        for (idx, shot) in verified.into_iter().enumerate() {
            content.push(json!({
                "type": "image",
                "data": B64.encode(&shot.bytes),
                "mimeType": shot.mime
            }));
            let mut m = Map::new();
            m.insert("label".into(), shot.label);
            m.insert("width".into(), shot.width.into());
            m.insert("height".into(), shot.height.into());
            if let Some(info @ Value::Object(_)) = caps[idx].get("shared_placements") {
                m.insert("shared_placements".into(), info.clone());
            }
            if caps[idx]["conservative_bounds"] == true {
                m.insert("conservative_bounds".into(), Value::Bool(true));
            }
            m.insert("size_bytes".into(), json!(shot.size_bytes));
            m.insert("format".into(), json!(shot.fmt));
            if let Some(ref paths) = published_paths {
                m.insert("path".into(), json!(paths[idx].to_string_lossy()));
            }
            meta_caps.push(Value::Object(m));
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
        let raw = extract_tool_text(&res);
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
        if let Ok(Value::Object(mut parsed)) = serde_json::from_str::<Value>(&raw) {
            if let Some(rr) = parsed.get("run_ruby").and_then(|v| v.as_bool()) {
                self.upstream_has_run_ruby = Some(rr);
            }
            self.upstream_sketchup_year = parsed
                .get("sketchup")
                .and_then(Value::as_str)
                .and_then(parse_sketchup_app_year)
                .filter(|_| parsed.get("welcome_screen").and_then(Value::as_bool) != Some(true));
            parsed.insert(
                "engine".into(),
                json!(format!("sketchup-mcp-rs/{SERVER_VERSION}")),
            );
            parsed.insert("headless_available".into(), json!(true));
            return Ok(ok_text(Value::Object(parsed)));
        }
        Ok(res)
    }

    fn active_save_path(&mut self) -> Result<String, String> {
        let info = self.call_upstream_tool("model_info", json!({}))?;
        if info["isError"] == true {
            return Err(extract_tool_text(&info));
        }
        let data: Value = serde_json::from_str(&extract_tool_text(&info))
            .map_err(|e| format!("Cannot verify active model before saving: {e}"))?;
        data["path"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "Unsaved model requires an explicit path".into())
    }

    fn handle_save_model(&mut self, args: &Value) -> Result<Value, String> {
        let version = args["version"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let spec = version.map(parse_version_spec).transpose()?;
        let explicit = args["path"].as_str().filter(|s| !s.is_empty());
        if explicit.is_some_and(|s| s.trim() != s) {
            return Err("Explicit save path has leading or trailing whitespace".into());
        }
        let overwrite = args["overwrite"].as_bool().unwrap_or(false);
        // Ordinary Save keeps the upstream convention. Converting the active
        // file to the legacy binary format can discard newer model features.
        if explicit.is_none()
            && !overwrite
            && matches!(spec, Some(SkpVersionSpec::LegacyYear { .. }))
        {
            return Err("Saving the active model in a legacy format requires overwrite=true or a new output path".into());
        }
        // Empty path means save the active model in place. Capture its path
        // before dispatch so an unrelated or unchanged file cannot pass.
        let target_raw = if let Some(path) = explicit {
            path.to_owned()
        } else {
            self.active_save_path()?
        };
        let target = Path::new(&target_raw);
        if !target.is_absolute() {
            return Err("save_model requires an absolute path".into());
        }
        if crate::win_fs::is_dir_like_path(&target_raw) {
            return Err(format!(
                "Output '{}' is not a regular file",
                target.display()
            ));
        }
        let leaf = target
            .file_name()
            .ok_or_else(|| format!("Output '{}' is not a regular file", target.display()))?;
        let raw_parent = target
            .parent()
            .ok_or_else(|| format!("Output '{}' is not a regular file", target.display()))?;
        let parent = crate::headless::normalize_file_parent(raw_parent)?;
        let target = parent.join(leaf);
        let inspect_target = || match fs::symlink_metadata(&target) {
            Ok(_) => {
                if !target.is_file()
                    || (explicit.is_some() && crate::native::linked_output(&target)?)
                {
                    return Err(format!(
                        "Output '{}' is not a regular file",
                        target.display()
                    ));
                }
                if explicit.is_some() && !overwrite {
                    return Err(format!(
                        "{} already exists (overwrite=false)",
                        target.display()
                    ));
                }
                FileIdentity::from_path(&target).map(Some)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("Cannot inspect '{}': {e}", target.display())),
        };
        let before = inspect_target()?;
        // A desktop model may already be open through a link. Preserve that
        // convention for Save, but never accept a new link created mid-save.
        let active_link = explicit.is_none() && crate::native::linked_output(&target)?;
        let ruby_ver = spec.as_ref().and_then(|s| s.ruby_version_suffix());
        if ruby_ver.is_some()
            && (self.upstream_has_run_ruby == Some(false)
                || self.native.as_ref().is_some_and(|n| !n.bridge.run_ruby))
        {
            return Err(
                "Saving to a legacy SKP format requires run_ruby, which is disabled".into(),
            );
        }
        let parent_before = save_parent_identity(&parent)?;
        let check_target = |phase: &str| -> Result<(), String> {
            if crate::headless::normalize_file_parent(raw_parent)? != parent
                || save_parent_identity(&parent)? != parent_before
                || !inspect_target().is_ok_and(|current| current == before)
                || crate::native::linked_output(&target)? != active_link
            {
                return Err(format!(
                    "Save target or parent changed during {phase}: '{}'",
                    target.display()
                ));
            }
            Ok(())
        };
        // SketchUp 2021+ is versionless and Desktop save_model only writes the
        // running SketchUp application's own build year. Always probe the live
        // running SketchUp version via ping before creating directories or
        // overwriting files, so switching SketchUp versions mid-session (in
        // either direction) never bypasses the pre-write version check.
        if let Some(SkpVersionSpec::VersionlessYear { year: want_year }) = spec {
            self.upstream_sketchup_year = None;
            let ping_res = self.handle_ping(json!({}))?;
            if ping_res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
                return Err(format!(
                    "Cannot verify running SketchUp version before saving as {want_year}: {}",
                    extract_tool_text(&ping_res)
                ));
            }
            let running_year = self.upstream_sketchup_year.ok_or_else(|| {
                format!(
                    "Cannot verify running SketchUp version before saving as {want_year}: open a model and check that ping reports the SketchUp version"
                )
            })?;
            if running_year != want_year {
                return Err(format!(
                    "Cannot save SketchUp {want_year} versionless format from running SketchUp {running_year}; SketchUp 2021+ only writes its own build year (use version='2021+'/'current' or a legacy year <= 2020)"
                ));
            }
            // A file that appeared during ping is not ours to overwrite or
            // remove on failure. Recheck before entering the rollback scope.
            check_target("version check")?;
        }
        let backup_guard = if before.is_some() {
            let dir = tempfile::TempDir::new()
                .map_err(|e| format!("Cannot prepare pre-save backup dir: {e}"))?;
            let backup_path = dir.path().join("original.skp");
            fs::copy(&target, &backup_path).map_err(|e| {
                format!(
                    "Cannot back up existing '{}' before saving: {e}",
                    target.display()
                )
            })?;
            Some((dir, backup_path))
        } else {
            None
        };
        // Stock Save acts on the active window. Recheck the full path after
        // the ping and potentially slow backup. Legacy Ruby saves already
        // check the active path inside the command that performs the write.
        if explicit.is_none() && ruby_ver.is_none() {
            if self.active_save_path()? != target_raw {
                return Err("Active model changed before save".into());
            }
            check_target("active model check")?;
        }
        let mut created_dirs = Vec::new();
        let mut dispatch = Dispatch::NotRun;
        let mut sent_parent = None;
        let save_result: Result<Value, String> = (|| {
            let resolved_explicit = explicit.map(|_| target.to_string_lossy().into_owned());
            let (name, request) = if let Some(rv) = ruby_ver {
                let code = build_save_model_versioned(&json!({
                    "path": resolved_explicit.as_deref().unwrap_or_default(),
                    "version": rv,
                    "expected_path": explicit.is_none().then_some(&target),
                }));
                ("run_ruby", json!({"code":code, "undo_step":false}))
            } else {
                let mut upstream_args = args.clone();
                upstream_args.as_object_mut().unwrap().remove("version");
                if let Some(path) = resolved_explicit.as_deref() {
                    upstream_args["path"] = json!(path);
                }
                ("save_model", upstream_args)
            };
            crate::headless::ensure_dir_tracking(&parent, &mut created_dirs)?;
            sent_parent = Some(save_parent_identity(&parent)?);
            if let Some(native) = &mut self.native {
                // Validation can fail without touching the socket. Never reuse a
                // preceding ping/model_info's dispatch status in that case.
                native.bridge.dispatch = Dispatch::NotRun;
            } else {
                self.ensure_upstream("tools/call")?;
            }
            let response = match (&mut self.native, name, explicit) {
                // This is a private precondition, never a user-supplied
                // destination. Older bridges simply ignore the extra field.
                (Some(native), "save_model", None) => {
                    let result = native
                        .bridge
                        .call("save_model", json!({"expected_path": target_raw}))
                        .map(crate::native::text);
                    if result.is_err() {
                        self.upstream_sketchup_year = None;
                    }
                    result
                }
                _ => self.call_upstream_tool(name, request),
            };
            // The compatibility proxy can also wrap a lost bridge response in
            // an MCP isError. Without a structured receipt execution is unknown.
            dispatch = self
                .native
                .as_ref()
                .map_or(Dispatch::Unconfirmed, |n| n.bridge.dispatch);
            let res = response?;
            if res["isError"] == true {
                return Err(extract_tool_text(&res));
            }
            let invalid_envelope = self.native.is_some() && dispatch != Dispatch::Replied;
            dispatch = Dispatch::Unconfirmed;
            if invalid_envelope || res.get("isError").is_some_and(|e| !e.is_boolean()) {
                return Err("Invalid save_model response".into());
            }
            let mut receipt = if name == "run_ruby" {
                parse_ruby_json_result(&res)?
            } else {
                serde_json::from_str::<Value>(&extract_tool_text(&res))
                    .map_err(|e| format!("Unverified save_model receipt: {e}"))?
            };
            match receipt["ok"].as_bool() {
                Some(true) => {}
                Some(false) => {
                    dispatch = Dispatch::Replied;
                    return Err(format!("SketchUp save_model failed: {receipt}"));
                }
                None => return Err(format!("Invalid save_model receipt: {receipt}")),
            }
            let reported = Path::new(receipt["path"].as_str().ok_or("Missing saved file path")?);
            if !reported.is_absolute()
                || !target.is_file()
                || !paths_refer_to_same_file(&target, reported)
            {
                return Err(format!(
                    "Saved path '{}' does not match requested file '{}'",
                    reported.display(),
                    target.display()
                ));
            }
            // Only this matching receipt establishes a completed write.
            // Failed readback (including a wrong format/year) can now roll back.
            dispatch = Dispatch::Replied;
            let after = FileIdentity::from_path(&target)?;
            if before.as_ref() == Some(&after) {
                return Err(format!(
                    "No new write detected at '{}'. Inspect the model before retrying.",
                    target.display()
                ));
            }
            let audit = audit_skp_container(&target, version, 128, false)?;
            if audit["ok"] != true || after != FileIdentity::from_path(&target)? {
                return Err(format!(
                    "Saved SKP '{}' failed readback verification: {}",
                    target.display(),
                    audit["checks"]
                ));
            }
            receipt["path"] = json!(target);
            receipt["size_bytes"] = json!(after.size);
            receipt["skp_header_version"] = audit["header"]["version_raw"].clone();
            receipt["format_family"] = audit["container"]["format_family"].clone();
            if let Some(ver) = version {
                receipt["requested_version"] = json!(ver);
                receipt["version_verified"] = json!(true);
            }
            Ok(ok_text(receipt))
        })();
        // A matching path and valid header can still belong to another
        // model if the directory or file was redirected during the call.
        // Never restore through a linked file, even for an in-place Save.
        let redirected = dispatch == Dispatch::Replied
            && (save_parent_identity(&parent).ok() != sent_parent
                || !crate::headless::normalize_file_parent(raw_parent).is_ok_and(|p| p == parent)
                || ((!active_link || save_result.is_err())
                    && !matches!(crate::native::linked_output(&target), Ok(false))));
        let error = match save_result {
            Ok(value) if !redirected => return Ok(value),
            Ok(_) => "Cannot verify saved model at the original destination".into(),
            Err(error) => error,
        };
        if dispatch == Dispatch::Unconfirmed || redirected {
            // The bridge may have completed the save or may still be writing.
            // Leave the file, its directories and the pre-save copy untouched.
            let backup = if let Some((dir, path)) = backup_guard {
                let _ = dir.keep();
                format!(" Pre-save backup: {}", path.display())
            } else {
                String::new()
            };
            let reason = if redirected {
                "Save destination changed"
            } else {
                "Save outcome unknown"
            };
            return Err(format!(
                "{error}\n{reason}. Check '{}' before retrying. No rollback performed.{backup}",
                target.display()
            ));
        }
        if dispatch == Dispatch::Replied {
            if let Some((dir, backup_path)) = backup_guard {
                if FileIdentity::from_path(&target).ok() != before {
                    // Stage beside the destination. A failed copy cannot
                    // truncate the target or follow a replacement leaf link.
                    let restore = (|| -> io::Result<()> {
                        let stage = tempfile::NamedTempFile::new_in(&parent)?;
                        fs::copy(&backup_path, stage.path())?;
                        stage.persist(&target)?;
                        Ok(())
                    })();
                    if let Err(e) = restore {
                        let _ = dir.keep();
                        return Err(format!(
                            "{error}. Restore failed: {e}. Pre-save backup: {}",
                            backup_path.display()
                        ));
                    }
                }
            } else if let Err(e) = fs::remove_file(&target) {
                if e.kind() != io::ErrorKind::NotFound {
                    return Err(format!(
                        "{error}. Could not remove '{}': {e}",
                        target.display()
                    ));
                }
            }
        }
        for dir in created_dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
        Err(error)
    }

    fn handle_tool_call(&mut self, name: &str, raw_args: Option<Value>) -> Value {
        let args = match normalize_args(name, raw_args) {
            Ok(v) => v,
            Err(e) => return err_text(e),
        };

        // 1. Native Rust headless tools (zero Node spawn, zero desktop SketchUp required)
        if is_headless_tool(name) {
            return self.handle_headless_tool(name, &args);
        }

        // 2. Enhanced desktop live tools & decorated upstream tools
        let result: Result<Value, String> = (|| match name {
            "ping" => self.handle_ping(args),
            "ensure_sketchup" => {
                let req_path = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty());
                let first = self.handle_ping(json!({}))?;
                let first_err = first.get("isError").and_then(|v| v.as_bool()) == Some(true);
                let first_text = extract_tool_text(&first);
                if !first_err {
                    let parsed: Value =
                        serde_json::from_str(&first_text).unwrap_or_else(|_| json!(first_text));
                    let no_model = parsed.get("model").is_none_or(|v| v.is_null())
                        || parsed.get("welcome_screen").and_then(|v| v.as_bool()) == Some(true);
                    if let Some(p) = req_path {
                        if no_model {
                            let open_res =
                                self.call_upstream_tool("open_model", json!({ "path": p }))?;
                            let open_txt = extract_tool_text(&open_res);
                            if open_res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
                                return Err(format!("open_model failed for '{p}': {open_txt}"));
                            }
                            if let Ok(open_json) = serde_json::from_str::<Value>(&open_txt) {
                                if open_json.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                                    return Err(format!(
                                        "open_model returned ok=false: {open_txt}"
                                    ));
                                }
                            }

                            let info = self.call_upstream_tool("model_info", json!({}))?;
                            let info_json = verify_active_model_matches(&info, p)
                                .map_err(ActivePathError::into_string)?;
                            return Ok(ok_text(json!({
                                "launched": false,
                                "opened": p,
                                "status": parsed,
                                "model_info": info_json
                            })));
                        }
                        // Already has an active model: query model_info and verify it matches `p`.
                        let info = self.call_upstream_tool("model_info", json!({}))?;
                        let info_json = verify_active_model_matches(&info, p)
                            .map_err(ActivePathError::into_string)?;
                        return Ok(ok_text(json!({
                            "launched": false,
                            "already_running": true,
                            "opened": p,
                            "status": parsed,
                            "model_info": info_json
                        })));
                    }
                    return Ok(ok_text(json!({
                        "launched": false,
                        "already_running": true,
                        "status": parsed
                    })));
                }

                let app = find_sketchup_app(args.get("app_path").and_then(|v| v.as_str()))
                    .ok_or_else(|| {
                        if cfg!(windows) {
                            "Could not locate SketchUp.exe under %ProgramFiles%\\SketchUp\\SketchUp * or %LOCALAPPDATA%\\Programs\\SketchUp\\* (or set SKETCHUP_INSTALL_DIR / app_path)."
                                .to_string()
                        } else {
                            "Could not locate SketchUp.app under /Applications/SketchUp YYYY."
                                .to_string()
                        }
                    })?;
                #[cfg(windows)]
                {
                    let mut cmd = Command::new(&app);
                    if let Some(p) = req_path {
                        cmd.arg(p);
                    }
                    cmd.stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    cmd.spawn().map_err(|e| {
                        format!("Failed to launch SketchUp ({}): {e}", app.display())
                    })?;
                }
                #[cfg(not(windows))]
                {
                    let mut cmd = Command::new("open");
                    cmd.arg("-a").arg(&app);
                    if let Some(p) = req_path {
                        cmd.arg(p);
                    }
                    let st = cmd
                        .status()
                        .map_err(|e| format!("Failed to launch SketchUp: {e}"))?;
                    if !st.success() {
                        return Err(format!("open -a {} failed with status {st}", app.display()));
                    }
                }
                let wait_sec = args
                    .get("wait_sec")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(25)
                    .clamp(2, 120);
                let deadline = Instant::now() + Duration::from_secs(wait_sec);
                let mut last_verify_err: Option<String> = None;
                while Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(250));
                    if let Ok(probe) = self.handle_ping(json!({})) {
                        if probe.get("isError").and_then(|v| v.as_bool()) != Some(true) {
                            let t = extract_tool_text(&probe);
                            let status: Value =
                                serde_json::from_str(&t).unwrap_or_else(|_| json!(t));
                            if let Some(p) = req_path {
                                if status.get("welcome_screen").and_then(|v| v.as_bool())
                                    == Some(true)
                                {
                                    last_verify_err = Some(format!(
                                        "SketchUp bridge came online on Welcome screen without opening '{p}'"
                                    ));
                                    continue;
                                }
                                match self.call_upstream_tool("model_info", json!({})) {
                                    Ok(info) => match verify_active_model_matches(&info, p) {
                                        Ok(info_json) => {
                                            return Ok(ok_text(json!({
                                                "launched": true,
                                                "app": app.to_string_lossy(),
                                                "opened": p,
                                                "status": status,
                                                "model_info": info_json
                                            })));
                                        }
                                        Err(ActivePathError::Mismatch(e)) => {
                                            return Err(e);
                                        }
                                        Err(ActivePathError::Transient(e)) => {
                                            last_verify_err = Some(e);
                                            continue;
                                        }
                                    },
                                    Err(e) => {
                                        last_verify_err = Some(format!(
                                            "model_info RPC failed after launch: {e}"
                                        ));
                                        continue;
                                    }
                                }
                            } else {
                                let info_json = self
                                    .call_upstream_tool("model_info", json!({}))
                                    .ok()
                                    .filter(|r| {
                                        r.get("isError").and_then(|v| v.as_bool()) != Some(true)
                                    })
                                    .and_then(|r| {
                                        serde_json::from_str::<Value>(&extract_tool_text(&r)).ok()
                                    });
                                return Ok(ok_text(json!({
                                    "launched": true,
                                    "app": app.to_string_lossy(),
                                    "opened": Value::Null,
                                    "status": status,
                                    "model_info": info_json
                                })));
                            }
                        }
                    }
                }
                if let Some(detail) = last_verify_err {
                    Err(format!(
                        "Launched {}, but active model verification did not succeed within {wait_sec}s: {detail}",
                        app.display()
                    ))
                } else {
                    Err(format!(
                        "Launched {}, but SU MCP Bridge did not respond within {wait_sec}s. Check Extensions > SU MCP Bridge > Status (or dismiss the Welcome screen).",
                        app.display()
                    ))
                }
            }
            "get_hierarchy" => Ok(ok_text(
                self.run_ruby_json(build_get_hierarchy(&args), false)?,
            )),
            "find_entities" => Ok(ok_text(
                self.run_ruby_json(build_find_entities(&args), false)?,
            )),
            "inspect_entity" => Ok(ok_text(
                self.run_ruby_json(build_inspect_entity(&args), false)?,
            )),
            "list_scenes" => Ok(ok_text(
                self.run_ruby_json(build_list_scenes(&args), false)?,
            )),
            "manage_scene" => {
                let ro = args.get("action").and_then(|v| v.as_str()) == Some("activate");
                Ok(ok_text(self.run_ruby_json(build_manage_scene(&args), !ro)?))
            }
            "set_camera" => {
                validate_camera_args(&args, "")?;
                Ok(ok_text(self.run_ruby_json(build_set_camera(&args), false)?))
            }
            "set_visibility" => Ok(ok_text(
                self.run_ruby_json(build_set_visibility(&args), true)?,
            )),
            "set_shadow_info" => {
                let has_writes = args
                    .as_object()
                    .is_some_and(|m| m.values().any(|v| !v.is_null()));
                Ok(ok_text(
                    self.run_ruby_json(build_set_shadow_info(&args), has_writes)?,
                ))
            }
            "capture_views" => self.handle_capture_views(&args),
            "edit_material" => Ok(ok_text(
                self.run_ruby_json(build_edit_material(&args), true)?,
            )),
            "fix_geometry" => Ok(ok_text(
                self.run_ruby_json(build_fix_geometry(&args), true)?,
            )),
            "save_model" => self.handle_save_model(&args),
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
                    (None, None) => args
                        .get("max_size")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(1024),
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
            "undo" => {
                // Only fall back to upstream `undo` if we know BEFORE execution that `run_ruby` is unavailable.
                // NEVER automatically send a second undo after `run_ruby` was dispatched with an ambiguous/missing receipt!
                if self.upstream_has_run_ruby == Some(false)
                    || self.native.as_ref().is_some_and(|n| !n.bridge.run_ruby)
                {
                    return self.call_upstream_tool("undo", args);
                }
                let res = self.call_upstream_tool(
                    "run_ruby",
                    json!({ "code": build_sync_undo(), "undo_step": false }),
                )?;
                let raw_text = extract_tool_text(&res);
                if res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
                    let low = raw_text.to_ascii_lowercase();
                    let not_executed_unavailable = low.contains("unknown tool")
                        || low.contains("tool run_ruby not found")
                        || low.contains("run_ruby is disabled")
                        || low.contains("allow run_ruby");
                    if self.native.is_none() && not_executed_unavailable {
                        self.upstream_has_run_ruby = Some(false);
                        return self.call_upstream_tool("undo", args);
                    }
                    return Err(format!(
                        "undo via run_ruby failed (not retrying upstream undo to prevent double-undo): {raw_text}"
                    ));
                }
                match parse_ruby_json_result(&res) {
                    Ok(r) => Ok(ok_text(r)),
                    Err(e) => Err(format!(
                        "undo via run_ruby returned an unverified receipt (not retrying upstream undo to prevent double-undo; inspect model state before undoing again): {e}"
                    )),
                }
            }
            "export_for_render" => {
                let uses_output_dir_key =
                    args.get("folder").is_none() && args.get("output_dir").is_some();
                let raw_folder = args
                    .get("folder")
                    .or_else(|| args.get("output_dir"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "'folder' is required for export_for_render".to_string())?;
                let raw_folder_path = PathBuf::from(raw_folder);
                if !raw_folder_path.is_absolute() {
                    return Err("folder must be an absolute path".into());
                }
                let real_folder = crate::headless::normalize_dir_target(&raw_folder_path)?;
                if fs::symlink_metadata(&real_folder).is_ok()
                    && !fs::metadata(&real_folder)
                        .map(|m| m.is_dir())
                        .unwrap_or(false)
                {
                    return Err(format!(
                        "Export folder '{}' exists and is not a directory",
                        real_folder.display()
                    ));
                }

                let explicit_name = match args.get("name") {
                    Some(Value::Null) | None => None,
                    Some(Value::String(s)) => Some(validate_export_stem(s)?),
                    Some(_) => {
                        return Err("Export 'name' must be a single-segment filename string".into());
                    }
                };

                let overwrite = args
                    .get("overwrite")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let export_cameras = args["export_cameras"] != false;
                let export_lights = args["export_lights"] != false;
                let export_sun = args["export_sun"] != false;
                let doublesided = args
                    .get("doublesided_faces")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let blender_script = args
                    .get("blender_script")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                // Stage the ENTIRE upstream desktop export + sun JSON into a brand-new EMPTY
                // temporary directory so real_folder is NEVER partially written on conflict/failure.
                let staging = tempfile::Builder::new()
                    .tempdir_in(crate::win_fs::temp_dir())
                    .or_else(|_| TempDir::new())
                    .map_err(|e| {
                        format!("Failed to create staging dir for export_for_render: {e}")
                    })?;
                let staging_raw = staging.path().to_path_buf();
                let staging_canon =
                    canonicalize_strict(&staging_raw).unwrap_or_else(|_| staging_raw.clone());
                let staging_str = staging_canon.to_string_lossy().to_string();

                let mut rest = args.as_object().cloned().unwrap_or_default();
                // The stock desktop bridge always creates cameras and lights.
                // These three flags are handled by the publishing layer.
                rest.remove("export_cameras");
                rest.remove("export_lights");
                rest.remove("export_sun");
                rest.remove("doublesided_faces");
                rest.insert("blender_script".into(), json!(blender_script));
                rest.insert("folder".into(), json!(&staging_str));
                if uses_output_dir_key {
                    rest.insert("output_dir".into(), json!(&staging_str));
                }
                if let Some(ref valid_name) = explicit_name {
                    rest.insert("name".into(), json!(valid_name));
                }

                let up_res = self.call_upstream_tool("export_for_render", Value::Object(rest))?;
                if up_res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
                    return Ok(up_res);
                }
                let txt = extract_tool_text(&up_res);
                let mut parsed = serde_json::from_str::<Value>(&txt)
                    .map_err(|e| format!("Invalid export_for_render receipt: {e}"))?;
                if parsed["ok"] == false {
                    return Err(format!("Desktop export failed: {txt}"));
                }
                let required = ["obj", "mtl"]
                    .into_iter()
                    .chain(export_cameras.then_some("cameras"))
                    .chain(export_lights.then_some("lights"))
                    .chain(blender_script.then_some("blender_script"));
                for key in required {
                    let file = parsed["files"][key]
                        .as_str()
                        .ok_or_else(|| format!("Missing required render file '{key}'"))?;
                    let p = Path::new(file);
                    if rel_within_dir(p, &staging_raw, &staging_canon).is_none()
                        || !fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
                    {
                        return Err(format!("Invalid or missing render file '{key}': {file}"));
                    }
                }

                // Verify every file path reported by upstream resides inside our staging dir.
                if let Some(files_map) = parsed.get("files").and_then(|v| v.as_object()) {
                    for (k, v) in files_map {
                        if let Some(p_str) = v.as_str().filter(|s| !s.trim().is_empty()) {
                            if rel_within_dir(Path::new(p_str), &staging_raw, &staging_canon)
                                .is_none()
                                || !Path::new(p_str).exists()
                            {
                                return Err(format!(
                                    "Upstream export_for_render reported '{k}' path '{p_str}' missing or outside staging directory"
                                ));
                            }
                        }
                    }
                }

                if let Some(obj_path) = parsed
                    .pointer("/files/obj")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                {
                    if let Some(stem) = Path::new(&obj_path).file_stem().and_then(|s| s.to_str()) {
                        validate_export_stem(stem)?;
                    }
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
                                let serialized = serde_json::to_string_pretty(&sun)
                                    .unwrap_or_else(|_| "{}".into());
                                fs::write(&sun_path, serialized).map_err(|e| {
                                    format!("Failed to stage sun metadata at '{sun_path}': {e}")
                                })?;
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

                // Derive the obsolete paths from the verified OBJ, never from a glob
                // or from a path supplied by an optional entry in the receipt.
                let obj = Path::new(parsed["files"]["obj"].as_str().ok_or("Missing OBJ")?);
                if !obj
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("obj"))
                {
                    return Err("Expected a .obj file in the desktop export".into());
                }
                let rel_obj = rel_within_dir(obj, &staging_raw, &staging_canon)
                    .ok_or("Invalid staged OBJ path")?;
                let stem = rel_obj
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or("Invalid OBJ name")?;
                if explicit_name.as_deref().is_some_and(|name| name != stem) {
                    return Err(format!("Desktop returned an unexpected OBJ name: {stem}"));
                }
                let obj_folder = real_folder.join(rel_obj.parent().unwrap_or(Path::new("")));
                if export_sun && parsed["files"]["sun"].is_null() {
                    // Blender auto-loads this exact companion. A failed sun
                    // read must not pair a new OBJ with the previous lighting.
                    let previous = obj_folder.join(format!("{stem}_sun.json"));
                    if fs::symlink_metadata(&previous).is_ok() {
                        return Err(format!(
                            "Sun metadata unavailable. Export cancelled to avoid reusing stale '{}'. Retry the sun read or set export_sun=false and overwrite=true to remove the old file if sunlight is not needed.",
                            previous.display()
                        ));
                    }
                }
                let retire =
                    disabled_metadata(&obj_folder, stem, export_cameras, export_lights, export_sun);
                for (key, enabled, empty) in [
                    ("cameras", export_cameras, json!([])),
                    ("lights", export_lights, json!(0)),
                    ("sun", export_sun, Value::Null),
                ] {
                    if !enabled {
                        if let Some(files) = parsed["files"].as_object_mut() {
                            files.remove(key);
                        }
                        if parsed.get(key).is_some() {
                            parsed[key] = empty;
                        }
                    }
                }

                // Collect ALL files written into staging (obj, mtl, cameras, lights, sun, textures, subdirs).
                let mut staged_files = Vec::new();
                collect_staged_files(&staging_canon, &staging_canon, &mut staged_files)?;
                if staged_files.is_empty() {
                    return Err(
                        "Upstream export_for_render produced no files in staging directory"
                            .to_string(),
                    );
                }

                // Rewrite staging directory paths inside any generated *_blender.py script before publish.
                let raw_real_str = real_folder.to_string_lossy();
                let real_folder_str = if raw_real_str.len() > 1 {
                    strip_win_verbatim_str(&raw_real_str)
                        .trim_end_matches(['/', '\\'])
                        .to_string()
                } else {
                    raw_real_str.to_string()
                };
                let staging_raw_str = staging_raw.to_string_lossy().to_string();
                for sf in &staged_files {
                    if sf
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with("_blender.py"))
                    {
                        let body = fs::read_to_string(sf).map_err(|e| e.to_string())?;
                        let mut updated = rewrite_string_prefix(
                            &body,
                            &staging_str,
                            &staging_raw_str,
                            &real_folder_str,
                        );
                        // The optional stock script loads both JSON files unconditionally.
                        for (key, enabled) in
                            [("cameras", export_cameras), ("lights", export_lights)]
                        {
                            if !enabled {
                                let read = format!("with open({}, encoding=\"utf-8\") as fh:\n    {key} = json.load(fh)", key.to_ascii_uppercase());
                                updated = updated.replace(&read, &format!("{key} = []"));
                                if updated.contains(&format!("open({}", key.to_ascii_uppercase())) {
                                    return Err(format!(
                                        "Blender script still requires disabled {key} metadata"
                                    ));
                                }
                            }
                        }
                        fs::write(sf, updated).map_err(|e| e.to_string())?;
                    }
                }

                let mut staged_pairs: Vec<(PathBuf, PathBuf)> =
                    Vec::with_capacity(staged_files.len());
                for sf in staged_files {
                    let rel =
                        rel_within_dir(&sf, &staging_raw, &staging_canon).ok_or_else(|| {
                            format!("Failed to compute relative path for '{}'", sf.display())
                        })?;
                    let dst = real_folder.join(rel);
                    if !retire.contains(&dst) {
                        staged_pairs.push((sf, dst));
                    }
                }

                // Pre-check EVERY target & publish transactionally (zero modifications on conflict/failure).
                publish_staged_files_transactionally(
                    &staged_pairs,
                    &retire,
                    &real_folder,
                    None,
                    overwrite,
                )?;

                // Rewrite reported staging paths in tool response to published paths in real_folder.
                rewrite_json_paths(
                    &mut parsed,
                    &staging_str,
                    &staging_raw_str,
                    &real_folder_str,
                );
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
        let params = msg.get("params").cloned();

        if method == "tools/call" {
            let Some(params_obj) = params.as_ref().and_then(Value::as_object) else {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32602,
                        "message": "Invalid params: tools/call requires an object params"
                    }
                }));
            };
            if params_obj
                .get("name")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32602,
                        "message": "Invalid params: tools/call requires a non-empty string 'name'"
                    }
                }));
            }
        }

        if !self.cfg.enhanced {
            let timeout = if method == "initialize" || method == "tools/list" {
                Duration::from_secs(15)
            } else {
                Duration::from_secs(self.cfg.upstream_timeout_sec)
            };
            if method == "initialize" {
                if let Some(p) = &params {
                    self.init_params = p.clone();
                }
            }
            let res = self.call_upstream(method, params, timeout);
            return Some(match res {
                Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
                Err(e) => {
                    json!({ "jsonrpc": "2.0", "id": id, "error": e.into_error() })
                }
            });
        }

        let res: Result<Value, UpstreamErr> = match method {
            "initialize" => {
                if let Some(p) = params {
                    self.init_params = p;
                }
                let proto = self
                    .init_params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-03-26");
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
            "tools/list" => match self.call_upstream("tools/list", params, Duration::from_secs(15))
            {
                Ok(mut up_res) => {
                    let stock = up_res
                        .get("tools")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let has_rr = stock
                        .iter()
                        .any(|t| t.get("name").and_then(|v| v.as_str()) == Some("run_ruby"));
                    self.upstream_has_run_ruby = Some(has_rr);
                    let decorated = decorate_stock_tools(stock);
                    up_res["tools"] = Value::Array(decorated);
                    Ok(up_res)
                }
                Err(_) => {
                    // Graceful headless-only fallback if upstream sketchup-mcp isn't available
                    Ok(json!({ "tools": headless_tools() }))
                }
            },
            "tools/call" => {
                let name = params
                    .as_ref()
                    .and_then(|p| p.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let arguments = params.as_ref().and_then(|p| p.get("arguments")).cloned();
                Ok(self.handle_tool_call(name, arguments))
            }
            _ => self.call_upstream(
                method,
                params,
                Duration::from_secs(self.cfg.upstream_timeout_sec),
            ),
        };

        Some(match res {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(e) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": e.into_error() })
            }
        })
    }
}

fn validate_camera_args(args: &Value, prefix: &str) -> Result<(), String> {
    let Some(obj) = args.as_object() else {
        return Ok(());
    };
    if let Some(fov_v) = obj.get("fov").filter(|v| !v.is_null()) {
        fov_v
            .as_f64()
            .filter(|n| n.is_finite() && (1.0..=120.0).contains(n))
            .ok_or_else(|| format!("{prefix}fov must be between 1 and 120"))?;
    }
    if let Some(margin_v) = obj.get("margin").filter(|v| !v.is_null()) {
        margin_v
            .as_f64()
            .filter(|n| n.is_finite() && (1.0..=5.0).contains(n))
            .ok_or_else(|| format!("{prefix}margin must be between 1.0 and 5.0"))?;
    }
    if let Some(hm_v) = obj.get("height_mm").filter(|v| !v.is_null()) {
        hm_v.as_f64()
            .filter(|n| n.is_finite() && *n > 0.0)
            .ok_or_else(|| format!("{prefix}height_mm must be positive"))?;
    }
    let parse_v3 = |v: &Value, label: &str| -> Result<[f64; 3], String> {
        let arr = v
            .as_array()
            .filter(|a| a.len() == 3)
            .ok_or_else(|| format!("{prefix}{label} must be a 3-number array"))?;
        let mut out = [0.0f64; 3];
        for (k, x) in arr.iter().enumerate() {
            out[k] = x
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| format!("{prefix}{label} must contain finite numbers"))?;
        }
        Ok(out)
    };
    if let Some(dir_v) = obj.get("direction").filter(|v| !v.is_null()) {
        if dir_v.is_array() {
            let v = parse_v3(dir_v, "direction")?;
            if v[0].hypot(v[1]).hypot(v[2]) <= 1e-9 {
                return Err(format!("{prefix}direction vector must be non-zero"));
            }
        } else if !dir_v.is_string() {
            return Err(format!("{prefix}direction must be a string or 3-vector"));
        }
    }
    if let Some(up_v) = obj.get("up").filter(|v| !v.is_null()) {
        let u = parse_v3(up_v, "up")?;
        if u[0].hypot(u[1]).hypot(u[2]) <= 1e-9 {
            return Err(format!("{prefix}up vector must be non-zero"));
        }
    }
    let eye_opt = obj.get("eye").filter(|v| !v.is_null());
    let tgt_opt = obj.get("target").filter(|v| !v.is_null());
    match (eye_opt, tgt_opt) {
        (Some(eye_v), Some(tgt_v)) => {
            let e = parse_v3(eye_v, "eye")?;
            let t = parse_v3(tgt_v, "target")?;
            if (e[0] - t[0]).hypot(e[1] - t[1]).hypot(e[2] - t[2]) <= 1e-9 {
                return Err(format!("{prefix}eye and target must be distinct points"));
            }
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(format!(
                "{prefix}eye and target must both be specified together"
            ));
        }
        (None, None) => {}
    }
    Ok(())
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
        let msg = match serde_json::from_str::<Value>(trimmed) {
            Ok(v) => v,
            Err(_) => {
                writeln!(
                    out,
                    "{}",
                    json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {"code": -32700, "message": "Parse error"}
                    })
                )
                .map_err(|e| format!("stdout write error: {e}"))?;
                out.flush()
                    .map_err(|e| format!("stdout flush error: {e}"))?;
                continue;
            }
        };
        if !msg.is_object() {
            writeln!(
                out,
                "{}",
                json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32600, "message": "Invalid Request: expected JSON object"}
                })
            )
            .map_err(|e| format!("stdout write error: {e}"))?;
            out.flush()
                .map_err(|e| format!("stdout flush error: {e}"))?;
            continue;
        }
        if msg.get("id").is_none() {
            if let Some(method) = msg.get("method").and_then(|v| v.as_str()) {
                if let Some(ref mut up) = server.upstream {
                    if up.notify(method, msg.get("params").cloned()).is_err() {
                        server.reset_upstream();
                    }
                }
            }
            continue;
        }
        if let Some(resp) = server.handle_request(msg) {
            writeln!(out, "{resp}").map_err(|e| format!("stdout write error: {e}"))?;
            out.flush()
                .map_err(|e| format!("stdout flush error: {e}"))?;
        }
    }
    Ok(())
}
