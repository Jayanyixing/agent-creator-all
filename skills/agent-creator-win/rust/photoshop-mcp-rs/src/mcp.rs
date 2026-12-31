//! Native Rust MCP stdio server with visual feedback queue, lazy upstream proxying, and offline PSD audit.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::camera::{
    assemble_frame, capture_jsx, observe_script, read_stamp, validate_options, CaptureTarget,
    FeedbackMode, Frame, FrameRenderer, StampStatus, VisualOptions, ACTIVE_ID,
};
use crate::config::{McpConfig, FULL_VERSION};
use crate::extendscript::{extract_script_result, json_safe_int, parse_active_id};
use crate::tools::{
    audit_psd_tool, decorate_tools, is_visual_name, run_audit_psd, server_instructions,
    AUDIT_PSD_TOOL, CLOSE_DOC_TOOL, INSPECT_TOOL, SCRIPT_TOOL,
};
use crate::upstream::{UpstreamClient, UpstreamErr};

const INTERNAL_SCRIPT_TIMEOUT_MS: u64 = 20_000;

fn text_block(text: impl Into<String>) -> Value {
    json!({ "type": "text", "text": text.into() })
}

fn tool_error(msg: impl Into<String>) -> Value {
    json!({
        "isError": true,
        "content": [text_block(msg)]
    })
}

fn append_content(mut result: Value, extra: Vec<Value>) -> Value {
    if let Some(obj) = result.as_object_mut() {
        let content = obj
            .entry("content".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = content.as_array_mut() {
            arr.extend(extra);
        } else {
            obj.insert("content".into(), Value::Array(extra));
        }
        result
    } else {
        json!({ "content": extra })
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn normalize_init_params(raw: Option<Value>) -> Value {
    let mut obj = raw.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    obj.entry("protocolVersion".to_string())
        .or_insert_with(|| json!("2025-03-26"));
    obj.entry("capabilities".to_string())
        .or_insert_with(|| json!({}));
    obj.entry("clientInfo".to_string()).or_insert_with(|| {
        json!({
            "name": "photoshop-mcp-rs",
            "version": FULL_VERSION
        })
    });
    Value::Object(obj)
}

// Keep a separate token per request. A late cancellation for a finished ID
// must not poison a later request, including after an upstream restart.
type Pending = Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>;
struct IncomingMsg {
    cancelled: Arc<AtomicBool>,
    msg: Value,
    enqueued_at: Instant,
}

pub struct McpServer {
    cfg: McpConfig,
    init_params: Value,
    upstream: Option<UpstreamClient>,
    passthrough_initialized: bool,
    enabled_visual: Option<HashSet<String>>,
    upstream_has_inspect: bool,
    native_inspect_enabled: bool,
    renderer: FrameRenderer,
    cancelled: Arc<AtomicBool>,
}

impl McpServer {
    pub fn new(cfg: McpConfig) -> Self {
        Self {
            cfg,
            init_params: json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "photoshop-mcp-rs", "version": FULL_VERSION }
            }),
            upstream: None,
            passthrough_initialized: false,
            enabled_visual: None,
            upstream_has_inspect: false,
            native_inspect_enabled: false,
            renderer: FrameRenderer::new(),
            cancelled: Arc::default(),
        }
    }

    fn reset_upstream(&mut self) {
        self.upstream = None;
        self.enabled_visual = None;
        self.upstream_has_inspect = false;
        self.native_inspect_enabled = false;
    }

    fn resolve_upstream_path(&self) -> Result<PathBuf, String> {
        self.cfg.upstream_path.clone().ok_or_else(|| {
            "Upstream photoshop-mcp entry not found (set PHOTOSHOP_MCP_UPSTREAM, place mcp/photoshop/win_ps_com_mcp.py, or install mcp/photoshop/node_modules).".to_string()
        })
    }

    fn handshake_timeout(&self) -> Duration {
        self.cfg.upstream_timeout.min(Duration::from_secs(20))
    }

    fn ensure_upstream(
        &mut self,
        raw_passthrough_init: bool,
    ) -> Result<&mut UpstreamClient, String> {
        if self.upstream.is_none() {
            let path = self.resolve_upstream_path()?;
            let client = if raw_passthrough_init {
                // Passthrough initialize: spawn raw and forward client's single initialize 1-to-1.
                UpstreamClient::spawn_raw(
                    &path,
                    self.cfg.node_override.as_ref(),
                    self.cfg.python_override.as_ref(),
                )?
            } else {
                UpstreamClient::spawn_handshaked(
                    &path,
                    self.cfg.node_override.as_ref(),
                    self.cfg.python_override.as_ref(),
                    &self.init_params,
                    self.handshake_timeout(),
                    &self.cancelled,
                )?
            };
            self.upstream = Some(client);
        }
        Ok(self.upstream.as_mut().unwrap())
    }

    /// Execute an upstream JSON-RPC request with bounded timeout.
    /// On transport/pipe/timeout failure, clears the dead child handle so the next request reconnects cleanly,
    /// and NEVER automatically replays the failed call!
    fn call_upstream(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
        raw_passthrough_init: bool,
    ) -> Result<Value, UpstreamErr> {
        let res = {
            let cancelled = self.cancelled.clone();
            let up = self
                .ensure_upstream(raw_passthrough_init)
                .map_err(UpstreamErr::Transport)?;
            up.request_with_timeout(method, params, timeout, &cancelled)
        };
        match res {
            Ok(v) => Ok(v),
            Err(UpstreamErr::Transport(e)) => {
                self.reset_upstream();
                Err(UpstreamErr::Transport(e))
            }
            Err(err @ UpstreamErr::Rpc { .. }) => Err(err),
        }
    }

    fn call_upstream_tool(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let timeout = self.cfg.upstream_timeout;
        self.call_upstream(
            "tools/call",
            Some(json!({ "name": name, "arguments": args })),
            timeout,
            false,
        )
        .map_err(|e| e.message().to_string())
    }

    /// Run an internal JSX snippet (`ACTIVE_ID` or `captureJSX`) via upstream `photoshop_execute_script`.
    /// Explicitly passes `document_id: null` so upstream does NOT silently switch active tabs.
    fn run_internal_jsx(&mut self, jsx: &str) -> Result<Value, String> {
        let timeout = self.cfg.upstream_timeout.min(Duration::from_secs(30));
        let res = self
            .call_upstream(
                "tools/call",
                Some(json!({
                    "name": SCRIPT_TOOL,
                    "arguments": {
                        "code": jsx,
                        "document_id": null,
                        "timeout_ms": INTERNAL_SCRIPT_TIMEOUT_MS
                    }
                })),
                timeout,
                false,
            )
            .map_err(|e| e.message().to_string())?;
        extract_script_result(&res)
    }

    fn capture_frame(
        &mut self,
        target: CaptureTarget,
        opts: &VisualOptions,
        dir: &std::path::Path,
    ) -> Result<Frame, String> {
        let jsx = capture_jsx(target, opts, dir)?;
        let info = self.run_internal_jsx(&jsx)?;
        assemble_frame(info, target.id, dir)
    }

    fn sync_visual_catalog_if_needed(&mut self) -> Result<(), String> {
        if self.enabled_visual.is_some() {
            return Ok(());
        }
        let up_res = self
            .call_upstream(
                "tools/list",
                Some(json!({})),
                self.handshake_timeout(),
                false,
            )
            .map_err(|e| e.message().to_string())?;
        let stock = up_res
            .get("tools")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let catalog = decorate_tools(stock);
        self.enabled_visual = Some(catalog.enabled_visual);
        self.upstream_has_inspect = catalog.upstream_has_inspect;
        self.native_inspect_enabled = catalog.native_inspect_enabled;
        Ok(())
    }

    fn is_visual_enabled(&self, name: &str) -> bool {
        self.enabled_visual
            .as_ref()
            .is_some_and(|set| set.contains(name))
    }

    fn handle_inspect_canvas(&mut self, args: &Map<String, Value>) -> Value {
        let res: Result<Value, String> = (|| {
            let unknown: Vec<&str> = args
                .keys()
                .map(String::as_str)
                .filter(|k| !matches!(*k, "document_id" | "feedback" | "focus_rect" | "compare"))
                .collect();
            if !unknown.is_empty() {
                return Err(format!(
                    "Unknown argument(s) for photoshop_inspect_canvas: {}",
                    unknown.join(", ")
                ));
            }
            let opts = validate_options(args)?;
            if opts.feedback == FeedbackMode::Off {
                return Err("Inspection needs a visible frame".into());
            }
            let doc_id = args
                .get("document_id")
                .and_then(json_safe_int)
                .filter(|id| *id > 0)
                .ok_or_else(|| "Missing document ID".to_string())?;
            let dir = tempfile::Builder::new()
                .prefix("psframe-")
                .tempdir()
                .map_err(|e| format!("Failed to create scratch dir: {e}"))?;
            let frame = self.capture_frame(
                CaptureTarget {
                    id: doc_id,
                    rev: -1,
                },
                &opts,
                dir.path(),
            )?;
            let content = self.renderer.render(&frame, opts.compare);
            Ok(json!({
                "content": content,
                "structuredContent": Value::Object(frame.info)
            }))
        })();

        match res {
            Ok(v) => v,
            Err(e) => tool_error(format!("Cannot inspect the requested canvas: {e}")),
        }
    }

    fn handle_visual_tool_call(&mut self, name: &str, args: Map<String, Value>) -> Value {
        let opts = match validate_options(&args) {
            Ok(o) => o,
            Err(e) => return tool_error(format!("Edit not run: {e}")),
        };

        let mut original = args;
        original.remove("feedback");
        original.remove("focus_rect");
        original.remove("compare");

        if opts.feedback == FeedbackMode::Off {
            self.renderer.clear();
            return match self.call_upstream_tool(name, Value::Object(original)) {
                Ok(r) => r,
                Err(e) => tool_error(e),
            };
        }

        let scratch = match tempfile::Builder::new().prefix("psframe-").tempdir() {
            Ok(td) => td,
            Err(e) => {
                return tool_error(format!("Edit not run: failed to create scratch dir: {e}"))
            }
        };

        let mut input = original;
        let scripted = name == SCRIPT_TOOL;
        let mut pinned_doc_id: Option<i64> = None;

        if scripted {
            let Some(code) = input.get("code").and_then(|v| v.as_str()).map(String::from) else {
                return tool_error("Edit not run: missing JSX code");
            };
            let automatic =
                opts.feedback == FeedbackMode::Auto && opts.focus_rect.is_none() && !opts.compare;
            input.insert(
                "code".into(),
                Value::String(observe_script(&code, scratch.path(), automatic)),
            );
        } else {
            // Resolve intended document_id BEFORE editing so edits never drift to another active tab.
            let needs_pin = match input.get("document_id") {
                None | Some(Value::Null) => true,
                Some(v) => json_safe_int(v) == Some(0),
            };
            if needs_pin {
                let active_val = match self.run_internal_jsx(ACTIVE_ID) {
                    Ok(v) => v,
                    Err(e) => return tool_error(format!("Edit not run: cannot pin target. {e}")),
                };
                match parse_active_id(&active_val) {
                    Some(id) if id > 0 => {
                        input.insert("document_id".into(), json!(id));
                        pinned_doc_id = Some(id);
                    }
                    _ => return tool_error("Edit not run: no active document"),
                }
            } else {
                match input.get("document_id").and_then(json_safe_int) {
                    Some(id) if id > 0 => {
                        pinned_doc_id = Some(id);
                    }
                    _ => return tool_error("Edit not run: invalid document_id"),
                }
            }
        }

        // Dispatch edit once — NEVER replay on transport failure!
        let result = match self.call_upstream_tool(name, Value::Object(input)) {
            Ok(r) => r,
            Err(e) => return tool_error(e),
        };

        if result.get("isError").and_then(|v| v.as_bool()) == Some(true) {
            return result;
        }

        let target = if scripted {
            match read_stamp(scratch.path()) {
                Ok(stamp) => match stamp.status {
                    StampStatus::Unchanged => return result,
                    StampStatus::Detached => {
                        self.renderer.clear();
                        return append_content(
                            result,
                            vec![text_block(
                                "Script finished without a confirmed active target. No image captured. Keep the edited tab open for inspection. Do not replay the script.",
                            )],
                        );
                    }
                    StampStatus::Ready => CaptureTarget {
                        id: stamp.id,
                        rev: stamp.rev,
                    },
                },
                Err(e) => {
                    return append_content(
                        result,
                        vec![text_block(format!(
                            "Edit completed. Preview unavailable: {}. Do not repeat the edit. Check the target ID and use photoshop_inspect_canvas.",
                            truncate_chars(&e, 200)
                        ))],
                    );
                }
            }
        } else {
            let Some(doc_id) = pinned_doc_id else {
                return append_content(
                    result,
                    vec![text_block(
                        "Edit completed. Preview unavailable: Missing document ID. Do not repeat the edit. Check the target ID and use photoshop_inspect_canvas.",
                    )],
                );
            };
            CaptureTarget {
                id: doc_id,
                rev: -1,
            }
        };

        match self.capture_frame(target, &opts, scratch.path()) {
            Ok(frame) => {
                let parts = self.renderer.render(&frame, opts.compare);
                append_content(result, parts)
            }
            Err(e) => append_content(
                result,
                vec![text_block(format!(
                    "Edit completed. Preview unavailable: {}. Do not repeat the edit. Check the target ID and use photoshop_inspect_canvas.",
                    truncate_chars(&e, 200)
                ))],
            ),
        }
    }

    fn handle_tool_call(
        &mut self,
        name: &str,
        raw_args: Option<Value>,
        enqueued_at: Instant,
    ) -> Value {
        let args = match raw_args {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(m)) => m,
            Some(_) => return tool_error("Tool arguments must be a JSON object"),
        };

        // 1. Offline PSD/PSB auditor: runs without Photoshop, Node, or canvas queue.
        if name == AUDIT_PSD_TOOL {
            return run_audit_psd(&args);
        }

        // 2. Canvas queue 30-second enqueue wait guard (exact feedback.mjs parity).
        if enqueued_at.elapsed() > self.cfg.queue_wait_limit {
            return tool_error(
                "Canvas queue busy. This request did not run. Check the current document state.",
            );
        }

        // 3. Native canvas inspector (lazily sync catalog so upstream inspect isn't shadowed
        //    and unsupported upstreams without photoshop_execute_script aren't misrouted).
        if name == INSPECT_TOOL {
            if self.enabled_visual.is_none() {
                if let Err(e) = self.sync_visual_catalog_if_needed() {
                    return tool_error(format!("Cannot inspect the requested canvas: {e}"));
                }
            }
            if self.upstream_has_inspect {
                return match self.call_upstream_tool(name, Value::Object(args)) {
                    Ok(r) => r,
                    Err(e) => tool_error(e),
                };
            }
            if !self.native_inspect_enabled {
                return tool_error(
                    "Cannot inspect the requested canvas: upstream does not expose photoshop_execute_script",
                );
            }
            return self.handle_inspect_canvas(&args);
        }

        // 4. Close document invalidates previous-overview cache.
        if name == CLOSE_DOC_TOOL {
            self.renderer.clear();
        }

        // 5. Visual tool vs stock passthrough tool: lazily sync upstream tools/list once before
        //    intercepting any matching tool name so readOnlyHint and upstream support are respected.
        if is_visual_name(name) && self.enabled_visual.is_none() {
            if let Err(e) = self.sync_visual_catalog_if_needed() {
                return tool_error(e);
            }
        }
        if self.is_visual_enabled(name) {
            self.handle_visual_tool_call(name, args)
        } else {
            match self.call_upstream_tool(name, Value::Object(args)) {
                Ok(r) => r,
                Err(e) => tool_error(e),
            }
        }
    }

    fn handle_notification(&mut self, msg: &Value) {
        let Some(method) = msg.get("method").and_then(|v| v.as_str()) else {
            return;
        };
        if let Some(ref mut up) = self.upstream {
            if up.notify(method, msg.get("params").cloned()).is_err() {
                self.reset_upstream();
            }
        }
    }

    fn handle_request(&mut self, msg: Value, enqueued_at: Instant) -> Option<Value> {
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

        // Pure passthrough mode (`PSMCP_VISUAL=0`): single initialize handshake, zero visual decoration.
        if !self.cfg.visual_enabled {
            let is_init = method == "initialize";
            if is_init {
                if let Some(ref p) = params {
                    self.init_params = p.clone();
                }
            }
            let timeout = if is_init || method == "tools/list" {
                self.handshake_timeout()
            } else {
                self.cfg.upstream_timeout
            };
            let raw_init = is_init || !self.passthrough_initialized;
            let res = self.call_upstream(method, params, timeout, raw_init);
            if is_init && res.is_ok() {
                self.passthrough_initialized = true;
            }
            return Some(match res {
                Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
                Err(UpstreamErr::Rpc { code, message }) => {
                    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
                }
                Err(UpstreamErr::Transport(e)) => {
                    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": e } })
                }
            });
        }

        // Visual / enhanced mode (`PSMCP_VISUAL != 0`).
        let res: Result<Value, (i64, String)> = match method {
            "initialize" => {
                self.init_params = normalize_init_params(params);
                let proto = self
                    .init_params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-03-26");
                Ok(json!({
                    "protocolVersion": proto,
                    "serverInfo": {
                        "name": "photoshop-mcp-rs",
                        "version": FULL_VERSION
                    },
                    "capabilities": {
                        "tools": {},
                        "prompts": {},
                        "resources": {}
                    },
                    "instructions": server_instructions()
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => {
                if !self.cfg.upstream_explicit && self.cfg.upstream_path.is_none() {
                    Ok(json!({ "tools": [audit_psd_tool()] }))
                } else {
                    match self.call_upstream("tools/list", params, self.handshake_timeout(), false)
                    {
                        Ok(mut up_res) => {
                            let stock = up_res
                                .get("tools")
                                .and_then(|v| v.as_array())
                                .cloned()
                                .unwrap_or_default();
                            let catalog = decorate_tools(stock);
                            self.enabled_visual = Some(catalog.enabled_visual);
                            self.upstream_has_inspect = catalog.upstream_has_inspect;
                            self.native_inspect_enabled = catalog.native_inspect_enabled;
                            up_res["tools"] = Value::Array(catalog.tools);
                            Ok(up_res)
                        }
                        Err(UpstreamErr::Rpc { code, message }) => Err((code, message)),
                        Err(UpstreamErr::Transport(e)) => Err((-32603, e)),
                    }
                }
            }
            "tools/call" => {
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
                let arguments = params_obj.get("arguments").cloned();
                Ok(self.handle_tool_call(name, arguments, enqueued_at))
            }
            _ => self
                .call_upstream(method, params, self.cfg.upstream_timeout, false)
                .map_err(|e| match e {
                    UpstreamErr::Rpc { code, message } => (code, message),
                    UpstreamErr::Transport(msg) => (-32603, msg),
                }),
        };

        Some(match res {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        })
    }
}

// Keep one complete JSON-RPC line per lock across the reader and both workers.
fn write_response(response: &Value) -> Result<(), String> {
    let mut out = io::stdout().lock();
    writeln!(out, "{response}").map_err(|e| format!("stdout write error: {e}"))?;
    out.flush().map_err(|e| format!("stdout flush error: {e}"))
}

fn serve_queue(
    cfg: McpConfig,
    rx: mpsc::Receiver<IncomingMsg>,
    pending: Pending,
) -> Result<(), String> {
    let mut server = McpServer::new(cfg);
    for incoming in rx {
        let Some(id) = incoming.msg.get("id") else {
            server.handle_notification(&incoming.msg);
            continue;
        };
        let key = id.to_string();
        server.cancelled = incoming.cancelled;
        let response = if server.cancelled.load(Ordering::Acquire) {
            None
        } else {
            server.handle_request(incoming.msg, incoming.enqueued_at)
        };
        let mut requests = pending.lock().unwrap();
        if requests
            .get(&key)
            .is_some_and(|flag| Arc::ptr_eq(flag, &server.cancelled))
        {
            requests.remove(&key);
        }
        drop(requests);
        if server.cancelled.load(Ordering::Acquire) {
            server.renderer.clear();
            continue;
        }
        if let Some(resp) = response {
            write_response(&resp)?;
        }
    }
    Ok(())
}

pub fn run_mcp_stdio(cfg: McpConfig) -> Result<(), String> {
    let (canvas_tx, canvas_rx) = mpsc::channel::<IncomingMsg>();
    let (audit_tx, audit_rx) = mpsc::channel::<IncomingMsg>();
    let pending = Pending::default();
    let requests = pending.clone();
    let enhanced = cfg.visual_enabled;
    let reader = thread::spawn(move || -> Result<(), String> {
        let stdin = io::stdin();
        let mut stdin_lock = stdin.lock();
        let mut raw = Vec::new();
        loop {
            raw.clear();
            let n = stdin_lock
                .read_until(b'\n', &mut raw)
                .map_err(|e| format!("stdin read error: {e}"))?;
            if n == 0 {
                break;
            }
            let line = match std::str::from_utf8(&raw) {
                Ok(s) => s,
                Err(_) => {
                    write_response(&json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {"code": -32700, "message": "Parse error: invalid UTF-8"}
                    }))?;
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
                    write_response(&json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {"code": -32700, "message": "Parse error"}
                    }))?;
                    continue;
                }
            };
            if !msg.is_object() {
                write_response(&json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32600, "message": "Invalid Request: expected JSON object"}
                }))?;
                continue;
            }
            let method = msg.get("method").and_then(Value::as_str);
            if method == Some("notifications/cancelled") && msg.get("id").is_none() {
                if let Some(id) = msg.pointer("/params/requestId") {
                    if let Some(flag) = requests.lock().unwrap().get(&id.to_string()) {
                        flag.store(true, Ordering::Release);
                    }
                }
                continue;
            }
            let cancelled = Arc::new(AtomicBool::new(false));
            if let Some(id) = msg.get("id") {
                if !(id.is_string() || id.is_number()) {
                    write_response(&json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {"code": -32600, "message": "Invalid Request: id must be a string or number"}
                    }))?;
                    continue;
                }
                let mut pending = requests.lock().unwrap();
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    pending.entry(id.to_string())
                {
                    entry.insert(cancelled.clone());
                } else {
                    drop(pending);
                    write_response(&json!({
                        "jsonrpc": "2.0", "id": id,
                        "error": {"code": -32600, "message": "Duplicate pending request ID"}
                    }))?;
                    continue;
                }
            }
            let offline = enhanced
                && (method == Some("ping")
                    || (method == Some("tools/call")
                        && msg.pointer("/params/name").and_then(Value::as_str)
                            == Some(AUDIT_PSD_TOOL)));
            let tx = if offline { &audit_tx } else { &canvas_tx };
            if tx
                .send(IncomingMsg {
                    msg,
                    cancelled,
                    enqueued_at: Instant::now(),
                })
                .is_err()
            {
                break;
            }
        }
        Ok(())
    });
    // Disk audits and enhanced pings never touch the upstream or the canvas cache.
    let audit_cfg = cfg.clone();
    let audit_pending = pending.clone();
    let audit = thread::spawn(move || serve_queue(audit_cfg, audit_rx, audit_pending));
    serve_queue(cfg, canvas_rx, pending)?;
    audit.join().map_err(|_| "audit thread panicked")??;
    reader.join().map_err(|_| "stdin reader thread panicked")?
}
