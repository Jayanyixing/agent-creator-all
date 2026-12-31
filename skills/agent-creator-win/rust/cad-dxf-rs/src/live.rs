//! Pure native Rust client for the AutoCAD Desktop Live Bridge.
//!
//! - macOS / Unix: connects over a same-user Unix Domain Socket (`/tmp/autocad_mcp_bridge_<uid>.sock`,
//!   overrideable via `AUTOCAD_MCP_SOCKET`) to `AcMcpBridge.bundle`.
//! - Windows: connects over localhost TCP (`127.0.0.1:18765`, overrideable via `AUTOCAD_MCP_SOCKET`
//!   with optional `tcp://` prefix) to `win_com_bridge.py` (`AutoCAD.Application` COM bridge).

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
#[cfg(windows)]
use std::net::{SocketAddr, TcpStream};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tempfile::Builder;

use crate::accore::{canonicalize_strict, expand_path, lisp_path};
#[cfg(not(windows))]
use crate::dxf::model::blank_dxf_bytes;
use crate::dxf::model::unit_name;
use crate::render::{preview, PreviewOptions};
use crate::win_fs;

pub fn bundle_install_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(explicit) = env::var("AUTOCAD_WIN_BRIDGE") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() {
                return win_fs::expand_home(trimmed);
            }
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(exe) = env::current_exe() {
            if let Some(dir) = exe.parent() {
                for up in [
                    "../mcp/autocad/win_com_bridge.py",
                    "../../mcp/autocad/win_com_bridge.py",
                    "../../../mcp/autocad/win_com_bridge.py",
                    "../../../../mcp/autocad/win_com_bridge.py",
                ] {
                    candidates.push(dir.join(up));
                }
            }
        }
        if let Some(h) = win_fs::home_dir() {
            for root in [".gemini/config", ".gemini", ".codex", ".claude", ".hermes"] {
                candidates.push(
                    h.join(root)
                        .join("skills/agent-creator-win/mcp/autocad/win_com_bridge.py"),
                );
            }
        }
        let fallback =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mcp/autocad/win_com_bridge.py");
        candidates.push(fallback.clone());
        for cand in candidates {
            if cand.is_file() {
                return cand;
            }
        }
        fallback
    }
    #[cfg(not(windows))]
    {
        let home = win_fs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
        home.join("Library/Application Support/Autodesk/ApplicationAddins/AcMcpBridge.bundle")
    }
}

pub fn socket_path() -> String {
    if let Ok(env_sock) = env::var("AUTOCAD_MCP_SOCKET") {
        let trimmed = env_sock.trim();
        if !trimmed.is_empty() {
            #[cfg(windows)]
            {
                return trimmed
                    .strip_prefix("tcp://")
                    .unwrap_or(trimmed)
                    .to_string();
            }
            #[cfg(not(windows))]
            {
                return trimmed.to_string();
            }
        }
    }
    #[cfg(windows)]
    {
        "127.0.0.1:18765".to_string()
    }
    #[cfg(unix)]
    {
        let uid = unsafe { libc::getuid() };
        format!("/tmp/autocad_mcp_bridge_{uid}.sock")
    }
}

pub fn is_autocad_running() -> bool {
    #[cfg(windows)]
    {
        Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq acad.exe", "/FO", "CSV", "/NH"])
            .stderr(Stdio::null())
            .output()
            .map(|o| {
                o.status.success()
                    && String::from_utf8_lossy(&o.stdout)
                        .to_ascii_lowercase()
                        .contains("acad.exe")
            })
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        if !cfg!(target_os = "macos") {
            return false;
        }
        Command::new("pgrep")
            .args(["-x", "AutoCAD"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

pub fn find_autocad_app() -> Option<String> {
    #[cfg(windows)]
    {
        if let Ok(ov) = env::var("AUTOCAD_APP") {
            let trimmed = ov.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.is_file() {
                    return Some(p.to_string_lossy().into_owned());
                }
                let nested = p.join("acad.exe");
                if nested.is_file() {
                    return Some(nested.to_string_lossy().into_owned());
                }
            }
        }
        for key in ["ACCORECONSOLE_BIN", "CAD_ACCORECONSOLE"] {
            if let Ok(ac) = env::var(key) {
                if let Some(parent) = Path::new(ac.trim()).parent() {
                    let acad = parent.join("acad.exe");
                    if acad.is_file() {
                        return Some(acad.to_string_lossy().into_owned());
                    }
                }
            }
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        for key in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Ok(val) = env::var(key) {
                if !val.is_empty() {
                    let p = PathBuf::from(val).join("Autodesk");
                    if !roots.contains(&p) {
                        roots.push(p);
                    }
                }
            }
        }
        if roots.is_empty() {
            roots.push(PathBuf::from(r"C:\Program Files\Autodesk"));
        }
        let mut matches: Vec<String> = Vec::new();
        for autodesk in roots {
            if let Ok(rd) = fs::read_dir(&autodesk) {
                for ver_entry in rd.flatten() {
                    let vname = ver_entry.file_name().to_string_lossy().into_owned();
                    if !vname.to_ascii_lowercase().starts_with("autocad ") {
                        continue;
                    }
                    let exe = ver_entry.path().join("acad.exe");
                    if exe.is_file() {
                        matches.push(exe.to_string_lossy().into_owned());
                    }
                }
            }
        }
        matches.sort();
        matches.reverse();
        matches.into_iter().next()
    }
    #[cfg(not(windows))]
    {
        if !cfg!(target_os = "macos") {
            return None;
        }
        if let Ok(ov) = env::var("AUTOCAD_APP") {
            if !ov.is_empty() && Path::new(&ov).join("Contents/MacOS/AutoCAD").is_file() {
                return Some(ov);
            }
        }
        let mut matches: Vec<String> = Vec::new();
        if let Ok(autodesk) = fs::read_dir("/Applications/Autodesk") {
            for ver_entry in autodesk.flatten() {
                let vname = ver_entry.file_name().to_string_lossy().into_owned();
                if !vname.starts_with("AutoCAD ") {
                    continue;
                }
                if let Ok(inner) = fs::read_dir(ver_entry.path()) {
                    for app_entry in inner.flatten() {
                        let aname = app_entry.file_name().to_string_lossy().into_owned();
                        if aname.starts_with("AutoCAD ") && aname.ends_with(".app") {
                            let p = app_entry.path();
                            if p.join("Contents/MacOS/AutoCAD").is_file() {
                                matches.push(p.to_string_lossy().into_owned());
                            }
                        }
                    }
                }
            }
        }
        matches.sort();
        matches.reverse();
        matches.into_iter().next()
    }
}

fn validate_timeout(seconds: f64) -> Result<(), String> {
    if !(0.001..=crate::accore::MAX_TIMEOUT as f64).contains(&seconds) {
        return Err("Invalid timeout".into());
    }
    Ok(())
}

#[cfg(windows)]
fn is_localhost_endpoint(addr: &str) -> bool {
    let host = addr
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(addr)
        .trim_matches(['[', ']']);
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

#[cfg(windows)]
fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                if backslashes > 0 {
                    out.push_str(&"\\".repeat(backslashes));
                    backslashes = 0;
                }
                out.push(ch);
            }
        }
    }
    if backslashes > 0 {
        out.push_str(&"\\".repeat(backslashes * 2));
    }
    out.push('"');
    out
}

/// Spawn a fully detached Windows background process with `bInheritHandles = FALSE`
/// so the daemon NEVER inherits stdin/stdout/stderr pipes from MCP clients or test runners.
#[cfg(windows)]
fn spawn_detached_no_inherit(exe: &Path, args: &[&str]) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, CREATE_NO_WINDOW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW,
    };

    let exe_str = exe.to_string_lossy();
    let mut cmdline = quote_win_arg(&exe_str);
    for a in args {
        cmdline.push(' ');
        cmdline.push_str(&quote_win_arg(a));
    }
    let mut app_w: Vec<u16> = OsStr::new(&*exe_str).encode_wide().collect();
    app_w.push(0);
    let mut cmd_w: Vec<u16> = OsStr::new(&cmdline).encode_wide().collect();
    cmd_w.push(0);

    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(
            app_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0, // bInheritHandles = FALSE: never leak parent stdout/stderr pipes!
            CREATE_NO_WINDOW | DETACHED_PROCESS,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        );
        if ok != 0 {
            if !pi.hThread.is_null() {
                CloseHandle(pi.hThread);
            }
            if !pi.hProcess.is_null() {
                CloseHandle(pi.hProcess);
            }
            true
        } else {
            false
        }
    }
}

/// On Windows, transparently start the lightweight `win_com_bridge.py` localhost TCP helper
/// if AutoCAD is running (or being launched) and the bridge is not listening yet.
#[cfg(windows)]
fn ensure_win_bridge_started(addr: &str) -> bool {
    let explicit_opt = env::var("AUTOCAD_WIN_BRIDGE_AUTOSTART").ok();
    if explicit_opt.as_deref().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off"
        )
    }) {
        return false;
    }
    let force_on = explicit_opt
        .as_deref()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on"));
    if !is_localhost_endpoint(addr) {
        return false;
    }
    // Only auto-spawn on the default bridge endpoint unless explicitly forced,
    // so tests targeting custom mock ports never spawn real background daemons.
    if !force_on && addr != "127.0.0.1:18765" {
        return false;
    }
    let bridge = bundle_install_path();
    if !bridge.is_file() {
        return false;
    }
    let Ok(py) = crate::worker::resolve_python() else {
        return false;
    };
    let bridge_str = bridge.to_string_lossy();
    if !spawn_detached_no_inherit(&py, &[&bridge_str, "--socket", addr]) {
        return false;
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        let ok = if let Ok(sa) = addr.parse::<SocketAddr>() {
            TcpStream::connect_timeout(&sa, Duration::from_millis(200)).is_ok()
        } else {
            TcpStream::connect(addr).is_ok()
        };
        if ok {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Send a single request over the desktop bridge.
pub fn rpc(
    method: &str,
    params: Option<Map<String, Value>>,
    timeout_secs: f64,
) -> Result<Value, String> {
    validate_timeout(timeout_secs)?;
    let sock_file = socket_path();
    let mut payload = params.unwrap_or_default();
    payload.insert("method".into(), json!(method));
    payload
        .entry("timeout_ms")
        .or_insert_with(|| json!((timeout_secs * 1000.0).max(500.0) as u64));

    #[cfg(unix)]
    let mut stream = UnixStream::connect(&sock_file).map_err(|_| {
        let bundle = bundle_install_path();
        if !bundle.exists() {
            format!(
                "AcMcpBridge.bundle is not installed at {}. Run bridge/build_and_install.sh and restart AutoCAD.",
                bundle.display()
            )
        } else if is_autocad_running() {
            "AutoCAD Desktop is running, but the live bridge socket is not active yet. \
             If AutoCAD is still on the Start Page, open or create any drawing (or pass \
             auto_launch=True) to trigger AcMcpBridge autoload."
                .to_string()
        } else {
            "AutoCAD Desktop is not running. Launch AutoCAD (or call \
             autocad_live_status(auto_launch=True)) to connect."
                .to_string()
        }
    })?;

    #[cfg(windows)]
    let mut stream = {
        let addr = sock_file.strip_prefix("tcp://").unwrap_or(&sock_file);
        let connect_timeout = Duration::from_secs_f64(timeout_secs.clamp(0.5, 5.0));
        let try_connect = || {
            if let Ok(sa) = addr.parse::<SocketAddr>() {
                TcpStream::connect_timeout(&sa, connect_timeout)
            } else {
                TcpStream::connect(addr)
            }
        };
        let conn = match try_connect() {
            Ok(s) => Ok(s),
            Err(_) if is_autocad_running() && ensure_win_bridge_started(addr) => try_connect(),
            Err(e) => Err(e),
        };
        conn.map_err(|_| {
            let bridge = bundle_install_path();
            if is_autocad_running() {
                format!(
                    "AutoCAD Desktop (acad.exe) is running, but the Windows live COM bridge is not listening on {addr}. \
                     Start win_com_bridge.py: py -3.12 \"{}\"",
                    bridge.display()
                )
            } else {
                format!(
                    "Windows AutoCAD live COM bridge is not listening on {addr} and AutoCAD (acad.exe) is not running. \
                     Launch AutoCAD Desktop and start win_com_bridge.py (py -3.12 \"{}\") to connect.",
                    bridge.display()
                )
            }
        })?
    };

    let io_timeout = Duration::from_secs_f64((timeout_secs + 5.0).max(1.0));
    let _ = stream.set_read_timeout(Some(io_timeout));
    let _ = stream.set_write_timeout(Some(io_timeout));

    let raw = format!("{}\n", Value::Object(payload));
    stream
        .write_all(raw.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|e| format!("Live bridge RPC '{method}' write failed: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => Err(format!("Empty response from live bridge for '{method}'")),
        Ok(_) => {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return Err(format!("Empty response from live bridge for '{method}'"));
            }
            let parsed = serde_json::from_str::<Value>(trimmed).map_err(|e| {
                let sample: String = trimmed.chars().take(300).collect();
                format!("Malformed JSON from live bridge: {sample} ({e})")
            })?;
            if !parsed.is_object() {
                let sample: String = trimmed.chars().take(300).collect();
                return Err(format!(
                    "Malformed non-object JSON from live bridge: {sample}"
                ));
            }
            Ok(parsed)
        }
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            Err(format!(
                "Live bridge RPC '{method}' timed out after {timeout_secs}s."
            ))
        }
        Err(e) => Err(format!("Live bridge RPC '{method}' read failed: {e}")),
    }
}

fn resolve_template(template: &str) -> String {
    if template.is_empty() {
        return String::new();
    }
    let exp = expand_path(template);
    if exp.is_file() {
        return canonicalize_strict(&exp)
            .unwrap_or(exp)
            .to_string_lossy()
            .into_owned();
    }
    #[cfg(windows)]
    if !template.contains('/') && !template.contains('\\') {
        if let Ok(local_app) = env::var("LOCALAPPDATA") {
            let base = PathBuf::from(local_app).join("Autodesk");
            let mut found = Vec::new();
            if let Ok(rd) = fs::read_dir(&base) {
                for ac_dir in rd.flatten() {
                    if !ac_dir
                        .file_name()
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .starts_with("autocad ")
                    {
                        continue;
                    }
                    if let Ok(r_dirs) = fs::read_dir(ac_dir.path()) {
                        for r_entry in r_dirs.flatten() {
                            if !r_entry.file_name().to_string_lossy().starts_with('R') {
                                continue;
                            }
                            if let Ok(loc_rd) = fs::read_dir(r_entry.path()) {
                                for loc_e in loc_rd.flatten() {
                                    let cand = loc_e.path().join("Template").join(template);
                                    if cand.is_file() {
                                        found.push(cand.to_string_lossy().into_owned());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            found.sort();
            found.reverse();
            if let Some(best) = found.into_iter().next() {
                return best;
            }
        }
    }
    #[cfg(not(windows))]
    if cfg!(target_os = "macos") && !template.contains('/') {
        if let Some(home) = win_fs::home_dir() {
            let base = home.join("Library/Application Support/Autodesk");
            let mut found = Vec::new();
            if let Ok(rd) = fs::read_dir(&base) {
                for ac_dir in rd.flatten() {
                    if !ac_dir.file_name().to_string_lossy().starts_with("AutoCAD ") {
                        continue;
                    }
                    if let Ok(r_dirs) = fs::read_dir(ac_dir.path()) {
                        for r_entry in r_dirs.flatten() {
                            if !r_entry.file_name().to_string_lossy().starts_with('R') {
                                continue;
                            }
                            let local = r_entry.path().join("local");
                            for locale in ["@zh_CN@", "@en@"] {
                                let cand = local.join(locale).join("Template").join(template);
                                if cand.is_file() {
                                    found.push(cand.to_string_lossy().into_owned());
                                }
                            }
                            if let Ok(loc_rd) = fs::read_dir(&local) {
                                for loc_e in loc_rd.flatten() {
                                    let cand = loc_e.path().join("Template").join(template);
                                    if cand.is_file() {
                                        found.push(cand.to_string_lossy().into_owned());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            found.sort();
            found.reverse();
            if let Some(best) = found.into_iter().next() {
                return best;
            }
        }
    }
    template.to_string()
}

#[cfg(windows)]
pub fn launch_autocad(path: &str, wait_timeout_secs: f64) -> Result<Value, String> {
    validate_timeout(wait_timeout_secs)?;
    let app = find_autocad_app().ok_or_else(|| {
        "AutoCAD executable (acad.exe) not found under %ProgramFiles%\\Autodesk\\AutoCAD *."
            .to_string()
    })?;

    if !is_autocad_running() {
        let mut cmd = Command::new(&app);
        if !path.is_empty() {
            cmd.arg(expand_path(path));
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to launch AutoCAD ({app}): {e}"))?;
    }
    let _ = ensure_win_bridge_started(&socket_path());

    let deadline = Instant::now() + Duration::from_secs_f64(wait_timeout_secs.max(1.0));
    let mut last_err = String::new();
    while Instant::now() < deadline {
        match rpc("ping", None, 5.0) {
            Ok(st) if st.get("ok").and_then(|v| v.as_bool()) == Some(true) => {
                return Ok(status(false));
            }
            Ok(_) => {}
            Err(e) => last_err = e,
        }
        thread::sleep(Duration::from_millis(500));
    }

    let bridge = bundle_install_path();
    Err(format!(
        "AutoCAD launched ({app}), but Windows live COM bridge did not respond within {wait_timeout_secs}s: {last_err}. \
         Ensure win_com_bridge.py is running (py -3.12 \"{}\").",
        bridge.display()
    ))
}

#[cfg(not(windows))]
pub fn launch_autocad(path: &str, wait_timeout_secs: f64) -> Result<Value, String> {
    validate_timeout(wait_timeout_secs)?;
    let app = find_autocad_app().ok_or_else(|| {
        "AutoCAD for Mac application bundle not found under /Applications/Autodesk/.".to_string()
    })?;
    let bundle = bundle_install_path();
    if !bundle.exists() {
        return Err(format!(
            "AcMcpBridge.bundle is not installed at {}. Run bridge/build_and_install.sh first.",
            bundle.display()
        ));
    }

    let mut temp_bootstrap: Option<PathBuf> = None;
    let open_target = if !path.is_empty() {
        path.to_string()
    } else {
        let dwt = resolve_template("acadiso.dwt");
        if !dwt.is_empty() && Path::new(&dwt).is_file() {
            dwt
        } else {
            let uid = unsafe { libc::getuid() };
            let tb = env::temp_dir().join(format!("acmcp_bootstrap_{uid}.dxf"));
            fs::write(&tb, blank_dxf_bytes())
                .map_err(|e| format!("Failed to write bootstrap DXF: {e}"))?;
            let s = tb.to_string_lossy().into_owned();
            temp_bootstrap = Some(tb);
            s
        }
    };

    let launch_st = Command::new("open")
        .args(["-g", "-a", &app, &open_target])
        .status()
        .map_err(|e| format!("Failed to invoke open for AutoCAD: {e}"))?;
    if !launch_st.success() {
        return Err(format!("open -g -a {app} failed with {launch_st}"));
    }

    let deadline = Instant::now() + Duration::from_secs_f64(wait_timeout_secs.max(1.0));
    let mut last_err = String::new();
    while Instant::now() < deadline {
        match rpc("ping", None, 8.0) {
            Ok(st)
                if st.get("ok").and_then(|v| v.as_bool()) == Some(true)
                    && st.get("doc_count").and_then(|v| v.as_i64()).unwrap_or(0) >= 1 =>
            {
                thread::sleep(Duration::from_millis(500));
                if let Some(ref tb) = temp_bootstrap {
                    let tpl = resolve_template("acadiso.dwt");
                    let mut p = Map::new();
                    p.insert("template".into(), json!(tpl));
                    if let Ok(new_res) = rpc("new_document", Some(p), 15.0) {
                        if new_res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                            let mut cp = Map::new();
                            let canon = fs::canonicalize(tb).unwrap_or_else(|_| tb.clone());
                            cp.insert("path".into(), json!(canon.to_string_lossy()));
                            let _ = rpc("close_document", Some(cp), 10.0);
                        }
                    }
                    let _ = fs::remove_file(tb);
                }
                return Ok(status(false));
            }
            Ok(_) => {}
            Err(e) => last_err = e,
        }
        thread::sleep(Duration::from_millis(500));
    }

    Err(format!(
        "AutoCAD launched ({app}), but live bridge did not respond within {wait_timeout_secs}s: {last_err}"
    ))
}

/// `autocad_live_status` MCP tool implementation.
pub fn status(auto_launch: bool) -> Value {
    let mut st = match rpc("ping", None, 5.0) {
        Ok(v) => v,
        Err(e) => {
            if auto_launch {
                return match launch_autocad("", 35.0) {
                    Ok(v) => v,
                    Err(le) => json!({ "ok": false, "error": le }),
                };
            }
            return json!({
                "ok": false,
                "connected": false,
                "autocad_running": is_autocad_running(),
                "bundle_installed": bundle_install_path().exists(),
                "socket": socket_path(),
                "error": e,
            });
        }
    };

    if let Some(obj) = st.as_object_mut() {
        obj.insert("connected".into(), json!(true));
        obj.insert(
            "bundle_installed".into(),
            json!(bundle_install_path().exists()),
        );
        if let Some(u) = obj.get("insunits").and_then(|v| v.as_i64()) {
            if u >= 0 {
                obj.insert("units_name".into(), json!(unit_name(u)));
            }
        }
        let doc_count = obj.get("doc_count").and_then(|v| v.as_i64()).unwrap_or(0);
        let cmdactive = obj.get("cmdactive").and_then(|v| v.as_i64()).unwrap_or(0);
        if doc_count > 0 && cmdactive == 0 {
            let mut p = Map::new();
            p.insert("code".into(), json!("(getvar \"CTAB\")"));
            if let Ok(r) = rpc("eval_fast", Some(p), 5.0) {
                if r.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    if let Some(ctab) = r.get("result") {
                        obj.insert("ctab".into(), ctab.clone());
                    }
                }
            }
        }
    }
    st
}

fn wait_doc_ready(timeout_secs: f64) {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout_secs.max(0.5));
    while Instant::now() < deadline {
        let mut p = Map::new();
        p.insert("code".into(), json!("(getvar \"DWGNAME\")"));
        if let Ok(r) = rpc("eval_fast", Some(p), 3.0) {
            let non_empty = r
                .get("result")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.is_empty());
            if r.get("ok").and_then(|v| v.as_bool()) == Some(true) && non_empty {
                thread::sleep(Duration::from_millis(350));
                return;
            }
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// `autocad_live_documents` MCP tool implementation.
pub fn documents(
    action: &str,
    path: &str,
    title: &str,
    index: i64,
    template: &str,
    timeout_secs: f64,
) -> Value {
    let act = action.trim().to_ascii_lowercase();
    let res = match act.as_str() {
        "list" => rpc("list_documents", None, timeout_secs),
        "open" => {
            if path.is_empty() {
                return json!({ "ok": false, "error": "action='open' requires 'path'" });
            }
            if crate::accore::is_dir_like_path(path) {
                return json!({ "ok": false, "error": format!("Input path is a directory: {path}") });
            }
            let exp = expand_path(path);
            let Ok(canon) = crate::accore::canonicalize_strict(&exp) else {
                return json!({ "ok": false, "error": format!("Drawing file not found: {}", exp.display()) });
            };
            if !canon.is_file() {
                return json!({ "ok": false, "error": format!("Drawing file not found: {}", canon.display()) });
            }
            let mut p = Map::new();
            p.insert("path".into(), json!(canon.to_string_lossy()));
            let r = rpc("open_document", Some(p), timeout_secs);
            if let Ok(ref v) = r {
                if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                    wait_doc_ready(timeout_secs.min(15.0));
                }
            }
            r
        }
        "new" => {
            let mut p = Map::new();
            p.insert("template".into(), json!(resolve_template(template)));
            let r = rpc("new_document", Some(p), timeout_secs);
            if let Ok(ref v) = r {
                if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                    wait_doc_ready(timeout_secs.min(15.0));
                }
            }
            r
        }
        "activate" | "close" => {
            let mut p = Map::new();
            if !path.is_empty() {
                let exp = expand_path(path);
                let resolved = canonicalize_strict(&exp).unwrap_or(exp);
                p.insert("path".into(), json!(resolved.to_string_lossy()));
            }
            if !title.is_empty() {
                p.insert("title".into(), json!(title));
            }
            if index >= 0 {
                p.insert("index".into(), json!(index));
            }
            let method = if act == "activate" {
                "activate_document"
            } else {
                "close_document"
            };
            rpc(method, Some(p), timeout_secs)
        }
        _ => {
            return json!({
                "ok": false,
                "error": format!("Unsupported action '{action}'. Use one of: list, open, new, activate, close.")
            });
        }
    };

    match res {
        Ok(v) => v,
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// `autocad_live_run_lisp` MCP tool implementation.
pub fn run_lisp(code: &str, undo_group: bool, fast: bool, timeout_secs: f64) -> Value {
    let res = if fast {
        let mut p = Map::new();
        p.insert("code".into(), json!(code));
        rpc("eval_fast", Some(p), timeout_secs)
    } else {
        let mut p = Map::new();
        p.insert("code".into(), json!(code));
        p.insert("undo_group".into(), json!(undo_group));
        p.insert("cancel_on_timeout".into(), json!(true));
        rpc("run_lisp", Some(p), timeout_secs)
    };
    match res {
        Ok(v) => v,
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

const DOC_INFO_LISP: &str = r#"
((lambda (/ lay_list row layouts blocks xrefs m_counts c_counts
            ss i n ed tp proxy_cnt cur_tab)
  (setq cur_tab (getvar "CTAB"))

  ;; Layers: (name color linetype flags_int)
  (setq lay_list nil row (tblnext "LAYER" T))
  (while row
    (setq lay_list (cons (list (cdr (assoc 2 row))
                               (cdr (assoc 62 row))
                               (cdr (assoc 6 row))
                               (cdr (assoc 70 row)))
                         lay_list)
          row (tblnext "LAYER")))
  (setq lay_list (reverse lay_list))

  ;; Layouts
  (setq layouts nil)
  (foreach p (dictsearch (namedobjdict) "ACAD_LAYOUT")
    (if (= (car p) 3) (setq layouts (cons (cdr p) layouts))))
  (setq layouts (reverse layouts))

  ;; Blocks & XREFs
  (setq blocks nil xrefs nil row (tblnext "BLOCK" T))
  (while row
    (setq bn (cdr (assoc 2 row))
          bf (cdr (assoc 70 row))
          xp (cdr (assoc 1 row)))
    (if (and bn (/= (substr bn 1 1) "*"))
      (if (> (logand bf 4) 0)
        (setq xrefs (cons (list bn (if xp xp "") (> (logand bf 8) 0)) xrefs))
        (setq blocks (cons bn blocks))))
    (setq row (tblnext "BLOCK")))
  (setq blocks (reverse blocks) xrefs (reverse xrefs))

  ;; Entity counts helper
  (defun _count_ss (ss / m i n ed tp pair)
    (setq m nil)
    (if ss
      (progn
        (setq i 0 n (sslength ss))
        (while (< i n)
          (setq ed (entget (ssname ss i))
                tp (cdr (assoc 0 ed))
                pair (assoc tp m))
          (if pair
            (setq m (subst (cons tp (1+ (cdr pair))) pair m))
            (setq m (cons (cons tp 1) m)))
          (setq i (1+ i)))))
    m)

  (setq m_counts (_count_ss (ssget "_X" '((410 . "Model"))))
        c_counts (_count_ss (ssget "_X" (list (cons 410 cur_tab))))
        all_ss   (ssget "_X")
        px_ss    (ssget "_X" '((0 . "ACAD_PROXY_ENTITY"))))

  (list
    (getvar "DWGPREFIX")
    (getvar "DWGNAME")
    cur_tab
    (getvar "TILEMODE")
    (getvar "CVPORT")
    (getvar "INSUNITS")
    (getvar "VIEWCTR")
    (getvar "VIEWSIZE")
    (getvar "EXTMIN")
    (getvar "EXTMAX")
    layouts
    lay_list
    m_counts
    c_counts
    (if all_ss (sslength all_ss) 0)
    (if px_ss (sslength px_ss) 0)
    blocks
    xrefs)))
"#;

fn pairs_to_sorted_map(val: &Value) -> Value {
    let mut pairs: Vec<(String, i64)> = Vec::new();
    if let Some(arr) = val.as_array() {
        for item in arr {
            if let Some(pair) = item.as_array() {
                if pair.len() == 2 {
                    if let (Some(k), Some(n)) = (pair[0].as_str(), pair[1].as_i64()) {
                        pairs.push((k.to_string(), n));
                    }
                }
            }
        }
    }
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut map = Map::new();
    for (k, v) in pairs {
        map.insert(k, json!(v));
    }
    Value::Object(map)
}

/// `autocad_live_doc_info` MCP tool implementation.
pub fn doc_info(timeout_secs: f64) -> Value {
    let mut p = Map::new();
    p.insert("code".into(), json!(DOC_INFO_LISP));
    let res = match rpc("eval_fast", Some(p), timeout_secs) {
        Ok(v) => v,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    if res.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return res;
    }
    let Some(r) = res.get("result").and_then(|v| v.as_array()) else {
        return json!({
            "ok": false,
            "error": format!("Unexpected doc_info payload: {}", res.get("result").unwrap_or(&Value::Null))
        });
    };
    if r.len() < 18 {
        return json!({
            "ok": false,
            "error": format!("Unexpected doc_info payload length {}", r.len())
        });
    }

    let dwgprefix = r[0].as_str().unwrap_or("");
    let dwgname = r[1].as_str().unwrap_or("");
    let ctab = &r[2];
    let tilemode = &r[3];
    let cvport = &r[4];
    let insunits = r[5].as_i64().unwrap_or(0);
    let viewctr = &r[6];
    let viewsize = &r[7];
    let extmin = &r[8];
    let extmax = &r[9];
    let layouts = if r[10].is_array() {
        r[10].clone()
    } else {
        json!([])
    };

    let mut layers = Vec::new();
    if let Some(lay_list) = r[11].as_array() {
        for item in lay_list {
            if let Some(arr) = item.as_array() {
                if arr.len() >= 4 {
                    let color = arr[1].as_i64().unwrap_or(7);
                    let flags = arr[3].as_i64().unwrap_or(0);
                    layers.push(json!({
                        "name": arr[0],
                        "color": color.unsigned_abs(),
                        "on": color >= 0,
                        "linetype": arr[2].as_str().filter(|s| !s.is_empty()).unwrap_or("Continuous"),
                        "frozen": (flags & 1) != 0,
                        "locked": (flags & 4) != 0,
                    }));
                }
            }
        }
    }

    let total_entities = r[14].as_i64().unwrap_or(0);
    let proxy_count = r[15].as_i64().unwrap_or(0);

    let mut blocks: Vec<String> = r[16]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    blocks.sort();

    let mut xref_list = Vec::new();
    if let Some(xrefs) = r[17].as_array() {
        for x in xrefs {
            if let Some(arr) = x.as_array() {
                if arr.len() >= 3 {
                    let is_overlay = match &arr[2] {
                        Value::Bool(b) => *b,
                        Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                        _ => false,
                    };
                    xref_list.push(json!({
                        "name": arr[0],
                        "path": arr[1],
                        "is_overlay": is_overlay,
                    }));
                }
            }
        }
    }

    let full_path = if !dwgprefix.is_empty() {
        Path::new(dwgprefix)
            .join(dwgname)
            .to_string_lossy()
            .into_owned()
    } else {
        dwgname.to_string()
    };

    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("full_path".into(), json!(full_path));
    out.insert("dwgprefix".into(), r[0].clone());
    out.insert("dwgname".into(), r[1].clone());
    out.insert("ctab".into(), ctab.clone());
    out.insert("tilemode".into(), tilemode.clone());
    out.insert("cvport".into(), cvport.clone());
    out.insert("insunits".into(), json!(insunits));
    out.insert("units_name".into(), json!(unit_name(insunits)));
    out.insert(
        "view".into(),
        json!({ "center": viewctr, "size": viewsize }),
    );
    out.insert("extents".into(), json!({ "min": extmin, "max": extmax }));
    out.insert("layouts".into(), layouts);
    out.insert("layers".into(), json!(layers));
    out.insert("model_entity_counts".into(), pairs_to_sorted_map(&r[12]));
    out.insert(
        "current_space_entity_counts".into(),
        pairs_to_sorted_map(&r[13]),
    );
    out.insert("total_entities".into(), json!(total_entities));
    out.insert("proxy_entity_count".into(), json!(proxy_count));
    out.insert("blocks".into(), json!(blocks));
    out.insert("xrefs".into(), json!(xref_list));

    if proxy_count > 0 {
        out.insert(
            "proxy_warning".into(),
            json!(format!(
                "Drawing contains {proxy_count} ACAD_PROXY_ENTITY objects."
            )),
        );
    }

    Value::Object(out)
}

/// `autocad_live_get_selection` MCP tool implementation.
pub fn get_selection(max_entities: i64, timeout_secs: f64) -> Value {
    let limit = max_entities.clamp(1, 2000);
    let mut p = Map::new();
    p.insert("max_entities".into(), json!(limit));
    match rpc("get_selection", Some(p), timeout_secs) {
        Ok(v) => v,
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[cfg(not(windows))]
fn find_autocad_window_id(pid: i64) -> Option<i64> {
    let swift_code = format!(
        r#"
import CoreGraphics
let opts: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
if let list = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]] {{
    var bestId = 0
    var bestArea = 0.0
    for w in list {{
        guard let ownerPid = w[kCGWindowOwnerPID as String] as? Int, ownerPid == {pid},
              let layer = w[kCGWindowLayer as String] as? Int, layer == 0,
              let bounds = w[kCGWindowBounds as String] as? [String: Any],
              let width = bounds["Width"] as? Double,
              let height = bounds["Height"] as? Double,
              let wid = w[kCGWindowNumber as String] as? Int else {{ continue }}
        let area = width * height
        if area > bestArea && width > 200 && height > 200 {{
            bestArea = area
            bestId = wid
        }}
    }}
    if bestId > 0 {{ print(bestId) }}
}}
"#
    );

    let mut child = Command::new("swift")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(swift_code.as_bytes());
    }
    let output = child.wait_with_output().ok()?;
    let trimmed = String::from_utf8_lossy(&output.stdout).trim().to_string();
    trimmed.parse::<i64>().ok()
}

/// `autocad_live_snapshot` MCP tool implementation.
pub fn snapshot(
    output_path: &str,
    mode: &str,
    mono: bool,
    layout: &str,
    dpi: u32,
    timeout_secs: f64,
) -> Value {
    let mode_norm = mode.trim().to_ascii_lowercase();
    let out_dir = env::temp_dir().join("cadmcp_snapshots");
    if !matches!(mode_norm.as_str(), "window" | "dxf_preview") {
        return json!({"ok":false,"error":"Unsupported snapshot mode. Use 'dxf_preview' or 'window'."});
    }
    if validate_timeout(timeout_secs).is_err() {
        return json!({"ok":false,"error":"Invalid timeout"});
    }

    let out_path = if output_path.trim().is_empty() {
        out_dir.join(format!("live_{:08x}.png", fastrand::u32(..)))
    } else {
        if crate::accore::is_dir_like_path(output_path) {
            return json!({"ok":false,"error":format!("Output path is a directory: {output_path}")});
        }
        let exp = expand_path(output_path);
        if exp.is_absolute() {
            exp
        } else {
            env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(exp)
        }
    };

    let ext = out_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext != "png" && !(mode_norm == "dxf_preview" && ext == "svg") {
        return json!({"ok":false,"error":"Expected .png for a window snapshot or .png/.svg for a DXF preview"});
    }
    if mode_norm == "window" {
        #[cfg(windows)]
        {
            let Ok(staging) = Builder::new()
                .prefix("cadwindow")
                .tempdir_in(win_fs::temp_dir())
                .or_else(|_| Builder::new().prefix("cadwindow").tempdir())
            else {
                return json!({"ok":false,"error":"Cannot create capture directory"});
            };
            let shot = staging.path().join("window.png");
            let mut p = Map::new();
            p.insert("output_path".into(), json!(shot.to_string_lossy()));
            let resp = match rpc("window_snapshot", Some(p), timeout_secs.min(30.0)) {
                Ok(v) => v,
                Err(e) => {
                    return json!({
                        "ok": false,
                        "error": format!("Windows window snapshot failed: {e}. Use mode='dxf_preview' for headless DXF rendering.")
                    });
                }
            };
            if resp.get("ok").and_then(|v| v.as_bool()) != Some(true) || !shot.is_file() {
                return resp;
            }
            let data = match fs::read(&shot) {
                Ok(data) if data.starts_with(b"\x89PNG\r\n\x1a\n") => data,
                _ => return json!({"ok":false,"error":"Window snapshot was not a valid PNG"}),
            };
            let saved = match crate::accore::atomic_write_bytes_raw(&out_path, &data) {
                Ok(p) => p,
                Err(e) => return json!({"ok":false,"error":e}),
            };
            return json!({
                "ok": true,
                "mode": "window",
                "hwnd": resp.get("hwnd").cloned().unwrap_or(Value::Null),
                "width": resp.get("width").cloned().unwrap_or(Value::Null),
                "height": resp.get("height").cloned().unwrap_or(Value::Null),
                "path": saved,
                "bytes": data.len(),
            });
        }
        #[cfg(not(windows))]
        {
            let st = status(false);
            if st.get("ok").and_then(|v| v.as_bool()) != Some(true) {
                return st;
            }
            let pid = st.get("pid").and_then(|v| v.as_i64()).unwrap_or(0);
            let Some(wid) = find_autocad_window_id(pid) else {
                return json!({
                    "ok": false,
                    "error": "Could not find an on-screen AutoCAD window (it may be minimized or hidden). \
                              Use mode='dxf_preview' for headless rendering or unminimize AutoCAD."
                });
            };
            let Ok(staging) = Builder::new().prefix("cadwindow").tempdir() else {
                return json!({"ok":false,"error":"Cannot create capture directory"});
            };
            let shot = staging.path().join("window.png");
            let proc_out = Command::new("screencapture")
                .args(["-x", "-o", "-l", &wid.to_string(), &shot.to_string_lossy()])
                .output();
            match proc_out {
                Ok(out) if out.status.success() && shot.is_file() => {
                    let data = match fs::read(shot) {
                        Ok(data) if data.starts_with(b"\x89PNG\r\n\x1a\n") => data,
                        _ => return json!({"ok":false,"error":"Window snapshot was not a PNG"}),
                    };
                    let saved = match crate::accore::atomic_write_bytes_raw(&out_path, &data) {
                        Ok(p) => p,
                        Err(e) => return json!({"ok":false,"error":e}),
                    };
                    let bytes = data.len();
                    return json!({
                        "ok": true,
                        "mode": "window",
                        "window_id": wid,
                        "path": saved,
                        "bytes": bytes,
                    });
                }
                Ok(out) => {
                    let err_s = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    return json!({
                        "ok": false,
                        "error": format!(
                            "screencapture failed (rc={:?}): {err_s}. Check macOS Screen Recording permission or use mode='dxf_preview'.",
                            out.status.code()
                        )
                    });
                }
                Err(e) => {
                    return json!({ "ok": false, "error": format!("Failed to invoke screencapture: {e}") });
                }
            }
        }
    }

    if mode_norm == "dxf_preview" {
        let target_layout = if !layout.is_empty() {
            layout.to_string()
        } else {
            let mut p = Map::new();
            p.insert("code".into(), json!("(getvar \"CTAB\")"));
            rpc("eval_fast", Some(p), 10.0)
                .ok()
                .and_then(|r| r.get("result").and_then(|v| v.as_str()).map(String::from))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Model".to_string())
        };

        let Ok(td) = Builder::new().prefix("cadmcp_snap_").tempdir() else {
            return json!({ "ok": false, "error": "Failed to create snapshot temp dir" });
        };
        let tmp_dxf = td.path().join("live_snap.dxf");
        let esc = lisp_path(&tmp_dxf);
        let exp = run_lisp(
            &format!("(command \"_.DXFOUT\" \"{esc}\" \"16\") T"),
            false,
            false,
            timeout_secs,
        );
        if exp.get("ok").and_then(|v| v.as_bool()) != Some(true) || !tmp_dxf.is_file() {
            let err = exp
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("no file produced");
            return json!({
                "ok": false,
                "error": format!("Live DXFOUT snapshot failed: {err}")
            });
        }

        let opts = PreviewOptions {
            layout: target_layout,
            mono,
            dpi,
            ..PreviewOptions::default()
        };
        let mut rendered = preview(
            &tmp_dxf.to_string_lossy(),
            &out_path.to_string_lossy(),
            &opts,
        );
        crate::dxf::summary::invalidate_cache(&tmp_dxf);
        if let Some(obj) = rendered.as_object_mut() {
            obj.insert("mode".into(), json!("dxf_preview"));
        }
        return rendered;
    }

    json!({
        "ok": false,
        "error": format!("Unsupported snapshot mode '{mode}'. Use 'dxf_preview' or 'window'.")
    })
}
