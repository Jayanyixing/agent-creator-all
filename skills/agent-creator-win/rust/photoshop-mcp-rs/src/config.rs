//! Runtime configuration and binary/upstream discovery for `photoshop-mcp-rs`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::win_fs;

#[cfg(unix)]
pub(crate) fn is_executable_file(path: &Path) -> bool {
    use std::ffi::{c_char, c_int, CString};
    use std::os::unix::ffi::OsStrExt;

    extern "C" {
        fn access(path: *const c_char, amode: c_int) -> c_int;
    }

    const X_OK: c_int = 1;

    if !path.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return false;
    }
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { access(c_path.as_ptr(), X_OK) == 0 }
}

#[cfg(windows)]
pub(crate) fn is_executable_file(path: &Path) -> bool {
    if !win_fs::is_executable_file(path) {
        return false;
    }
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("exe" | "com" | "cmd" | "bat")
    )
}

#[cfg(windows)]
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    const VERBATIM_PREFIX: &[u16] = &[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    const UNC_TAG: &[u8; 4] = b"UNC\\";

    if wide.len() >= 8
        && wide[..4] == *VERBATIM_PREFIX
        && wide[4..8]
            .iter()
            .zip(UNC_TAG.iter())
            .all(|(&a, &b)| a < 128 && (a as u8).eq_ignore_ascii_case(&b))
    {
        let mut out = Vec::with_capacity(wide.len() - 6);
        out.push(b'\\' as u16);
        out.push(b'\\' as u16);
        out.extend_from_slice(&wide[8..]);
        return PathBuf::from(OsString::from_wide(&out));
    }
    if wide.len() >= 6
        && wide[..4] == *VERBATIM_PREFIX
        && wide[4] < 128
        && (wide[4] as u8).is_ascii_alphabetic()
        && wide[5] == b':' as u16
    {
        return PathBuf::from(OsString::from_wide(&wide[4..]));
    }
    path
}

fn canonicalize_clean(path: &Path) -> PathBuf {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        strip_verbatim_prefix(resolved)
    }
    #[cfg(not(windows))]
    {
        resolved
    }
}

pub const FULL_VERSION: &str = env!("PHOTOSHOP_MCP_FULL_VERSION");
pub const GIT_SHA: &str = env!("PHOTOSHOP_MCP_GIT_SHA");

const UPSTREAM_REL: &str = "mcp/photoshop/node_modules/@alisaitteke/photoshop-mcp/dist/index.js";
#[cfg(windows)]
const WIN_COM_UPSTREAM_REL: &str = "mcp/photoshop/win_ps_com_mcp.py";

#[derive(Debug, Clone)]
pub struct McpConfig {
    pub upstream_path: Option<PathBuf>,
    pub upstream_explicit: bool,
    pub node_override: Option<PathBuf>,
    pub python_override: Option<PathBuf>,
    pub visual_enabled: bool,
    pub upstream_timeout: Duration,
    pub queue_wait_limit: Duration,
}

fn absolutize_explicit_path(p: PathBuf) -> PathBuf {
    if p.is_absolute() {
        p
    } else {
        env::current_dir().map(|cwd| cwd.join(&p)).unwrap_or(p)
    }
}

impl McpConfig {
    pub fn resolve(upstream_override: Option<PathBuf>) -> Self {
        let env_upstream = env::var("PHOTOSHOP_MCP_UPSTREAM")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| win_fs::expand_home(&s));

        let (upstream_path, upstream_explicit) = if let Some(p) = upstream_override.or(env_upstream)
        {
            (Some(absolutize_explicit_path(p)), true)
        } else {
            (discover_upstream_script(), false)
        };

        let node_override = env::var("PHOTOSHOP_MCP_NODE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| absolutize_explicit_path(win_fs::expand_home(&s)));

        let python_override = env::var("PHOTOSHOP_MCP_PYTHON")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| absolutize_explicit_path(win_fs::expand_home(&s)));

        let visual_enabled = env::var("PSMCP_VISUAL")
            .map(|v| v.trim() != "0")
            .unwrap_or(true);

        let upstream_timeout = env::var("PHOTOSHOP_MCP_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|ms| Duration::from_millis(ms.clamp(100, 3_600_000)))
            .unwrap_or_else(|| {
                let secs = env::var("PHOTOSHOP_MCP_TIMEOUT")
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(120)
                    .clamp(1, 3600);
                Duration::from_secs(secs)
            });

        let queue_wait_limit = env::var("PHOTOSHOP_MCP_QUEUE_WAIT_MS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|ms| Duration::from_millis(ms.clamp(10, 600_000)))
            .unwrap_or_else(|| Duration::from_secs(30));

        Self {
            upstream_path,
            upstream_explicit,
            node_override,
            python_override,
            visual_enabled,
            upstream_timeout,
            queue_wait_limit,
        }
    }
}

fn normalize_path_seps(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let mut out = PathBuf::new();
        for c in p.components() {
            out.push(c.as_os_str());
        }
        out
    }
    #[cfg(not(windows))]
    {
        p
    }
}

fn collect_skill_candidates(rel: &str) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let skill_dirs = if cfg!(windows) {
        ["skills/agent-creator-win", "skills/agent-creator-mac"]
    } else {
        ["skills/agent-creator-mac", "skills/agent-creator-win"]
    };

    if let Ok(exe) = env::current_exe() {
        let resolved = canonicalize_clean(&exe);
        let mut cur = resolved.parent();
        for _ in 0..10 {
            let Some(dir) = cur else { break };
            candidates.push(normalize_path_seps(dir.join(rel)));
            for skill_dir in skill_dirs {
                candidates.push(normalize_path_seps(dir.join(skill_dir).join(rel)));
            }
            cur = dir.parent();
        }
    }

    for key in ["CODEX_HOME", "HERMES_HOME"] {
        if let Ok(profile) = env::var(key) {
            let trimmed = profile.trim();
            if trimmed.is_empty() {
                continue;
            }
            let base = PathBuf::from(trimmed);
            for skill_dir in skill_dirs {
                candidates.push(normalize_path_seps(base.join(skill_dir).join(rel)));
            }
        }
    }

    if let Some(h) = win_fs::home_dir() {
        for skill_dir in skill_dirs {
            for prefix in [
                ".codex",
                ".claude",
                ".gemini/antigravity",
                ".gemini/config",
                ".gemini",
                ".hermes",
            ] {
                candidates.push(normalize_path_seps(
                    h.join(prefix).join(skill_dir).join(rel),
                ));
            }
        }
    }

    if let Ok(cwd) = env::current_dir() {
        let mut cur = Some(cwd.as_path());
        for _ in 0..4 {
            let Some(dir) = cur else { break };
            for skill_dir in skill_dirs {
                candidates.push(normalize_path_seps(dir.join(skill_dir).join(rel)));
            }
            candidates.push(normalize_path_seps(dir.join(rel)));
            cur = dir.parent();
        }
    }

    candidates
}

/// Auto-discover the upstream Photoshop MCP entry script from binary location,
/// client skill directories, or current working directory.
/// On Windows, prefers the zero-Node COM backend (`mcp/photoshop/win_ps_com_mcp.py`)
/// if present, falling back to `@alisaitteke/photoshop-mcp/dist/index.js`.
pub fn discover_upstream_script() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(py_com) = collect_skill_candidates(WIN_COM_UPSTREAM_REL)
            .into_iter()
            .find(|p| p.is_file())
        {
            return Some(py_com);
        }
    }

    collect_skill_candidates(UPSTREAM_REL)
        .into_iter()
        .find(|p| p.is_file())
}

/// Locate an installed Adobe Photoshop executable (Windows) or app bundle (macOS).
#[allow(dead_code)]
pub fn discover_photoshop_app() -> Option<PathBuf> {
    for key in ["PHOTOSHOP_BIN", "PHOTOSHOP_EXE"] {
        if let Ok(val) = env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                let p = absolutize_explicit_path(win_fs::expand_home(trimmed));
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }

    #[cfg(windows)]
    {
        let mut roots: Vec<PathBuf> = Vec::new();
        for key in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Ok(v) = env::var(key) {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    roots.push(PathBuf::from(trimmed).join("Adobe"));
                }
            }
        }
        for fallback in [r"C:\Program Files\Adobe", r"C:\Program Files (x86)\Adobe"] {
            let p = PathBuf::from(fallback);
            if !roots.contains(&p) {
                roots.push(p);
            }
        }

        let mut matches: Vec<(String, PathBuf)> = Vec::new();
        for adobe_dir in roots {
            let Ok(entries) = fs::read_dir(&adobe_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.to_ascii_lowercase().starts_with("adobe photoshop") {
                    continue;
                }
                let exe = path.join("Photoshop.exe");
                if exe.is_file() {
                    matches.push((name.to_ascii_lowercase(), exe));
                }
            }
        }
        matches.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some((_, exe)) = matches.into_iter().next() {
            return Some(exe);
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        let apps = Path::new("/Applications");
        let Ok(entries) = fs::read_dir(apps) else {
            return None;
        };
        let mut matches: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.to_ascii_lowercase().starts_with("adobe photoshop") {
                continue;
            }
            let bundle = path.join(format!("{name}.app"));
            if bundle.exists() {
                matches.push((name.to_ascii_lowercase(), bundle));
            }
        }
        matches.sort_by(|a, b| b.0.cmp(&a.0));
        matches.into_iter().next().map(|(_, p)| p)
    }

    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        None
    }
}

/// Locate a Node.js executable, honoring explicit override first.
pub fn find_node_binary(override_path: Option<&PathBuf>) -> Option<PathBuf> {
    if let Some(p) = override_path {
        let abs = absolutize_explicit_path(p.clone());
        if is_executable_file(&abs) {
            return Some(abs);
        }
        return None;
    }

    if let Ok(explicit) = env::var("PHOTOSHOP_MCP_NODE") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let abs = absolutize_explicit_path(win_fs::expand_home(trimmed));
            return if is_executable_file(&abs) {
                Some(abs)
            } else {
                None
            };
        }
    }

    if let Ok(path_var) = env::var("PATH") {
        #[cfg(windows)]
        let names = ["node.exe", "node.cmd", "node.bat"];
        #[cfg(not(windows))]
        let names = ["node"];

        for dir in env::split_paths(&path_var) {
            for name in names {
                let cand = dir.join(name);
                if is_executable_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }

    let mut fallbacks: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        for key in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Ok(v) = env::var(key) {
                let t = v.trim();
                if !t.is_empty() {
                    fallbacks.push(PathBuf::from(t).join("nodejs").join("node.exe"));
                }
            }
        }
        fallbacks.push(PathBuf::from(r"C:\Program Files\nodejs\node.exe"));
        fallbacks.push(PathBuf::from(r"C:\Program Files (x86)\nodejs\node.exe"));
        if let Ok(local) = env::var("LOCALAPPDATA") {
            let t = local.trim();
            if !t.is_empty() {
                fallbacks.push(
                    PathBuf::from(t)
                        .join("Programs")
                        .join("nodejs")
                        .join("node.exe"),
                );
            }
        }
        if let Ok(appdata) = env::var("APPDATA") {
            let t = appdata.trim();
            if !t.is_empty() {
                fallbacks.push(
                    PathBuf::from(t)
                        .join("nvm")
                        .join("current")
                        .join("node.exe"),
                );
            }
        }
        if let Ok(pd) = env::var("ProgramData") {
            let t = pd.trim();
            if !t.is_empty() {
                fallbacks.push(
                    PathBuf::from(t)
                        .join("chocolatey")
                        .join("bin")
                        .join("node.exe"),
                );
            }
        }
        if let Some(h) = win_fs::home_dir() {
            fallbacks.push(h.join(".local/bin/node.exe"));
            fallbacks.push(h.join("nodejs/node.exe"));
            fallbacks.push(h.join("scoop/shims/node.exe"));
            fallbacks.push(h.join(".volta/bin/node.exe"));
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(h) = win_fs::home_dir() {
            fallbacks.push(h.join(".local/bin/node"));
            fallbacks.push(h.join("nodejs/bin/node"));
        }
        fallbacks.push(PathBuf::from("/opt/homebrew/bin/node"));
        fallbacks.push(PathBuf::from("/usr/local/bin/node"));
        fallbacks.push(PathBuf::from(
            "/Applications/ChatGPT.app/Contents/Resources/node",
        ));
    }

    fallbacks.into_iter().find(|p| is_executable_file(p))
}

#[cfg(windows)]
fn is_windowsapps_stub(path: &Path) -> bool {
    path.to_string_lossy()
        .to_ascii_lowercase()
        .contains(r"\microsoft\windowsapps\")
}

#[cfg(windows)]
fn probe_python_args(bin: &Path, args: &[&str]) -> bool {
    Command::new(bin)
        .args(args)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Locate a Python executable (plus optional launcher prefix args such as `["-3.12"]`),
/// honoring `PHOTOSHOP_MCP_PYTHON` override first.
pub fn find_python_binary(override_path: Option<&PathBuf>) -> Option<(PathBuf, Vec<String>)> {
    if let Some(p) = override_path {
        let abs = absolutize_explicit_path(p.clone());
        if is_executable_file(&abs) {
            return Some((abs, Vec::new()));
        }
        return None;
    }

    if let Ok(explicit) = env::var("PHOTOSHOP_MCP_PYTHON") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let abs = absolutize_explicit_path(win_fs::expand_home(trimmed));
            return if is_executable_file(&abs) {
                Some((abs, Vec::new()))
            } else {
                None
            };
        }
    }

    #[cfg(windows)]
    {
        // 1. Prefer Windows Python Launcher (`py.exe -3.12`, then `py.exe -3`).
        let mut py_launchers: Vec<PathBuf> = Vec::new();
        if let Ok(path_var) = env::var("PATH") {
            for dir in env::split_paths(&path_var) {
                let cand = dir.join("py.exe");
                if is_executable_file(&cand) && !py_launchers.contains(&cand) {
                    py_launchers.push(cand);
                }
            }
        }
        if let Ok(sys_root) = env::var("SystemRoot") {
            let t = sys_root.trim();
            if !t.is_empty() {
                let cand = PathBuf::from(t).join("py.exe");
                if is_executable_file(&cand) && !py_launchers.contains(&cand) {
                    py_launchers.push(cand);
                }
            }
        }
        let win_py = PathBuf::from(r"C:\Windows\py.exe");
        if is_executable_file(&win_py) && !py_launchers.contains(&win_py) {
            py_launchers.push(win_py);
        }
        if let Ok(local) = env::var("LOCALAPPDATA") {
            let t = local.trim();
            if !t.is_empty() {
                let cand = PathBuf::from(t)
                    .join("Programs")
                    .join("Python")
                    .join("Launcher")
                    .join("py.exe");
                if is_executable_file(&cand) && !py_launchers.contains(&cand) {
                    py_launchers.push(cand);
                }
            }
        }
        for py in py_launchers {
            if probe_python_args(&py, &["-3.12"]) {
                return Some((py, vec!["-3.12".to_string()]));
            }
            if probe_python_args(&py, &["-3"]) {
                return Some((py, vec!["-3".to_string()]));
            }
        }

        // 2. Real python.exe / python3.exe on PATH (skipping Microsoft Store stubs).
        if let Ok(path_var) = env::var("PATH") {
            for dir in env::split_paths(&path_var) {
                for name in ["python.exe", "python3.exe"] {
                    let cand = dir.join(name);
                    if is_executable_file(&cand) && !is_windowsapps_stub(&cand) {
                        return Some((cand, Vec::new()));
                    }
                }
            }
        }

        // 3. Common Windows Python installation directories.
        let mut fallbacks: Vec<PathBuf> = Vec::new();
        if let Ok(local) = env::var("LOCALAPPDATA") {
            let t = local.trim();
            if !t.is_empty() {
                for ver in ["Python312", "Python313", "Python311", "Python310"] {
                    fallbacks.push(
                        PathBuf::from(t)
                            .join("Programs")
                            .join("Python")
                            .join(ver)
                            .join("python.exe"),
                    );
                }
            }
        }
        for ver in ["Python312", "Python313", "Python311", "Python310"] {
            fallbacks.push(PathBuf::from(format!(r"C:\{ver}\python.exe")));
            fallbacks.push(PathBuf::from(format!(r"C:\Program Files\{ver}\python.exe")));
        }
        if let Some(h) = win_fs::home_dir() {
            fallbacks.push(h.join("scoop/shims/python.exe"));
        }
        fallbacks
            .into_iter()
            .find(|p| is_executable_file(p))
            .map(|p| (p, Vec::new()))
    }

    #[cfg(not(windows))]
    {
        if let Ok(path_var) = env::var("PATH") {
            for dir in env::split_paths(&path_var) {
                for name in ["python3", "python"] {
                    let cand = dir.join(name);
                    if is_executable_file(&cand) {
                        return Some((cand, Vec::new()));
                    }
                }
            }
        }
        for f in [
            "/opt/homebrew/bin/python3",
            "/usr/local/bin/python3",
            "/usr/bin/python3",
            "/usr/bin/python",
        ] {
            let p = PathBuf::from(f);
            if is_executable_file(&p) {
                return Some((p, Vec::new()));
            }
        }
        None
    }
}

/// Locate `ac-tools` binary for offline `photoshop_audit_psd`:
/// 1. `AC_TOOLS_BIN` env var (if set & non-empty)
/// 2. Sibling `../ac-tools/dist/ac-tools[.exe]` relative to executable
/// 3. `~/.local/bin/ac-tools[.exe]`
/// 4. `ac-tools[.exe]` on `PATH`
pub fn find_ac_tools_binary() -> Result<PathBuf, String> {
    if let Ok(explicit) = env::var("AC_TOOLS_BIN") {
        let trimmed = explicit.trim();
        if win_fs::is_dir_like_path(trimmed) {
            return Err(format!(
                "AC_TOOLS_BIN is set to an invalid path: '{explicit}'"
            ));
        }
        let p = win_fs::expand_home(trimmed);
        if is_executable_file(&p) {
            let abs = absolutize_explicit_path(p);
            return Ok(canonicalize_clean(&abs));
        }
        if p.is_file() {
            return Err(format!(
                "AC_TOOLS_BIN is set to '{}' but the file is not executable",
                p.display()
            ));
        }
        return Err(format!(
            "AC_TOOLS_BIN is set to '{}' but the file does not exist",
            p.display()
        ));
    }

    #[cfg(windows)]
    let bin_name = "ac-tools.exe";
    #[cfg(not(windows))]
    let bin_name = "ac-tools";

    if let Ok(exe) = env::current_exe() {
        let resolved = canonicalize_clean(&exe);
        let mut cur = resolved.parent();
        for _ in 0..10 {
            let Some(dir) = cur else { break };
            for rel in [
                format!("ac-tools/dist/{bin_name}"),
                format!("rust/ac-tools/dist/{bin_name}"),
                format!("skills/agent-creator-win/rust/ac-tools/dist/{bin_name}"),
                format!("skills/agent-creator-mac/rust/ac-tools/dist/{bin_name}"),
            ] {
                let cand = dir.join(rel);
                if is_executable_file(&cand) {
                    return Ok(cand);
                }
            }
            cur = dir.parent();
        }
    }

    if let Some(home) = win_fs::home_dir() {
        let cand = home.join(".local/bin").join(bin_name);
        if is_executable_file(&cand) {
            return Ok(cand);
        }
    }

    if let Ok(cwd) = env::current_dir() {
        let mut cur = Some(cwd.as_path());
        for _ in 0..4 {
            let Some(dir) = cur else { break };
            for rel in [
                format!("skills/agent-creator-win/rust/ac-tools/dist/{bin_name}"),
                format!("skills/agent-creator-mac/rust/ac-tools/dist/{bin_name}"),
                format!("rust/ac-tools/dist/{bin_name}"),
                format!("ac-tools/dist/{bin_name}"),
            ] {
                let cand = dir.join(rel);
                if is_executable_file(&cand) {
                    return Ok(cand);
                }
            }
            cur = dir.parent();
        }
    }

    if let Ok(path_var) = env::var("PATH") {
        #[cfg(windows)]
        let path_names = ["ac-tools.exe", "ac-tools.cmd", "ac-tools.bat"];
        #[cfg(not(windows))]
        let path_names = ["ac-tools"];

        for dir in env::split_paths(&path_var) {
            for name in path_names {
                let cand = dir.join(name);
                if is_executable_file(&cand) {
                    return Ok(cand);
                }
            }
        }
    }

    Err(format!(
        "ac-tools binary not found (checked AC_TOOLS_BIN, sibling ../ac-tools/dist/{bin_name}, ~/.local/bin/{bin_name}, PATH)"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_executable_extension_check_works() {
        let td = tempfile::TempDir::new().unwrap();
        let plain = td.path().join("plain_script");
        fs::write(&plain, "echo hi\n").unwrap();
        assert!(!is_executable_file(&plain));

        #[cfg(windows)]
        {
            let cmd = td.path().join("tool.cmd");
            fs::write(&cmd, "@echo off\r\n").unwrap();
            assert!(is_executable_file(&cmd));

            let py = td.path().join("server.py");
            fs::write(&py, "print(1)\n").unwrap();
            assert!(!is_executable_file(&py));
        }
    }

    #[cfg(windows)]
    #[test]
    fn strip_verbatim_prefix_handles_drive_and_unc() {
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"\\?\C:\Users\test\tool.exe")),
            PathBuf::from(r"C:\Users\test\tool.exe")
        );
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share\tool.exe")),
            PathBuf::from(r"\\server\share\tool.exe")
        );
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"C:\plain\path.exe")),
            PathBuf::from(r"C:\plain\path.exe")
        );
    }

    #[cfg(windows)]
    #[test]
    fn discovers_windows_com_upstream_and_python_binary() {
        let up = discover_upstream_script()
            .expect("should auto-discover mcp/photoshop/win_ps_com_mcp.py on Windows");
        assert!(
            up.ends_with(Path::new("mcp").join("photoshop").join("win_ps_com_mcp.py")),
            "unexpected upstream path: {}",
            up.display()
        );
        let (py_bin, _args) =
            find_python_binary(None).expect("should find Python launcher or python.exe on Windows");
        assert!(is_executable_file(&py_bin));
    }
}
