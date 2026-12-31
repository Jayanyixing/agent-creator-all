//! Lazy persistent warm Python `ezdxf` worker subprocess for `drawing_run`.
//!
//! Never spawned until the first `drawing_run` call (so `drawing_summary`,
//! `drawing_preview`, `autocad_*`, and `autocad_live_*` run with ZERO Python overhead).
//! Runs in its own POSIX session (`setsid`) so runaway user snippets are cleanly
//! terminated via `killpg` on timeout and the worker respawns cleanly on the next call.
//! Helpers that detach from the worker's process group are outside this guarantee.

#[path = "../../pipe_io.rs"]
mod pipe_io;

#[cfg(unix)]
use rustix::event::{poll, PollFd, PollFlags};
use std::env;
use std::io::{BufRead, BufReader};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::dxf::summary::invalidate_cache;
use crate::win_fs;

#[cfg(windows)]
struct WorkerJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for WorkerJob {}

#[cfg(windows)]
impl WorkerJob {
    fn assign_child(child: &Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                CloseHandle(job);
                return None;
            }
            if AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self(job))
        }
    }

    fn terminate(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        if !self.0.is_null() {
            unsafe {
                TerminateJobObject(self.0, 1);
                CloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
impl Drop for WorkerJob {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

// Stderr is an arbitrary byte stream. Drain it even without newlines and
// decode only the bounded diagnostic tail if the child exits unexpectedly.
#[derive(Default)]
struct LogTail {
    bytes: Vec<u8>,
    #[cfg(unix)]
    skip: usize,
}

struct WorkerLog {
    #[cfg(unix)]
    pipe: ChildStderr,
    tail: Mutex<LogTail>,
}

impl WorkerLog {
    fn reset(&self) {
        // The previous result can arrive before the reader has drained its
        // last log bytes. Count those under the same lock as the read.
        let mut tail = self.tail.lock().unwrap();
        tail.bytes.clear();
        #[cfg(unix)]
        {
            tail.skip = rustix::io::ioctl_fionread(&self.pipe).unwrap_or(0) as usize;
        }
    }

    #[cfg(unix)]
    fn drain(&self) {
        let mut chunk = [0u8; 8192];
        let mut fds = [PollFd::new(&self.pipe, PollFlags::IN)];
        loop {
            match poll(&mut fds, None) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => break,
            }
            let mut tail = self.tail.lock().unwrap();
            let n = match rustix::io::read(&self.pipe, &mut chunk[..]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => break,
            };
            let start = tail.skip.min(n);
            tail.skip -= start;
            tail.bytes.extend_from_slice(&chunk[start..n]);
            let cut = tail.bytes.len().saturating_sub(2000);
            tail.bytes.drain(..cut);
        }
    }

    #[cfg(windows)]
    fn drain_pipe(&self, mut pipe: ChildStderr) {
        use std::io::Read;
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let mut tail = self.tail.lock().unwrap();
                    tail.bytes.extend_from_slice(&chunk[..n]);
                    let cut = tail.bytes.len().saturating_sub(2000);
                    tail.bytes.drain(..cut);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }
}

struct WorkerProcess {
    child: Child,
    pid: i32,
    #[cfg(windows)]
    job: Option<WorkerJob>,
    stdin: ChildStdin,
    rx: Receiver<Result<String, String>>,
    stderr_rx: Receiver<()>,
    log: Arc<WorkerLog>,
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
        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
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
        #[cfg(windows)]
        let job = WorkerJob::assign_child(&child);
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
        #[cfg(unix)]
        let log = {
            let log = Arc::new(WorkerLog {
                pipe: stderr,
                tail: Mutex::default(),
            });
            let reader = Arc::clone(&log);
            thread::spawn(move || {
                reader.drain();
                let _ = err_tx.send(());
            });
            log
        };
        #[cfg(windows)]
        let log = {
            let log = Arc::new(WorkerLog {
                tail: Mutex::default(),
            });
            let reader = Arc::clone(&log);
            thread::spawn(move || {
                reader.drain_pipe(stderr);
                let _ = err_tx.send(());
            });
            log
        };

        Ok(Self {
            child,
            pid,
            #[cfg(windows)]
            job,
            stdin,
            rx,
            stderr_rx,
            log,
        })
    }

    fn kill_group(&mut self) {
        // The unreaped session leader pins its PID. Kill the entire group
        // before waiting, even if a helper ignores TERM or outlives the leader.
        let pid = std::mem::take(&mut self.pid);
        if pid <= 1 {
            return;
        }
        #[cfg(unix)]
        {
            if pid == unsafe { libc::getpgrp() } || unsafe { libc::killpg(pid, libc::SIGKILL) } != 0
            {
                let _ = self.child.kill();
            }
        }
        #[cfg(windows)]
        {
            if let Some(ref mut job) = self.job {
                job.terminate();
            }
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }

    fn collect_stderr_tail(&self) -> String {
        let _ = self.stderr_rx.recv_timeout(Duration::from_millis(150));
        String::from_utf8_lossy(&self.log.tail.lock().unwrap().bytes)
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

#[cfg(windows)]
fn is_usable_windows_python(p: &Path) -> bool {
    let lower = p.to_string_lossy().to_ascii_lowercase();
    if lower.contains(r"\microsoft\windowsapps\") {
        return false;
    }
    std::fs::metadata(p)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
}

/// Resolve Python interpreter for `drawing_run` in priority order:
/// 1. `CAD_DRAWING_PYTHON`
/// 2. Sibling `../../mcp/autocad/.venv/{Scripts/python.exe,bin/python}`
/// 3. User venv (`~/.local/share/autocad-mcp/.venv/...` or `%LOCALAPPDATA%/autocad-mcp/.venv/...`)
/// 4. `python.exe` / `python3` in `PATH` (skipping WindowsApps Store stubs) or standard Python install dirs
pub fn resolve_python() -> Result<PathBuf, String> {
    if let Ok(explicit) = env::var("CAD_DRAWING_PYTHON") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() && !win_fs::is_dir_like_path(trimmed) {
            let p = win_fs::expand_home(trimmed);
            if win_fs::is_executable_file(&p) {
                return Ok(p);
            }
            eprintln!("CAD_DRAWING_PYTHON unavailable, checking the installed skill environment");
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    let venv_rel_paths: &[&str] = if cfg!(windows) {
        &[".venv/Scripts/python.exe", ".venv/bin/python"]
    } else {
        &[".venv/bin/python"]
    };

    if let Ok(worker) = resolve_drawings_py() {
        if let Some(parent) = worker.parent() {
            for rel in venv_rel_paths {
                candidates.push(parent.join(rel));
            }
        }
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            for up in [
                "../../mcp/autocad",
                "../../../mcp/autocad",
                "../../../../mcp/autocad",
            ] {
                for rel in venv_rel_paths {
                    candidates.push(dir.join(up).join(rel));
                }
            }
        }
    }
    for rel in venv_rel_paths {
        candidates.push(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../mcp/autocad")
                .join(rel),
        );
    }

    if let Some(home) = win_fs::home_dir() {
        for rel in venv_rel_paths {
            candidates.push(home.join(".local/share/autocad-mcp").join(rel));
        }
    }
    #[cfg(windows)]
    if let Ok(local_app) = env::var("LOCALAPPDATA") {
        if !local_app.is_empty() {
            for rel in venv_rel_paths {
                candidates.push(PathBuf::from(&local_app).join("autocad-mcp").join(rel));
            }
        }
    }

    for cand in candidates {
        if win_fs::is_executable_file(&cand) {
            return Ok(cand);
        }
    }

    #[cfg(windows)]
    {
        // Search PATH for real python.exe / python3.exe (skip Microsoft Store WindowsApps aliases)
        if let Ok(path_var) = env::var("PATH") {
            for dir in env::split_paths(&path_var) {
                for name in ["python.exe", "python3.exe"] {
                    let p = dir.join(name);
                    if is_usable_windows_python(&p) {
                        return Ok(p);
                    }
                }
            }
        }
        // Standard Windows Python installation directories (newest version first)
        let mut std_pythons: Vec<PathBuf> = Vec::new();
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Ok(local_app) = env::var("LOCALAPPDATA") {
            if !local_app.is_empty() {
                roots.push(PathBuf::from(local_app).join("Programs").join("Python"));
            }
        }
        for key in ["ProgramFiles", "ProgramW6432"] {
            if let Ok(val) = env::var(key) {
                if !val.is_empty() {
                    roots.push(PathBuf::from(val));
                }
            }
        }
        roots.push(PathBuf::from(r"C:\"));
        for root in roots {
            if let Ok(rd) = std::fs::read_dir(&root) {
                for entry in rd.flatten() {
                    let fname = entry.file_name().to_string_lossy().into_owned();
                    if fname.to_ascii_lowercase().starts_with("python3") {
                        let exe = entry.path().join("python.exe");
                        if is_usable_windows_python(&exe) {
                            std_pythons.push(exe);
                        }
                    }
                }
            }
        }
        std_pythons.sort();
        std_pythons.reverse();
        if let Some(best) = std_pythons.into_iter().next() {
            return Ok(best);
        }
        // Fallback to Windows py launcher
        if let Ok(path_var) = env::var("PATH") {
            for dir in env::split_paths(&path_var) {
                let p = dir.join("py.exe");
                if is_usable_windows_python(&p) {
                    return Ok(p);
                }
            }
        }
        let sys_py =
            PathBuf::from(env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()))
                .join("py.exe");
        if is_usable_windows_python(&sys_py) {
            return Ok(sys_py);
        }
    }

    #[cfg(not(windows))]
    {
        // Fallback to python3 on PATH
        if let Ok(path_var) = env::var("PATH") {
            for dir in env::split_paths(&path_var) {
                let p = dir.join("python3");
                if win_fs::is_executable_file(&p) {
                    return Ok(p);
                }
            }
        }
        let usr = PathBuf::from("/usr/bin/python3");
        if win_fs::is_executable_file(&usr) {
            return Ok(usr);
        }
    }
    Err("Could not locate a Python interpreter with ezdxf (set CAD_DRAWING_PYTHON).".to_string())
}

/// Locate `drawings.py` for the lazy `--worker` process.
pub fn resolve_drawings_py() -> Result<PathBuf, String> {
    if let Ok(explicit) = env::var("CAD_DRAWINGS_PY") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = win_fs::expand_home(trimmed);
            if p.is_file() {
                return Ok(p);
            }
            return Err(format!("CAD_DRAWINGS_PY={trimmed} is not an existing file"));
        }
    }

    const WORKERS: &[&str] = &[
        "skills/agent-creator-win/mcp/autocad/drawings.py",
        "skills/agent-creator-mac/mcp/autocad/drawings.py",
    ];
    let mut candidates: Vec<PathBuf> = Vec::new();
    for key in ["CODEX_HOME", "HERMES_HOME"] {
        if let Some(root) = env::var_os(key).filter(|v| !v.is_empty()) {
            for w in WORKERS {
                candidates.push(PathBuf::from(&root).join(w));
            }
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
    if let Some(h) = win_fs::home_dir() {
        for root in [".gemini/config", ".gemini", ".codex", ".claude", ".hermes"] {
            for w in WORKERS {
                candidates.push(h.join(root).join(w));
            }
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
        Some(w) => {
            let exited = matches!(w.child.try_wait(), Ok(Some(_)));
            if exited {
                w.pid = 0; // Already reaped: never signal a recycled group ID.
            }
            exited
        }
    };
    if need_spawn {
        *guard = None;
        match WorkerProcess::spawn() {
            Ok(w) => *guard = Some(w),
            Err(e) => return json!({ "ok": false, "error": e }),
        }
    }

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let w = guard.as_mut().unwrap();
    if !need_spawn {
        w.log.reset();
    }
    if let Err(e) = pipe_io::write_line(&mut w.stdin, &payload, deadline, None) {
        *guard = None;
        return json!({"ok":false,"error":format!("Drawing worker write failed ({e}); verify output before retrying")});
    }
    let recv_res =
        w.rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));

    match recv_res {
        Ok(Ok(resp_line)) => match serde_json::from_str::<Value>(resp_line.trim()) {
            Ok(val) if val.is_object() => {
                if let Some(saved_path) = val.get("saved").and_then(|v| v.as_str()) {
                    invalidate_cache(Path::new(saved_path));
                }
                if !save_as.is_empty() {
                    invalidate_cache(Path::new(save_as));
                }
                val
            }
            Ok(_) => {
                *guard = None;
                json!({ "ok": false, "error": "Malformed worker reply: expected JSON object" })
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
            *guard = None;
            json!({
                "ok": false,
                "error": format!("drawing_run timed out after {timeout_secs}s. Check output before retrying. Detached processes may continue.")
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
