//! Lazy upstream stdio JSON-RPC 2.0 client with bounded timeouts and clean dead-child teardown.

#[path = "../../pipe_io.rs"]
mod pipe_io;

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{find_node_binary, find_python_binary, is_executable_file};

pub enum UpstreamErr {
    /// Transport/process died or timed out -> drop child so next request reconnects cleanly.
    Transport(String),
    /// Upstream stayed alive and returned a JSON-RPC error response.
    Rpc { code: i64, message: String },
}

impl UpstreamErr {
    pub fn message(&self) -> &str {
        match self {
            Self::Transport(s) => s,
            Self::Rpc { message, .. } => message,
        }
    }
}

pub struct UpstreamClient {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Result<String, String>>,
    next_id: u64,
}

fn is_js_script(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("js" | "mjs" | "cjs")
    )
}

fn is_py_script(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("py" | "pyw")
    )
}

impl UpstreamClient {
    /// Spawn upstream process WITHOUT sending `initialize` (used for single-handshake `PSMCP_VISUAL=0` passthrough).
    pub fn spawn_raw(
        upstream_path: &Path,
        node_override: Option<&PathBuf>,
        python_override: Option<&PathBuf>,
    ) -> Result<Self, String> {
        let upstream_abs = if upstream_path.is_absolute() {
            upstream_path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(upstream_path))
                .unwrap_or_else(|_| upstream_path.to_path_buf())
        };
        if !upstream_abs.is_file() {
            return Err(format!(
                "Upstream photoshop-mcp entry not found at {}",
                upstream_path.display()
            ));
        }

        let mut cmd = if is_py_script(&upstream_abs) {
            let (py_bin, py_prefix) = find_python_binary(python_override).ok_or_else(|| {
                "Could not locate Python binary to launch upstream photoshop-mcp (set PHOTOSHOP_MCP_PYTHON)."
                    .to_string()
            })?;
            let mut c = Command::new(&py_bin);
            for arg in &py_prefix {
                c.arg(arg);
            }
            c.arg("-u")
                .arg(&upstream_abs)
                .env("PYTHONUTF8", "1")
                .env("PYTHONIOENCODING", "utf-8")
                .env("PYTHONUNBUFFERED", "1");
            c
        } else if node_override.is_some()
            || is_js_script(&upstream_abs)
            || !is_executable_file(&upstream_abs)
        {
            let node = find_node_binary(node_override).ok_or_else(|| {
                "Could not locate Node.js binary to launch upstream photoshop-mcp (set PHOTOSHOP_MCP_NODE)."
                    .to_string()
            })?;
            let mut c = Command::new(&node);
            c.arg(&upstream_abs);
            c
        } else {
            Command::new(&upstream_abs)
        };

        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| {
                format!(
                    "Failed to spawn upstream '{}': {e}",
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
            let mut raw = Vec::new();
            loop {
                raw.clear();
                match reader.read_until(b'\n', &mut raw) {
                    Ok(0) => {
                        let _ = tx.send(Err(
                            "Upstream photoshop-mcp closed stdout unexpectedly".into()
                        ));
                        break;
                    }
                    Ok(_) => {
                        if let Ok(line) = String::from_utf8(raw.clone()) {
                            if tx.send(Ok(line)).is_err() {
                                break;
                            }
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

    /// Spawn upstream process and perform the MCP `initialize` + `notifications/initialized` handshake once.
    pub fn spawn_handshaked(
        upstream_path: &Path,
        node_override: Option<&PathBuf>,
        python_override: Option<&PathBuf>,
        init_params: &Value,
        handshake_timeout: Duration,
        cancelled: &AtomicBool,
    ) -> Result<Self, String> {
        let mut client = Self::spawn_raw(upstream_path, node_override, python_override)?;
        client
            .request_with_timeout(
                "initialize",
                Some(init_params.clone()),
                handshake_timeout,
                cancelled,
            )
            .map_err(|e| e.message().to_string())?;
        if cancelled.load(Ordering::Acquire) {
            return Err("Cancelled during upstream initialize".into());
        }
        client
            .notify("notifications/initialized", None)
            .map_err(|e| e.message().to_string())?;
        Ok(client)
    }

    pub fn notify(&mut self, method: &str, params: Option<Value>) -> Result<(), UpstreamErr> {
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

    pub fn request_with_timeout(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
        cancelled: &AtomicBool,
    ) -> Result<Value, UpstreamErr> {
        let id = format!("ps_rs_{}", self.next_id);
        self.next_id += 1;
        let msg = if let Some(p) = params {
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": p })
        } else {
            json!({ "jsonrpc": "2.0", "id": id, "method": method })
        };
        if cancelled.load(Ordering::Acquire) {
            return Err(UpstreamErr::Rpc {
                code: -32800,
                message: "Cancelled before dispatch".into(),
            });
        }
        let mut deadline = Instant::now() + timeout;
        pipe_io::write_line(&mut self.stdin, &msg, deadline, Some(cancelled)).map_err(|e| {
            UpstreamErr::Transport(format!(
                "Upstream write failed: {e}. Check state before retrying."
            ))
        })?;
        let mut notified = false;
        loop {
            if cancelled.load(Ordering::Acquire) {
                if method == "initialize" {
                    return Err(UpstreamErr::Transport(
                        "Cancelled during upstream initialize".into(),
                    ));
                }
                if !notified {
                    // This is the active subrequest's wire ID, not the caller's ID.
                    self.notify("notifications/cancelled", Some(json!({"requestId":id})))?;
                    notified = true;
                    // A cancelled server need not send a reply. If it stays silent,
                    // discard the uncertain child without replaying anything.
                    deadline = deadline.min(Instant::now() + Duration::from_millis(500));
                }
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(UpstreamErr::Transport(format!(
                    "Upstream photoshop-mcp timed out after {}ms on '{method}'",
                    timeout.as_millis()
                )));
            }
            let raw = match self.rx.recv_timeout(rem.min(Duration::from_millis(20))) {
                Ok(Ok(line)) => line,
                Ok(Err(e)) => return Err(UpstreamErr::Transport(e)),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(UpstreamErr::Transport(
                        "Upstream photoshop-mcp process exited unexpectedly".into(),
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
                    let code = err.get("code").and_then(|v| v.as_i64()).unwrap_or(-32603);
                    let message = err
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Upstream MCP error")
                        .to_string();
                    return Err(UpstreamErr::Rpc { code, message });
                }
                let result = resp
                    .get("result")
                    .filter(|v| {
                        (method != "initialize" || v.is_object())
                            && (method != "tools/list" || v["tools"].is_array())
                            && (method != "tools/call" || v.is_object())
                    })
                    .ok_or_else(|| {
                        UpstreamErr::Transport(format!(
                            "Missing or invalid response to '{method}'. Check state before retrying."
                        ))
                    })?;
                if method == "tools/call" {
                    if result.get("content").is_some_and(|c| !c.is_array()) {
                        return Err(UpstreamErr::Transport(
                            "Invalid tool result content (expected array). Check state before retrying.".into(),
                        ));
                    }
                    if !result["content"].is_array() && !result["structuredContent"].is_object() {
                        return Err(UpstreamErr::Transport(
                            "Missing tool result content. Check state before retrying.".into(),
                        ));
                    }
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
