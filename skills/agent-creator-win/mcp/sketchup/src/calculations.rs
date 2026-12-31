//! Keep the MIT-licensed 1.10.0 quantity, furniture and projection algorithms
//! together. Only fixed bundled source is evaluated. Rust retains all I/O,
//! including the TCP command sequence, file validation and PNG encoding.
use crate::{bridge::Bridge, native::text};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const PROGRAM: &str = concat!(
    include_str!("../native_data/tags.js"),
    "\n",
    include_str!("../native_data/layout.js"),
    "\n",
    include_str!("../native_data/quantities.js"),
    "\n",
    include_str!("../native_data/symbols.js"),
    "\n",
    include_str!("../native_data/checks.js"),
    "\n",
    include_str!("../native_data/operations.js"),
    "\n",
    include_str!("../native_data/driver.js")
);

mod javascript {
    #[cfg(target_os = "macos")]
    mod imp {
        use serde_json::Value;
        use std::{
            ffi::{c_char, c_void, CString},
            ptr::null_mut,
            sync::atomic::{AtomicBool, Ordering},
        };
        pub(super) type Ref = *mut c_void;
        #[link(name = "JavaScriptCore", kind = "framework")]
        unsafe extern "C" {
            fn JSGlobalContextCreate(class: Ref) -> Ref;
            fn JSGlobalContextRelease(ctx: Ref);
            fn JSContextGetGroup(ctx: Ref) -> Ref;
            fn JSContextGroupSetExecutionTimeLimit(
                group: Ref,
                seconds: f64,
                callback: unsafe extern "C" fn(Ref, Ref) -> bool,
                data: Ref,
            );
            fn JSContextGroupClearExecutionTimeLimit(group: Ref);
            fn JSContextGetGlobalObject(ctx: Ref) -> Ref;
            fn JSStringCreateWithUTF8CString(s: *const c_char) -> Ref;
            fn JSStringRelease(s: Ref);
            fn JSStringGetMaximumUTF8CStringSize(s: Ref) -> usize;
            fn JSStringGetUTF8CString(s: Ref, buf: *mut c_char, size: usize) -> usize;
            fn JSValueToStringCopy(ctx: Ref, value: Ref, exc: *mut Ref) -> Ref;
            fn JSObjectSetProperty(
                ctx: Ref,
                obj: Ref,
                name: Ref,
                value: Ref,
                attributes: u32,
                exc: *mut Ref,
            );
            fn JSValueMakeFromJSONString(ctx: Ref, source: Ref) -> Ref;
            fn JSEvaluateScript(
                ctx: Ref,
                source: Ref,
                this: Ref,
                url: Ref,
                line: i32,
                exc: *mut Ref,
            ) -> Ref;
            fn JSObjectGetTypedArrayByteLength(ctx: Ref, obj: Ref, exc: *mut Ref) -> usize;
            fn JSObjectGetTypedArrayBytesPtr(ctx: Ref, obj: Ref, exc: *mut Ref) -> *mut u8;
        }
        unsafe extern "C" fn terminate(_: Ref, data: Ref) -> bool {
            // The flag lives until the time limit is removed after evaluation.
            unsafe { &*data.cast::<AtomicBool>() }.store(true, Ordering::Relaxed);
            true
        }
        struct JsString(Ref);
        impl JsString {
            fn new(s: &str) -> Result<Self, String> {
                let s = CString::new(s).map_err(|e| e.to_string())?;
                let p = unsafe { JSStringCreateWithUTF8CString(s.as_ptr()) };
                if p.is_null() {
                    return Err("Cannot allocate JavaScriptCore string".into());
                }
                Ok(Self(p))
            }
        }
        impl Drop for JsString {
            fn drop(&mut self) {
                unsafe { JSStringRelease(self.0) }
            }
        }
        pub(crate) struct Context(Ref);
        impl Drop for Context {
            fn drop(&mut self) {
                unsafe { JSGlobalContextRelease(self.0) }
            }
        }
        impl Context {
            pub(crate) fn new() -> Result<Self, String> {
                // One private, single-threaded context per MCP connection. No host bindings.
                let ptr = unsafe { JSGlobalContextCreate(null_mut()) };
                if ptr.is_null() {
                    return Err("Cannot initialize JavaScriptCore".into());
                }
                let ctx = Self(ptr);
                ctx.eval(super::super::PROGRAM)?;
                Ok(ctx)
            }
            pub(super) fn string(&self, value: Ref) -> String {
                if value.is_null() {
                    return "JavaScriptCore evaluation failed".to_string();
                }
                // The returned string is owned until JsString::drop.
                unsafe {
                    let raw = JSValueToStringCopy(self.0, value, null_mut());
                    if raw.is_null() {
                        return "JavaScriptCore string conversion failed".to_string();
                    }
                    let s = JsString(raw);
                    let mut buf = vec![0; JSStringGetMaximumUTF8CStringSize(s.0)];
                    let len = JSStringGetUTF8CString(s.0, buf.as_mut_ptr().cast(), buf.len());
                    buf.truncate(len.saturating_sub(1));
                    String::from_utf8_lossy(&buf).into_owned()
                }
            }
            pub(super) fn eval(&self, script: &'static str) -> Result<Ref, String> {
                // One budget per evaluation. Waiting on a SketchUp reply never
                // consumes it, and clients can allow longer for large projections.
                let seconds = crate::bridge::setting("SKETCHUP_MCP_TIMEOUT")
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|s| s.is_finite())
                    .unwrap_or(30.)
                    .clamp(1., 3600.);
                self.eval_limited(script, seconds)
            }
            pub(super) fn eval_limited(
                &self,
                script: &'static str,
                seconds: f64,
            ) -> Result<Ref, String> {
                let source = JsString::new(script)?;
                let mut exc = null_mut();
                let timed_out = AtomicBool::new(false);
                let value = unsafe {
                    let group = JSContextGetGroup(self.0);
                    JSContextGroupSetExecutionTimeLimit(
                        group,
                        seconds,
                        terminate,
                        std::ptr::from_ref(&timed_out).cast_mut().cast(),
                    );
                    let result =
                        JSEvaluateScript(self.0, source.0, null_mut(), null_mut(), 1, &mut exc);
                    JSContextGroupClearExecutionTimeLimit(group);
                    result
                };
                // An interrupted Promise continuation can still return a value
                // without a synchronous exception. Desktop discards this context.
                if timed_out.load(Ordering::Relaxed) {
                    return Err(format!(
                        "JavaScriptCore calculation timed out after {seconds}s"
                    ));
                }
                if !exc.is_null() || value.is_null() {
                    return Err(self.string(exc));
                }
                Ok(value)
            }
            pub(crate) fn step(&self, input: &Value, start: bool) -> Result<Value, String> {
                let key = JsString::new("incoming")?;
                let source = JsString::new(&input.to_string())?;
                let mut exc = null_mut();
                // Passing data via JSON, rather than source code, keeps names and Ruby opaque.
                unsafe {
                    let x = JSValueMakeFromJSONString(self.0, source.0);
                    if x.is_null() {
                        return Err("Invalid calculation data".into());
                    }
                    JSObjectSetProperty(
                        self.0,
                        JSContextGetGlobalObject(self.0),
                        key.0,
                        x,
                        0,
                        &mut exc,
                    );
                }
                if !exc.is_null() {
                    return Err(self.string(exc));
                }
                self.eval(if start {
                    "start(incoming); incoming=null;"
                } else {
                    "advance(incoming); incoming=null;"
                })?;
                let state = self.eval("JSON.stringify(nextStep)")?;
                let step: Value =
                    serde_json::from_str(&self.string(state)).map_err(|e| e.to_string())?;
                if let Some(error) = step["error"].as_str() {
                    return Err(error.into());
                }
                Ok(step)
            }
            pub(crate) fn pixels(&self, len: usize) -> Result<Vec<u8>, String> {
                let p = self.eval("previewImage.pixels")?;
                let mut exc = null_mut();
                // The typed array is rooted in previewImage. Copy before making
                // any further JavaScriptCore calls that could move the buffer.
                unsafe {
                    let actual = JSObjectGetTypedArrayByteLength(self.0, p, &mut exc);
                    if !exc.is_null() || actual != len || len == 0 {
                        return Err("Invalid preview size".into());
                    }
                    let ptr = JSObjectGetTypedArrayBytesPtr(self.0, p, &mut exc);
                    if ptr.is_null() || !exc.is_null() {
                        return Err("Invalid preview data".into());
                    }
                    Ok(std::slice::from_raw_parts(ptr, len).to_vec())
                }
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    mod imp {
        use base64::Engine;
        use serde_json::{json, Value};
        use std::{
            io::{BufRead, BufReader},
            path::PathBuf,
            process::{Child, ChildStdin, Command, Stdio},
            sync::{
                mpsc::{self, Receiver, RecvTimeoutError},
                Mutex,
            },
            thread,
            time::{Duration, Instant},
        };

        const NODE_WORKER_SCRIPT: &str = r#"
const vm = require('vm');
const readline = require('readline');
const ctx = vm.createContext(Object.create(null), { microtaskMode: 'afterEvaluate' });
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(obj) {
  process.stdout.write(JSON.stringify(obj) + '\n');
}
function isTimeout(e) {
  return Boolean(e && (e.code === 'ERR_SCRIPT_EXECUTION_TIMEOUT' || /timed out/i.test(String(e.message || e))));
}
rl.on('line', (line) => {
  if (!line) return;
  let req;
  try {
    req = JSON.parse(line);
  } catch (e) {
    send({ ok: false, error: 'Invalid request JSON: ' + String(e && e.message || e) });
    return;
  }
  const timeout = Math.max(1, Math.ceil(Number(req.timeout_ms) || 30000));
  try {
    if (req.op === 'init') {
      vm.runInContext(req.program, ctx, { timeout });
      send({ ok: true });
    } else if (req.op === 'eval') {
      const val = vm.runInContext(req.script, ctx, { timeout });
      send({ ok: true, value: String(val) });
    } else if (req.op === 'step') {
      ctx.__incoming_json = JSON.stringify(req.input);
      // Run start/advance in its own vm.runInContext so microtaskMode:'afterEvaluate'
      // drains async Promises and populates nextStep BEFORE we read JSON.stringify(nextStep).
      const runCode = req.start
        ? 'var incoming = JSON.parse(__incoming_json); __incoming_json = null; start(incoming); incoming = null;'
        : 'var incoming = JSON.parse(__incoming_json); __incoming_json = null; advance(incoming); incoming = null;';
      vm.runInContext(runCode, ctx, { timeout });
      const stepJson = vm.runInContext('JSON.stringify(nextStep)', ctx, { timeout });
      if (typeof stepJson !== 'string') {
        send({ ok: false, error: 'Invalid calculation step output' });
      } else {
        send({ ok: true, step_json: stepJson });
      }
    } else if (req.op === 'pixels') {
      const p = vm.runInContext('previewImage && previewImage.pixels', ctx, { timeout });
      const want = Number(req.len) || 0;
      if (!p || !ArrayBuffer.isView(p) || p.byteLength !== want || want === 0) {
        send({ ok: false, error: 'Invalid preview size' });
      } else {
        const buf = Buffer.from(p.buffer, p.byteOffset, p.byteLength);
        send({ ok: true, b64: buf.toString('base64') });
      }
    } else {
      send({ ok: false, error: 'Unknown op: ' + String(req.op) });
    }
  } catch (e) {
    if (isTimeout(e)) {
      send({ ok: false, timed_out: true, error: String(e && e.message || e) });
    } else {
      send({ ok: false, error: String(e && e.message || e) });
    }
  }
});
"#;

        #[cfg(windows)]
        struct JobGuard(windows_sys::Win32::Foundation::HANDLE);

        #[cfg(windows)]
        unsafe impl Send for JobGuard {}

        #[cfg(windows)]
        impl JobGuard {
            fn attach(child: &Child) -> Option<Self> {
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
                    let ok_set = SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    );
                    if ok_set == 0 {
                        CloseHandle(job);
                        return None;
                    }
                    let ok_assign = AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE);
                    if ok_assign == 0 {
                        CloseHandle(job);
                        return None;
                    }
                    Some(Self(job))
                }
            }
        }

        #[cfg(windows)]
        impl Drop for JobGuard {
            fn drop(&mut self) {
                use windows_sys::Win32::Foundation::CloseHandle;
                use windows_sys::Win32::System::JobObjects::TerminateJobObject;
                if !self.0.is_null() {
                    unsafe {
                        TerminateJobObject(self.0, 1);
                        CloseHandle(self.0);
                    }
                }
            }
        }

        struct WorkerState {
            #[cfg(windows)]
            _job: Option<JobGuard>,
            child: Child,
            stdin: ChildStdin,
            rx: Receiver<Result<String, String>>,
        }

        impl Drop for WorkerState {
            fn drop(&mut self) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }

        fn node_binary() -> PathBuf {
            if let Some(explicit) = crate::bridge::setting("SKETCHUP_JS_NODE") {
                return PathBuf::from(explicit);
            }
            crate::mcp::find_node_binary().unwrap_or_else(|| PathBuf::from("node"))
        }

        fn default_timeout_seconds() -> f64 {
            crate::bridge::setting("SKETCHUP_MCP_TIMEOUT")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|s| s.is_finite())
                .unwrap_or(30.)
                .clamp(1., 3600.)
        }

        pub(crate) struct Context {
            worker: Mutex<Option<WorkerState>>,
        }

        impl Context {
            pub(crate) fn new() -> Result<Self, String> {
                let bin = node_binary();
                let mut cmd = Command::new(&bin);
                cmd.arg("-e")
                    .arg(NODE_WORKER_SCRIPT)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .env_remove("SKETCHUP_MCP_TOKEN");
                let mut child = cmd.spawn().map_err(|e| {
                    format!(
                        "Cannot initialize Node.js calculation worker ({}): {e}. Install Node.js or set SKETCHUP_JS_NODE.",
                        bin.display()
                    )
                })?;

                #[cfg(windows)]
                let job = JobGuard::attach(&child);

                let stdin = child
                    .stdin
                    .take()
                    .ok_or_else(|| "Cannot acquire calculation worker stdin".to_string())?;
                let stdout = child
                    .stdout
                    .take()
                    .ok_or_else(|| "Cannot acquire calculation worker stdout".to_string())?;

                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    let mut reader = BufReader::new(stdout);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) => {
                                let _ = tx.send(Err(
                                    "Node calculation worker exited unexpectedly".into()
                                ));
                                break;
                            }
                            Ok(_) => {
                                if tx.send(Ok(line.clone())).is_err() {
                                    break;
                                }
                            }
                            Err(e) => {
                                let _ = tx
                                    .send(Err(format!("Node calculation worker read error: {e}")));
                                break;
                            }
                        }
                    }
                });

                let ctx = Self {
                    worker: Mutex::new(Some(WorkerState {
                        #[cfg(windows)]
                        _job: job,
                        child,
                        stdin,
                        rx,
                    })),
                };
                let timeout_sec = default_timeout_seconds();
                let init_resp = ctx.rpc(
                    json!({
                        "op": "init",
                        "program": super::super::PROGRAM,
                        "timeout_ms": (timeout_sec * 1000.0).ceil() as u64,
                    }),
                    timeout_sec,
                )?;
                if init_resp["ok"] != true {
                    return Err(init_resp["error"]
                        .as_str()
                        .unwrap_or("Failed to initialize calculation program")
                        .to_string());
                }
                Ok(ctx)
            }

            fn rpc(&self, request: Value, seconds: f64) -> Result<Value, String> {
                let mut guard = self
                    .worker
                    .lock()
                    .map_err(|_| "Calculation worker lock poisoned".to_string())?;
                let Some(worker) = guard.as_mut() else {
                    return Err("Calculation worker was terminated".to_string());
                };
                let budget = Duration::from_secs_f64(seconds.max(0.001));
                let wall_timeout =
                    budget.max(Duration::from_millis(50)) + Duration::from_millis(1000);
                let deadline = Instant::now() + wall_timeout;
                if let Err(e) =
                    crate::mcp::pipe_io::write_line(&mut worker.stdin, &request, deadline, None)
                {
                    *guard = None;
                    return Err(format!("Calculation worker write failed: {e}"));
                }
                let rem = deadline.saturating_duration_since(Instant::now());
                let raw = match worker.rx.recv_timeout(rem) {
                    Ok(Ok(line)) => line,
                    Ok(Err(e)) => {
                        *guard = None;
                        return Err(e);
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        *guard = None;
                        return Err(format!("JavaScript calculation timed out after {seconds}s"));
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        *guard = None;
                        return Err("Node calculation worker disconnected".to_string());
                    }
                };
                let resp: Value = serde_json::from_str(raw.trim()).map_err(|e| {
                    *guard = None;
                    format!("Invalid calculation worker response: {e}")
                })?;
                if resp["timed_out"] == true {
                    *guard = None;
                    return Err(format!("JavaScript calculation timed out after {seconds}s"));
                }
                Ok(resp)
            }

            #[allow(dead_code)]
            pub(super) fn string(&self, value: String) -> String {
                value
            }

            #[allow(dead_code)]
            pub(super) fn eval(&self, script: &'static str) -> Result<String, String> {
                self.eval_limited(script, default_timeout_seconds())
            }

            #[allow(dead_code)]
            pub(super) fn eval_limited(
                &self,
                script: &'static str,
                seconds: f64,
            ) -> Result<String, String> {
                let timeout_ms = (seconds * 1000.0).ceil().max(1.0) as u64;
                let resp = self.rpc(
                    json!({
                        "op": "eval",
                        "script": script,
                        "timeout_ms": timeout_ms,
                    }),
                    seconds,
                )?;
                if resp["ok"] == true {
                    Ok(resp["value"].as_str().unwrap_or_default().to_string())
                } else {
                    Err(resp["error"]
                        .as_str()
                        .unwrap_or("JavaScript evaluation failed")
                        .to_string())
                }
            }

            pub(crate) fn step(&self, input: &Value, start: bool) -> Result<Value, String> {
                let seconds = default_timeout_seconds();
                let timeout_ms = (seconds * 1000.0).ceil().max(1.0) as u64;
                let resp = self.rpc(
                    json!({
                        "op": "step",
                        "input": input,
                        "start": start,
                        "timeout_ms": timeout_ms,
                    }),
                    seconds,
                )?;
                if resp["ok"] != true {
                    return Err(resp["error"]
                        .as_str()
                        .unwrap_or("JavaScript calculation step failed")
                        .to_string());
                }
                let step_json = resp["step_json"]
                    .as_str()
                    .ok_or_else(|| "Invalid calculation step payload".to_string())?;
                let step: Value = serde_json::from_str(step_json).map_err(|e| e.to_string())?;
                if let Some(error) = step["error"].as_str() {
                    return Err(error.into());
                }
                Ok(step)
            }

            pub(crate) fn pixels(&self, len: usize) -> Result<Vec<u8>, String> {
                if len == 0 {
                    return Err("Invalid preview size".into());
                }
                let seconds = default_timeout_seconds();
                let timeout_ms = (seconds * 1000.0).ceil().max(1.0) as u64;
                let resp = self.rpc(
                    json!({
                        "op": "pixels",
                        "len": len,
                        "timeout_ms": timeout_ms,
                    }),
                    seconds,
                )?;
                if resp["ok"] != true {
                    return Err(resp["error"]
                        .as_str()
                        .unwrap_or("Invalid preview size")
                        .to_string());
                }
                let b64 = resp["b64"]
                    .as_str()
                    .ok_or_else(|| "Invalid preview data".to_string())?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|_| "Invalid preview data".to_string())?;
                if bytes.len() != len {
                    return Err("Invalid preview size".into());
                }
                Ok(bytes)
            }
        }
    }

    pub(super) use imp::Context;

    #[test]
    fn watchdog_interrupts_sync_and_promise_loops() {
        use std::{
            env,
            process::Command,
            thread,
            time::{Duration, Instant},
        };
        const CHILD: &str = "SKETCHUP_MCP_WATCHDOG_TEST_CHILD";
        if env::var_os(CHILD).is_some() {
            for script in [
                "for (;;) {}",
                "Promise.resolve().then(() => { for (;;) {} })",
            ] {
                let context = Context::new().unwrap();
                let error = context.eval_limited(script, 0.025).unwrap_err();
                assert!(error.contains("timed out"), "{error}");
            }
            let fresh = Context::new().unwrap();
            assert_eq!(fresh.string(fresh.eval("1+1").unwrap()), "2");
            return;
        }
        // A broken watchdog must not hang the test runner itself.
        let home = tempfile::tempdir().unwrap();
        let mut child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "calculations::javascript::watchdog_interrupts_sync_and_promise_loops",
            ])
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .env(CHILD, "1")
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                break;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("JavaScript watchdog failed to stop the child");
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn context_step_and_pixels_roundtrip() {
        let ctx = Context::new().unwrap();
        // Verify driver.js step() invokes the bundled async operation and produces a bridge command.
        let first = ctx
            .step(
                &serde_json::json!({"name": "check_model", "args": {}, "csv": null}),
                true,
            )
            .unwrap();
        assert_eq!(first["cmd"], "check_model");
        // Verify previewImage.pixels TypedArray transfer works cleanly across the JS engine boundary.
        ctx.eval("previewImage = { width: 2, height: 1, pixels: new Uint8Array([10, 20, 30, 40, 50, 60]) };")
            .unwrap();
        let bytes = ctx.pixels(6).unwrap();
        assert_eq!(bytes, vec![10, 20, 30, 40, 50, 60]);
        assert!(ctx.pixels(3).is_err());
    }
}
pub(crate) struct Calculator(javascript::Context);

fn path(name: &str, value: &str) -> Result<PathBuf, String> {
    if value.trim() != value {
        return Err(format!(
            "{name} must not have leading or trailing whitespace"
        ));
    }
    if crate::win_fs::is_dir_like_path(value) {
        return Err(format!("{name} must be an absolute file path"));
    }
    let p = Path::new(value);
    if !p.is_absolute() || p.file_name().is_none() {
        return Err(format!("{name} must be an absolute file path"));
    }
    if matches!(name, "csv_path" | "compare_with")
        && !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv"))
    {
        return Err(format!("{name} must end with .csv"));
    }
    let parent = p.parent().unwrap_or(Path::new("/"));
    let leaf = p.file_name().unwrap();
    Ok(crate::headless::normalize_file_parent(parent)?.join(leaf))
}
fn earlier_csv(file: &Path) -> Result<String, String> {
    let meta = fs::metadata(file).map_err(|e| format!("compare_with: {e}"))?;
    if !meta.is_file() || meta.len() > 20_000_000 {
        return Err("compare_with requires a regular CSV no larger than 20 MB".to_string());
    }
    let bytes = fs::read(file).map_err(|e| e.to_string())?;
    if bytes.starts_with(&[255, 254]) {
        let (chunks, rem) = bytes.as_chunks::<2>();
        if !rem.is_empty() {
            return Err(
                "compare_with: invalid or truncated UTF-16LE CSV (odd byte length)".to_string(),
            );
        }
        let units = chunks
            .iter()
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect::<Vec<_>>();
        return String::from_utf16(&units).map_err(|e| e.to_string());
    }
    String::from_utf8(bytes).map_err(|_| "compare_with: use the CSV UTF-8 format".to_string())
}
fn check_target(p: &Path, overwrite: bool) -> Result<(), String> {
    for parent in p.ancestors().skip(1) {
        match parent.symlink_metadata() {
            Ok(m) if m.is_dir() || (m.is_symlink() && parent.is_dir()) => break,
            Ok(_) => {
                return Err(format!(
                    "Output parent '{}' is not a directory",
                    parent.display()
                ))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Cannot inspect '{}': {e}", parent.display())),
        }
    }
    match p.symlink_metadata() {
        Ok(m) if overwrite && m.is_file() => {}
        Ok(_) => {
            return Err(format!(
                "{} already exists: use another file or overwrite=true for a regular file.",
                p.display()
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Cannot inspect '{}': {e}", p.display())),
    }
    Ok(())
}

fn publish_bundle(
    outputs: &[(&str, PathBuf)],
    generated: &Value,
    overwrite: bool,
    before_commit: impl FnMut(usize) -> Result<(), String>,
) -> Result<(), String> {
    // list_only may receive paths but intentionally has no file payload.
    if outputs.is_empty() || generated.as_object().is_some_and(|f| f.is_empty()) {
        return Ok(());
    }
    let root = outputs[0].1.parent().ok_or("Invalid output path")?;
    let scratch = TempDir::new().map_err(|e| e.to_string())?;
    let mut pairs = Vec::with_capacity(outputs.len());
    for (kind, dst) in outputs {
        let data = generated[*kind]
            .as_str()
            .ok_or_else(|| format!("Missing {kind} payload"))?;
        let src = scratch.path().join(kind);
        if *kind == "dxf" {
            // Preserve the original latin1 DXF byte conversion.
            let bytes: Vec<_> = data.encode_utf16().map(|x| x as u8).collect();
            fs::write(&src, bytes)
        } else {
            fs::write(&src, data.as_bytes())
        }
        .map_err(|e| format!("Cannot stage {kind}: {e}"))?;
        pairs.push((src, dst.clone()));
    }
    crate::headless::publish_staged_files_with_hook(
        &pairs,
        &[],
        root,
        None,
        overwrite,
        before_commit,
    )
}

impl Calculator {
    pub(crate) fn new() -> Result<Self, String> {
        javascript::Context::new().map(Self)
    }
    pub(crate) fn run(
        &self,
        name: &str,
        mut args: Value,
        bridge: &mut Bridge,
    ) -> Result<Value, String> {
        let overwrite = args["overwrite"] == true;
        let mut files: Vec<(&str, PathBuf)> = vec![];
        for (key, kind) in [
            ("csv_path", "csv"),
            ("json_path", "json"),
            ("dxf_path", "dxf"),
        ] {
            if let Some(raw) = args[key].as_str().filter(|s| !s.is_empty()) {
                let p = path(key, raw)?;
                check_target(&p, overwrite)?;
                let p_key = crate::headless::apfs_path_key(&p);
                if files.iter().any(|(_, other)| {
                    crate::headless::paths_refer_to_same_file(other, &p)
                        || other.starts_with(&p)
                        || p.starts_with(other)
                        || crate::headless::apfs_path_key(other) == p_key
                }) {
                    return Err("dxf_path and json_path are the same file: give two names.".into());
                }
                args[key] = json!(p);
                files.push((kind, p));
            }
        }
        let csv = if let Some(raw) = args["compare_with"].as_str().filter(|s| !s.is_empty()) {
            let p = path("compare_with", raw)?;
            let data = earlier_csv(&p)?;
            args["compare_with"] = json!(p);
            Some(data)
        } else {
            None
        };
        let mut step = self
            .0
            .step(&json!({"name":name,"args":args,"csv":csv}), true)?;
        while let Some(cmd) = step["cmd"].as_str() {
            match (name, cmd) {
                ("furnish_room", "furnish")
                | ("check_model", "check_model")
                | ("check_design", "check_design")
                | ("interior_takeoff", "measure_tags")
                | ("plan_symbols" | "elevation_symbols", "plan_tree" | "plan_geometry") => {}
                _ => return Err("Invalid calculation command".to_string()),
            }
            let r = bridge.call(cmd, step["params"].clone())?;
            step = self.0.step(&r, false)?;
        }
        self.finish(step, &files, overwrite)
    }

    fn finish(
        &self,
        mut step: Value,
        files: &[(&str, PathBuf)],
        overwrite: bool,
    ) -> Result<Value, String> {
        let mut result = step
            .get_mut("result")
            .ok_or("No result from desktop calculation")?
            .take();
        // Finish every fallible preview operation before touching either output.
        let preview = self.preview(&step["preview"])?;
        if let Err(e) = publish_bundle(files, &step["files"], overwrite, |_| Ok(())) {
            if let [("csv", p)] = files {
                result["csv"] = json!({"path":p,"error":e});
            } else {
                return Err(e);
            }
        }
        let mut msg = text(result);
        if let Some(image) = preview {
            msg["content"].as_array_mut().unwrap().push(image);
        }
        Ok(msg)
    }

    fn preview(&self, size: &Value) -> Result<Option<Value>, String> {
        if size.is_null() {
            return Ok(None);
        }
        let size = size
            .as_array()
            .filter(|a| a.len() == 2)
            .ok_or("Invalid preview dimensions")?;
        let dim = |i: usize| {
            size.get(i)
                .and_then(Value::as_u64)
                .filter(|v| (1..=1400).contains(v))
                .ok_or("Invalid preview dimensions")
        };
        let (w, h) = (dim(0)?, dim(1)?);
        let rgb = self.0.pixels((w * h * 3) as usize)?;
        let mut data = Vec::new();
        let mut enc = png::Encoder::new(&mut data, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.write_header()
            .map_err(|e| e.to_string())?
            .write_image_data(&rgb)
            .map_err(|e| e.to_string())?;
        Ok(Some(
            json!({"type":"image","mimeType":"image/png","data":base64::engine::general_purpose::STANDARD.encode(data)}),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_preview_never_publishes_files() {
        let dir = TempDir::new().unwrap();
        let json = dir.path().join("desk.json");
        let dxf = dir.path().join("desk.dxf");
        fs::write(&json, "original").unwrap();
        let outputs = [("json", json.clone()), ("dxf", dxf.clone())];
        for preview in [json!([1401, 100]), json!([100, 1401]), json!([8, 8])] {
            // The last case has valid dimensions but no corresponding pixel buffer.
            let step = json!({"result":{}, "files":{"json":"new","dxf":"new"}, "preview":preview});
            assert!(Calculator::new()
                .unwrap()
                .finish(step, &outputs, true)
                .is_err());
            assert_eq!(fs::read_to_string(&json).unwrap(), "original");
            assert!(!dxf.exists());
        }
    }

    #[test]
    fn failed_second_symbol_commit_rolls_back_files_and_directories() {
        for overwrite in [false, true] {
            let dir = TempDir::new().unwrap();
            let json = dir.path().join("tables/desk.json");
            let dxf = dir.path().join("drawings/desk.dxf");
            if overwrite {
                for path in [&json, &dxf] {
                    fs::create_dir(path.parent().unwrap()).unwrap();
                    fs::write(path, "original").unwrap();
                }
            }
            let outputs = [("json", json.clone()), ("dxf", dxf.clone())];
            let data = json!({"json":"replacement","dxf":"second"});
            let err = publish_bundle(&outputs, &data, overwrite, |index| {
                if index == 1 {
                    assert_eq!(fs::read_to_string(&json).unwrap(), "replacement");
                    return Err("injected DXF failure".into());
                }
                Ok(())
            })
            .unwrap_err();
            assert!(err.contains("injected DXF failure"), "{err}");
            if overwrite {
                for path in [&json, &dxf] {
                    assert_eq!(fs::read_to_string(path).unwrap(), "original");
                }
            } else {
                assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
            }
        }
    }
}
