//! Local implementation of the desktop MCP contract. Discovery never opens a socket.
use crate::bridge::{Bridge, VERSION};
use serde_json::{json, Value};
use std::sync::OnceLock;

fn stock() -> &'static [Value] {
    static TOOLS: OnceLock<Vec<Value>> = OnceLock::new();
    TOOLS.get_or_init(|| {
        serde_json::from_str(include_str!("../native_data/tools.json"))
            .expect("bundled tool schemas")
    })
}

pub(crate) fn linked_output(path: &std::path::Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(m) => {
            if !m.is_file() {
                return Ok(true);
            }
            let st = crate::win_fs::lstat_path(path)
                .map_err(|e| format!("Cannot check {}: {e}", path.display()))?;
            Ok(st.nlink > 1)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("Cannot check {}: {e}", path.display())),
    }
}
pub(crate) fn validate_screenshot(args: &Value) -> Result<(), String> {
    let screenshot = stock()
        .iter()
        .find(|t| t["name"] == "screenshot")
        .expect("bundled screenshot schema");
    normalize(
        &mut args.clone(),
        &screenshot["inputSchema"],
        "screenshot",
        false,
    )
}

pub(crate) struct Desktop {
    pub(crate) bridge: Bridge,
    calculator: Option<crate::calculations::Calculator>,
}

pub(crate) fn text(result: Value) -> Value {
    json!({"content":[{"type":"text","text":result.to_string()}]})
}

impl Desktop {
    pub(crate) fn new(enhanced: bool) -> Self {
        let mut bridge = Bridge::new();
        bridge.exports.render_staged = enhanced;
        Self {
            bridge,
            calculator: None,
        }
    }
    pub(crate) fn request(
        &mut self,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, (i64, String)> {
        let params = params.unwrap_or(Value::Null);
        match method {
            "initialize" => {
                let mut init: Value =
                    serde_json::from_str(include_str!("../native_data/initialize.json"))
                        .expect("bundled MCP metadata");
                if let Some(protocol) = params["protocolVersion"].as_str() {
                    init["protocolVersion"] = json!(protocol);
                }
                if !self.bridge.run_ruby {
                    init["instructions"]=json!(init["instructions"].as_str().unwrap_or("").replace("Prefer the dedicated tools; use run_ruby only when no tool can do the job.","Use the dedicated tools (run_ruby is turned off in this setup)."));
                }
                Ok(init)
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(
                json!({"tools":stock().iter().filter(|t|self.bridge.run_ruby || t["name"]!="run_ruby").collect::<Vec<_>>()}),
            ),
            "tools/call" => {
                let Some(params_obj) = params.as_object() else {
                    return Err((
                        -32602,
                        "Invalid params: tools/call requires an object params".into(),
                    ));
                };
                let Some(name) = params_obj
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    return Err((
                        -32602,
                        "Invalid params: tools/call requires a non-empty string 'name'".into(),
                    ));
                };
                let args = params_obj
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                Ok(self.tool(name, args).unwrap_or_else(
                    |message| json!({"isError":true,"content":[{"type":"text","text":message}]}),
                ))
            }
            _ => Err((-32601, "Method not found".into())),
        }
    }
    fn tool(&mut self, name: &str, mut args: Value) -> Result<Value, String> {
        let schema = stock()
            .iter()
            .find(|t| t["name"] == name)
            .ok_or_else(|| format!("Unknown tool '{name}'"))?;
        normalize(&mut args, &schema["inputSchema"], name, false)?;
        match name {
            "export_for_render" | "export_web_walk" | "install_sketchup_bridge" => {
                crate::native_exports::call(name, &args, &mut self.bridge)
            }
            "ping" => {
                let mut ping = self.bridge.call(name, args)?;
                if !ping.is_object() {
                    ping = json!({});
                }
                ping["mcp_server"] = json!(VERSION);
                ping["bundled_bridge"] = json!(VERSION);
                if let Some(v) = ping["bridge"].as_str() {
                    if let Some(version) = semver(v) {
                        let current = semver(VERSION).unwrap();
                        if version < current {
                            ping["warning"]=json!(format!("The bridge in SketchUp {} is v{v}, older than the bundled v{VERSION}: run install_sketchup_bridge, then fully quit and reopen SketchUp.",ping["sketchup"].as_str().unwrap_or("")));
                        } else if version > current {
                            ping["note"]=json!("The bridge is newer than the MCP server: install the latest .mcpb.");
                        }
                    }
                }
                Ok(text(ping))
            }
            "screenshot" => self.screenshot(args),
            "interior_takeoff" | "check_design" | "check_model" | "furnish_room"
            | "plan_symbols" | "elevation_symbols" => {
                if self.calculator.is_none() {
                    self.calculator = Some(crate::calculations::Calculator::new()?);
                }
                let r = self
                    .calculator
                    .as_ref()
                    .unwrap()
                    .run(name, args, &mut self.bridge);
                if r.is_err() {
                    self.calculator = None;
                }
                r
            }
            "save_model" | "export_png" | "export_file" => {
                let overwrite =
                    args.as_object_mut().unwrap().remove("overwrite") == Some(json!(true));
                let file = args["path"].as_str().unwrap_or("");
                let is_in_place_save = name == "save_model" && file.trim().is_empty();
                if file.is_empty() || is_in_place_save {
                    if name != "save_model" {
                        return Err("Missing path.".into());
                    }
                    if is_in_place_save {
                        args.as_object_mut().unwrap().remove("path");
                    }
                } else {
                    if crate::win_fs::is_dir_like_path(file) {
                        return Err(format!("Output path is a directory: {file}"));
                    }
                    let raw_path = std::path::Path::new(file);
                    if !raw_path.is_absolute() {
                        return Err(format!("path must be absolute, got: {file}"));
                    }
                    let leaf = raw_path
                        .file_name()
                        .ok_or_else(|| format!("Output path has no filename: {file}"))?;
                    let parent = raw_path
                        .parent()
                        .ok_or_else(|| format!("Invalid output path: {file}"))?;
                    let resolved = crate::headless::normalize_file_parent(parent)?.join(leaf);
                    if resolved.symlink_metadata().is_ok_and(|m| m.is_dir()) || resolved.is_dir() {
                        return Err(format!(
                            "Output path is an existing directory: {}",
                            resolved.display()
                        ));
                    }
                    if linked_output(&resolved)? || (resolved.exists() && !overwrite) {
                        return Err(format!(
                            "{} already exists: choose a different file or allow overwrite=true for a regular file.",
                            resolved.display()
                        ));
                    }
                    args["path"] = json!(resolved.to_string_lossy());
                }
                Ok(text(self.bridge.call(name, args)?))
            }
            _ => {
                let command = crate::tags::prepare(name, &mut args);
                Ok(text(self.bridge.named(command, args, name)?))
            }
        }
    }
    fn screenshot(&mut self, args: Value) -> Result<Value, String> {
        use base64::Engine;
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let file = tmp.path().join("viewport.png");
        let mut request = json!({"path":file,"view":args["view"],"restore_view":true});
        if !args["width"].is_null() && !args["height"].is_null() {
            request["width"] = args["width"].clone();
            request["height"] = args["height"].clone();
        } else {
            request["max_size"] = args["width"]
                .as_u64()
                .or(args["height"].as_u64())
                .or(args["max_size"].as_u64())
                .into();
        }
        let res = self.bridge.named("export_png", request, "screenshot")?;
        if !file
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 64 * 1024 * 1024)
        {
            return Err("SketchUp could not export the image".into());
        }
        let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
        let (w, h) = crate::headless::validate_png_bytes(&bytes)?;
        let mut meta = json!({"width":w,"height":h,"view":args["view"].as_str().unwrap_or("current"),"restored":res["restored"]==true});
        if !args["view"].is_null() && res.get("restored").is_none() {
            meta["warning"]=json!("The SketchUp bridge is outdated and did not restore the view. Run install_sketchup_bridge and restart SketchUp.");
        }
        Ok(
            json!({"content":[{"type":"image","data":base64::engine::general_purpose::STANDARD.encode(bytes),"mimeType":"image/png"},{"type":"text","text":meta.to_string()}]}),
        )
    }
}

fn semver(raw: &str) -> Option<[u32; 3]> {
    let mut parts = raw.split('.');
    let mut next = || {
        parts
            .next()?
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    };
    Some([next()?, next()?, next()?])
}

// The stock schema is the offline 1.10.0 tools/list snapshot. Only decode
// JSON-looking strings for typed collections; never reinterpret names or Ruby.
fn normalize(value: &mut Value, s: &Value, path: &str, id_list: bool) -> Result<(), String> {
    let invalid = || format!("Invalid {path}");
    if let Some(variants) = s["anyOf"].as_array() {
        for variant in variants {
            let mut x = value.clone();
            if normalize(&mut x, variant, path, id_list).is_ok() {
                *value = x;
                return Ok(());
            }
        }
        return Err(invalid());
    }
    if let Some(options) = s["type"].as_array() {
        if options.iter().any(|t| {
            (t == "null" && value.is_null())
                || (t == "string" && value.is_string())
                || (t == "number" && value.is_number())
                || (t == "boolean" && value.is_boolean())
        }) {
            return Ok(());
        }
        return Err(invalid());
    }
    if s.get("const").is_some_and(|c| c != value)
        || s["enum"]
            .as_array()
            .is_some_and(|options| !options.contains(value))
    {
        return Err(invalid());
    }
    let kind = s["type"].as_str().unwrap_or("");
    if matches!(kind, "array" | "object") {
        if let Some(raw) = value.as_str() {
            *value = serde_json::from_str(raw).map_err(|_| invalid())?;
        }
    }
    match kind {
        "object" => {
            let obj = value.as_object_mut().ok_or_else(invalid)?;
            if let Some(props) = s["properties"].as_object() {
                for (k, field) in props {
                    if let Some(def) = field.get("default") {
                        obj.entry(k).or_insert_with(|| def.clone());
                    }
                }
            }
            if let Some(req) = s["required"].as_array() {
                for k in req.iter().filter_map(Value::as_str) {
                    if !obj.contains_key(k) {
                        return Err(format!("Missing required argument {path}.{k}"));
                    }
                }
            }
            if s.get("additionalProperties").is_none() {
                obj.retain(|k, _| s["properties"].get(k).is_some());
            }
            for (k, x) in obj.iter_mut() {
                let schema = s["properties"].get(k).unwrap_or(&s["additionalProperties"]);
                if schema == false {
                    return Err(format!("Unexpected field {path}.{k}"));
                }
                if let Some(spec) = s.get("propertyNames") {
                    normalize(&mut json!(k), spec, path, false)?;
                }
                normalize(x, schema, &format!("{path}.{k}"), k == "entity_ids")?;
            }
        }
        "array" => {
            let items = value.as_array_mut().ok_or_else(invalid)?;
            if s["minItems"]
                .as_u64()
                .is_some_and(|n| items.len() < (n as usize))
                || s["maxItems"]
                    .as_u64()
                    .is_some_and(|n| items.len() > n as usize)
            {
                return Err(invalid());
            }
            for (i, x) in items.iter_mut().enumerate() {
                normalize(x, &s["items"], &format!("{path}[{i}]"), id_list)?;
            }
        }
        "integer" | "number" => {
            if id_list {
                if let Some(id) = value
                    .as_str()
                    .map(str::trim)
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                {
                    *value = json!(id.parse::<u64>().map_err(|_| invalid())?);
                }
            }
            let n = value.as_f64().ok_or_else(invalid)?;
            if (kind == "integer" && n.fract() != 0.)
                || s["minimum"].as_f64().is_some_and(|min| n < min)
                || s["maximum"].as_f64().is_some_and(|max| n > max)
                || s["exclusiveMinimum"].as_f64().is_some_and(|min| n <= min)
                || s["exclusiveMaximum"].as_f64().is_some_and(|max| n >= max)
            {
                return Err(invalid());
            }
            if kind == "integer" {
                *value = json!(n as i64);
            }
        }
        "string" => {
            let v = value.as_str().ok_or_else(invalid)?;
            if let Some(pattern) = s["pattern"].as_str() {
                if !regex::Regex::new(pattern)
                    .map_err(|_| invalid())?
                    .is_match(v)
                {
                    return Err(invalid());
                }
            }
        }
        "boolean" if !value.is_boolean() => return Err(invalid()),
        "null" if !value.is_null() => return Err(invalid()),
        _ => {}
    }
    Ok(())
}
