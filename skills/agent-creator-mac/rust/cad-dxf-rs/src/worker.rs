//! Lazy persistent warm Python `ezdxf` worker subprocess for `drawing_run`.
//!
//! Never spawned until the first `drawing_run` call (so `drawing_summary`,
//! `drawing_preview`, `autocad_*`, and `autocad_live_*` run with ZERO Python overhead).
//! Runs in its own POSIX session (`setsid`) so runaway user snippets are cleanly
//! terminated via `killpg` on timeout and the worker respawns cleanly on the next call.

use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use crate::dxf::summary::invalidate_cache;

struct WorkerProcess {
    child: Child,
    pid: i32,
    stdin: ChildStdin,
    rx: Receiver<Result<String, String>>,
    stderr_rx: Receiver<String>,
}

impl WorkerProcess {
    fn spawn() -> Result<Self, String> {
        let drawings_py = resolve_drawings_py()?;
        let python = resolve_python()?;

        let mut cmd = Command::new(&python);
        cmd.arg(&drawings_py)
            .arg("--worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // Put worker in its own process group/session so killpg reaps all subprocesses cleanly
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "Failed to spawn Python drawing worker ({} {}): {e}",
                python.display(),
                drawings_py.display()
            )
        })?;
        let pid = child.id() as i32;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Failed to acquire worker stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to acquire worker stdout".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "Failed to acquire worker stderr".to_string())?;

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(Err("drawing worker closed stdout".to_string()));
                        break;
                    }
                    Ok(_) => {
                        if tx.send(Ok(line.clone())).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("drawing worker read error: {e}")));
                        break;
                    }
                }
            }
        });

        let (err_tx, stderr_rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut buf = String::new();
            let mut line = String::new();
            while let Ok(n) = reader.read_line(&mut line) {
                if n == 0 {
                    break;
                }
                buf.push_str(&line);
                if buf.len() > 4000 {
                    let cut = buf.len() - 2000;
                    buf = buf.split_off(cut);
                }
                line.clear();
            }
            let _ = err_tx.send(buf);
        });

        Ok(Self {
            child,
            pid,
            stdin,
            rx,
            stderr_rx,
        })
    }

    fn kill_group(&mut self) {
        if self.pid > 0 {
            unsafe {
                libc::killpg(self.pid, libc::SIGTERM);
            }
            // Brief grace then SIGKILL
            for _ in 0..10 {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            unsafe {
                libc::killpg(self.pid, libc::SIGKILL);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn collect_stderr_tail(&self) -> String {
        self.stderr_rx
            .recv_timeout(Duration::from_millis(150))
            .unwrap_or_default()
            .trim()
            .to_string()
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.kill_group();
    }
}

fn worker_slot() -> &'static Mutex<Option<WorkerProcess>> {
    static WORKER: OnceLock<Mutex<Option<WorkerProcess>>> = OnceLock::new();
    WORKER.get_or_init(|| Mutex::new(None))
}

/// Resolve Python interpreter for `drawing_run` in priority order:
/// 1. `CAD_DRAWING_PYTHON`
/// 2. Sibling `../../mcp/autocad/.venv/bin/python`
/// 3. `~/.local/share/autocad-mcp/.venv/bin/python`
/// 4. `python3` in `PATH`
pub fn resolve_python() -> Result<PathBuf, String> {
    if let Ok(explicit) = env::var("CAD_DRAWING_PYTHON") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Ok(p);
            }
            eprintln!("CAD_DRAWING_PYTHON unavailable, checking the installed skill environment");
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(worker) = resolve_drawings_py() {
        if let Some(parent) = worker.parent() {
            candidates.push(parent.join(".venv/bin/python"));
        }
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            for up in [
                "../../mcp/autocad/.venv/bin/python",
                "../../../mcp/autocad/.venv/bin/python",
                "../../../../mcp/autocad/.venv/bin/python",
            ] {
                candidates.push(dir.join(up));
            }
        }
    }
    candidates
        .push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mcp/autocad/.venv/bin/python"));

    if let Ok(home) = env::var("HOME") {
        candidates.push(PathBuf::from(&home).join(".local/share/autocad-mcp/.venv/bin/python"));
    }

    for cand in candidates {
        if cand.is_file() {
            return Ok(cand);
        }
    }

    // Fallback to python3 on PATH
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let p = dir.join("python3");
            if p.is_file() {
                return Ok(p);
            }
        }
    }
    let usr = PathBuf::from("/usr/bin/python3");
    if usr.is_file() {
        return Ok(usr);
    }
    Err("Could not locate a Python interpreter with ezdxf (set CAD_DRAWING_PYTHON).".to_string())
}

/// Locate `drawings.py` for the lazy `--worker` process.
pub fn resolve_drawings_py() -> Result<PathBuf, String> {
    if let Ok(explicit) = env::var("CAD_DRAWINGS_PY") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Ok(p);
            }
            return Err(format!("CAD_DRAWINGS_PY={trimmed} is not an existing file"));
        }
    }

    const WORKER: &str = "skills/agent-creator-mac/mcp/autocad/drawings.py";
    let mut candidates: Vec<PathBuf> = Vec::new();
    for key in ["CODEX_HOME", "HERMES_HOME"] {
        if let Some(root) = env::var_os(key).filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(root).join(WORKER));
        }
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            for up in [
                "../mcp/autocad/drawings.py",
                "../../mcp/autocad/drawings.py",
                "../../../mcp/autocad/drawings.py",
                "../../../../mcp/autocad/drawings.py",
            ] {
                candidates.push(dir.join(up));
            }
        }
    }
    if let Ok(home) = env::var("HOME") {
        let h = PathBuf::from(home);
        for root in [".gemini/config", ".gemini", ".codex", ".hermes"] {
            candidates.push(h.join(root).join(WORKER));
        }
        candidates.push(h.join(".local/share/autocad-mcp/drawings.py"));
    }
    // An installed binary may still have a build-time path to an older checkout.
    candidates
        .push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mcp/autocad/drawings.py"));

    for cand in candidates {
        if cand.is_file() {
            return Ok(cand);
        }
    }
    Err("Could not locate drawings.py for drawing_run worker (set CAD_DRAWINGS_PY).".to_string())
}

/// Execute arbitrary Python + `ezdxf` snippet inside the isolated warm worker.
pub fn drawing_run(
    code: &str,
    path: &str,
    save_as: &str,
    dxfversion: &str,
    timeout_secs: u64,
) -> Value {
    let payload = json!({
        "op": "run",
        "kwargs": {
            "code": code,
            "path": path,
            "save_as": save_as,
            "dxfversion": dxfversion,
        }
    });
    call_worker(payload, save_as, timeout_secs)
}

pub fn retarget(path: &Path, save_as: &Path, version: &str, verify: bool, timeout: u64) -> Value {
    let dst = save_as.to_string_lossy();
    call_worker(
        json!({"op":"retarget","kwargs":{"path":path.to_string_lossy(),"save_as":dst,"version":version,"verify":verify}}),
        &dst,
        timeout,
    )
}

fn call_worker(payload: Value, save_as: &str, timeout_secs: u64) -> Value {
    if !(1..=crate::accore::MAX_TIMEOUT).contains(&timeout_secs) {
        return json!({"ok":false,"error":"Invalid worker timeout"});
    }
    let mut guard = match worker_slot().lock() {
        Ok(g) => g,
        Err(e) => return json!({ "ok": false, "error": format!("worker lock poisoned: {e}") }),
    };

    // Ensure worker is alive
    let need_spawn = match guard.as_mut() {
        None => true,
        Some(w) => matches!(w.child.try_wait(), Ok(Some(_))),
    };
    if need_spawn {
        *guard = None;
        match WorkerProcess::spawn() {
            Ok(w) => *guard = Some(w),
            Err(e) => return json!({ "ok": false, "error": e }),
        }
    }

    let line = format!("{payload}\n");

    let w = guard.as_mut().unwrap();
    if let Err(e) = w
        .stdin
        .write_all(line.as_bytes())
        .and_then(|()| w.stdin.flush())
    {
        *guard = None;
        return json!({"ok":false,"error":format!("Drawing worker write failed ({e}); verify output before retrying")});
    }
    let dur = Duration::from_secs(timeout_secs.max(1));
    let recv_res = {
        let w = guard.as_ref().unwrap();
        w.rx.recv_timeout(dur)
    };

    match recv_res {
        Ok(Ok(resp_line)) => match serde_json::from_str::<Value>(resp_line.trim()) {
            Ok(val) => {
                if let Some(saved_path) = val.get("saved").and_then(|v| v.as_str()) {
                    invalidate_cache(Path::new(saved_path));
                }
                if !save_as.is_empty() {
                    invalidate_cache(Path::new(save_as));
                }
                val
            }
            Err(e) => {
                *guard = None;
                json!({ "ok": false, "error": format!("Malformed JSON from drawing worker: {e}") })
            }
        },
        Ok(Err(e)) => {
            let err_tail = guard
                .as_ref()
                .map(|w| w.collect_stderr_tail())
                .unwrap_or_default();
            *guard = None;
            let detail = if err_tail.is_empty() { e } else { err_tail };
            json!({
                "ok": false,
                "error": format!("drawing worker exited unexpectedly: {detail}")
            })
        }
        Err(RecvTimeoutError::Timeout) => {
            *guard = None; // Drop invokes kill_group() (SIGTERM -> SIGKILL via killpg)
            json!({
                "ok": false,
                "error": format!("drawing_run timed out after {timeout_secs}s (worker terminated safely)")
            })
        }
        Err(RecvTimeoutError::Disconnected) => {
            let err_tail = guard
                .as_ref()
                .map(|w| w.collect_stderr_tail())
                .unwrap_or_default();
            *guard = None;
            json!({
                "ok": false,
                "error": format!("drawing worker exited unexpectedly: {err_tail}")
            })
        }
    }
}

/// Shut down any running warm worker cleanly (called on server exit).
pub fn shutdown_worker() {
    if let Ok(mut guard) = worker_slot().lock() {
        *guard = None;
    }
}
