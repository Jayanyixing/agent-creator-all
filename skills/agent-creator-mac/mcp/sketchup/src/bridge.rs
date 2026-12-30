//! SU MCP Bridge 1.10.0: one JSON request per connection, serialized on the
//! stdio thread. A lost reply must never replay an operation.
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_RESPONSE: u64 = 64 * 1024 * 1024;
pub(crate) const VERSION: &str = "1.10.0";
/// The caller must still validate the tool-specific receipt after a reply.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dispatch {
    NotSent,
    Unconfirmed,
    Replied,
}

pub(crate) struct Bridge {
    pub(crate) dispatch: Dispatch,
    host: String,
    port: u16,
    timeout: Duration,
    seq: u64,
    token: Option<String>,
    pub(crate) run_ruby: bool,
    pub(crate) exports: crate::native_exports::ExportState,
}
pub(crate) fn setting(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !(v.is_empty() || (v.starts_with("${") && v.ends_with('}'))))
}
fn number(name: &str, default: f64, max: f64) -> f64 {
    setting(name)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
        .clamp(1., max)
}
fn hint(name: &str) -> &'static str {
    match name {
        "ping"|"model_info"|"list_tags"|"list_components"|"list_materials"|"selection_info"|"plan_tree"|"plan_geometry"|"quantity_takeoff"|"measure_tags"|"check_model"|"check_design"|"screenshot"|"set_view"|"select_entities"=>" This command does not modify the model and can be retried. For large models increase SKETCHUP_MCP_TIMEOUT first.",
        "export_web_walk"=>" The page around the model is NOT complete. Wait for SketchUp before exporting again. Do not use undo.",
        "undo"|"save_model"|"open_model"|"new_model"|"export_file"|"export_png"|"export_for_render"=>" The command MAY HAVE ALREADY RUN. Do NOT retry right away and do NOT use undo. Wait for SketchUp, then check the model or output.",
        _=>" The command MAY HAVE ALREADY RUN. Do NOT retry right away. Check model_info or selection_info before repeating."
    }
}
fn candidates(port: u16) -> Vec<String> {
    let Some(home) = env::var_os("HOME") else {
        return vec![];
    };
    let root = PathBuf::from(home).join("Library/Application Support");
    let Ok(entries) = fs::read_dir(root) else {
        return vec![];
    };
    let mut tokens = vec![];
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .strip_prefix("SketchUp ")
            .is_some_and(|v| v.len() == 4 && v.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let path = entry
            .path()
            .join(format!("SketchUp/Plugins/su_mcp/token_{port}.txt"));
        if let Ok(meta) = path.symlink_metadata() {
            if meta.is_file() && meta.len() <= 4096 {
                if let Ok(text) = fs::read_to_string(&path) {
                    if !text.trim().is_empty() {
                        tokens.push((meta.modified().ok(), text.trim().to_string()));
                    }
                }
            }
        }
    }
    tokens.sort_by_key(|v| std::cmp::Reverse(v.0));
    tokens.into_iter().map(|x| x.1).collect()
}
impl Bridge {
    pub(crate) fn new() -> Self {
        Self {
            dispatch: Dispatch::NotSent,
            host: setting("SKETCHUP_MCP_HOST").unwrap_or_else(|| "127.0.0.1".into()),
            port: number("SKETCHUP_MCP_PORT", 9876., 65535.).round() as u16,
            timeout: Duration::from_secs_f64(number("SKETCHUP_MCP_TIMEOUT", 120., 3600.)),
            seq: 0,
            token: setting("SKETCHUP_MCP_TOKEN"),
            run_ruby: !setting("SKETCHUP_MCP_RUN_RUBY").is_some_and(|v| {
                matches!(
                    v.to_ascii_lowercase().as_str(),
                    "false" | "0" | "off" | "no"
                )
            }),
            exports: Default::default(),
        }
    }

    pub(crate) fn call(&mut self, cmd: &str, params: Value) -> Result<Value, String> {
        self.named(cmd, params, cmd)
    }
    pub(crate) fn named(
        &mut self,
        cmd: &str,
        mut params: Value,
        label: &str,
    ) -> Result<Value, String> {
        if cmd == "run_ruby" && !self.run_ruby {
            return Err("run_ruby is disabled".into());
        }
        if let Some(obj) = params.as_object_mut() {
            obj.retain(|_, v| !v.is_null());
        }
        let mut reply = self.exchange(cmd, &params, label, self.token.clone())?;
        // BAD_TOKEN is emitted before dispatch. Never retry on transport errors.
        if denied(&reply) && matches!(self.host.as_str(), "127.0.0.1" | "localhost" | "::1") {
            for t in candidates(self.port) {
                if self.token.as_ref() == Some(&t) {
                    continue;
                }
                reply = self.exchange(cmd, &params, label, Some(t.clone()))?;
                if !denied(&reply) {
                    self.token = Some(t);
                    break;
                }
            }
        }
        if denied(&reply) {
            return Err(format!("SketchUp refused the command. Check the SU MCP Bridge access token for port {} and the user running SketchUp.", self.port));
        }
        if reply["ok"] == true {
            return reply
                .get_mut("result")
                .map(Value::take)
                .ok_or_else(|| format!("Missing result for '{label}'.{}", hint(label)));
        }
        let mut message = match &reply["error"] {
            Value::String(s) if !s.is_empty() => s.clone(),
            Value::Null => format!("Unknown error from SketchUp.{}", hint(label)),
            other => other.to_string(),
        };
        if let Some(lines) = reply["backtrace"].as_array() {
            let bt = lines
                .iter()
                .filter_map(Value::as_str)
                .filter(|x| x.starts_with("mcp_run_ruby:"))
                .take(3)
                .collect::<Vec<_>>();
            if !bt.is_empty() {
                message.push_str(&format!(
                    "\n(Location in run_ruby code: {})",
                    bt.join(" | ")
                ));
            }
        }
        if message.contains("Unsupported command") {
            message.push_str(&format!(" The SketchUp bridge may be older than v{VERSION}. Run install_sketchup_bridge, then fully quit and reopen SketchUp."));
        }
        Err(message)
    }
    fn exchange(
        &mut self,
        cmd: &str,
        params: &Value,
        label: &str,
        token: Option<String>,
    ) -> Result<Value, String> {
        self.dispatch = Dispatch::NotSent;
        self.seq = self.seq.wrapping_add(1);
        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_millis()
            + self.timeout.as_millis();
        let mut request = json!({"cmd":cmd,"params":params,"id":self.seq,"expires":expires as u64});
        if let Some(t) = token {
            request["token"] = json!(t);
        }
        let mut bytes = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        if bytes.len() > 16 * 1024 * 1024 {
            return Err("Request exceeds the 16 MiB SU MCP Bridge limit".into());
        }
        let timeout = self.timeout.min(Duration::from_secs(5));
        let addrs = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|e| format!("SketchUp host: {e}"))?;
        let mut socket=addrs.filter_map(|a|TcpStream::connect_timeout(&a,timeout).ok()).next().ok_or_else(||format!("Cannot connect to SketchUp at {}:{}. Check Extensions > SU MCP Bridge > Status. If missing, run install_sketchup_bridge and restart SketchUp.",self.host,self.port))?;
        socket
            .set_read_timeout(Some(self.timeout))
            .map_err(|e| e.to_string())?;
        socket
            .set_write_timeout(Some(self.timeout))
            .map_err(|e| e.to_string())?;
        let failure = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => format!(
                "SketchUp did not respond within {}s (command '{label}').{}",
                self.timeout.as_secs_f64(),
                hint(label)
            ),
            _ => format!("SketchUp connection error ({e}).{}", hint(label)),
        };
        // A partial write or lost response cannot rule out execution.
        self.dispatch = Dispatch::Unconfirmed;
        socket.write_all(&bytes).map_err(failure)?;
        let mut line = Vec::new();
        BufReader::new(socket)
            .take(MAX_RESPONSE + 1)
            .read_until(b'\n', &mut line)
            .map_err(failure)?;
        if line.is_empty() {
            return Err(format!(
                "SketchUp closed the connection without replying.{}",
                hint(label)
            ));
        }
        if line.len() as u64 > MAX_RESPONSE {
            return Err(format!(
                "Response from SketchUp is too large (> 64 MB).{}",
                hint(label)
            ));
        }
        let reply: Value = serde_json::from_slice(&line)
            .map_err(|e| format!("Invalid JSON response from SketchUp: {e}.{}", hint(label)))?;
        if reply["id"] != self.seq {
            return Err(format!("SketchUp response ID mismatch.{}", hint(label)));
        }
        if denied(&reply) {
            self.dispatch = Dispatch::NotSent;
        } else if (reply["ok"] == true
            && reply.get("result").is_some()
            && reply.get("error").is_none())
            || (reply["ok"] == false
                && reply["error"].as_str().is_some_and(|e| !e.is_empty())
                && reply.get("result").is_none())
        {
            self.dispatch = Dispatch::Replied;
        }
        Ok(reply)
    }
}
fn denied(reply: &Value) -> bool {
    reply["ok"] == false && reply["code"] == "BAD_TOKEN"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    #[test]
    fn fresh_connections_and_lost_receipt_no_replay() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut bridge = Bridge::new();
        bridge.host = "127.0.0.1".into();
        bridge.port = listener.local_addr().unwrap().port();
        bridge.token = None;
        let peer = std::thread::spawn(move || {
            for name in ["undo", "ping", "model_info"] {
                let (mut sock, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&sock).read_line(&mut line).unwrap();
                let q: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(q["cmd"], name);
                assert!(q["expires"].as_u64().unwrap() > 0);
                assert_eq!(q["params"], json!({}));
                if name != "undo" {
                    let id = if name == "ping" {
                        q["id"].clone()
                    } else {
                        json!(-1)
                    };
                    writeln!(
                        sock,
                        "{}",
                        json!({"id":id,"ok":true,"result":{"alive":true}})
                    )
                    .unwrap();
                }
            }
        });
        let failure = bridge.call("undo", json!({})).unwrap_err();
        assert!(failure.contains("MAY HAVE ALREADY RUN"));
        assert_eq!(
            bridge.call("ping", json!({"empty":null})).unwrap()["alive"],
            true
        );
        assert!(bridge
            .call("model_info", json!({}))
            .unwrap_err()
            .contains("ID mismatch"));
        peer.join().unwrap();
    }
}
