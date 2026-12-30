//! Runtime configuration and binary/upstream discovery for `photoshop-mcp-rs`.

use std::env;
use std::ffi::{c_char, c_int, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

extern "C" {
    fn access(path: *const c_char, amode: c_int) -> c_int;
}

const X_OK: c_int = 1;

pub(crate) fn is_executable_file(path: &Path) -> bool {
    if !path.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return false;
    }
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { access(c_path.as_ptr(), X_OK) == 0 }
}

fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        if let Ok(home) = env::var("HOME") {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = raw.strip_prefix("~/") {
        if let Ok(home) = env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
}

pub const FULL_VERSION: &str = env!("PHOTOSHOP_MCP_FULL_VERSION");
pub const GIT_SHA: &str = env!("PHOTOSHOP_MCP_GIT_SHA");

const UPSTREAM_REL: &str = "mcp/photoshop/node_modules/@alisaitteke/photoshop-mcp/dist/index.js";

#[derive(Debug, Clone)]
pub struct McpConfig {
    pub upstream_path: Option<PathBuf>,
    pub upstream_explicit: bool,
    pub node_override: Option<PathBuf>,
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
            .map(|s| expand_tilde(&s));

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
            .map(|s| absolutize_explicit_path(expand_tilde(&s)));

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
            visual_enabled,
            upstream_timeout,
            queue_wait_limit,
        }
    }
}

/// Auto-discover `@alisaitteke/photoshop-mcp/dist/index.js` from binary location,
/// client skill directories, or current working directory.
pub fn discover_upstream_script() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(exe) = env::current_exe() {
        let resolved = exe.canonicalize().unwrap_or(exe);
        let mut cur = resolved.parent();
        for _ in 0..6 {
            let Some(dir) = cur else { break };
            candidates.push(dir.join(UPSTREAM_REL));
            candidates.push(dir.join("skills/agent-creator-mac").join(UPSTREAM_REL));
            cur = dir.parent();
        }
    }

    for key in ["CODEX_HOME", "HERMES_HOME"] {
        if let Ok(profile) = env::var(key) {
            let trimmed = profile.trim();
            if trimmed.is_empty() {
                continue;
            }
            candidates.push(
                PathBuf::from(trimmed)
                    .join("skills/agent-creator-mac")
                    .join(UPSTREAM_REL),
            );
        }
    }

    if let Ok(home) = env::var("HOME") {
        let h = PathBuf::from(home);
        for rel in [
            ".codex/skills/agent-creator-mac",
            ".claude/skills/agent-creator-mac",
            ".gemini/antigravity/skills/agent-creator-mac",
            ".gemini/config/skills/agent-creator-mac",
            ".gemini/skills/agent-creator-mac",
            ".hermes/skills/agent-creator-mac",
        ] {
            candidates.push(h.join(rel).join(UPSTREAM_REL));
        }
    }

    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd.join("skills/agent-creator-mac").join(UPSTREAM_REL));
        candidates.push(cwd.join(UPSTREAM_REL));
    }

    candidates.into_iter().find(|p| p.is_file())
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
            let abs = absolutize_explicit_path(expand_tilde(trimmed));
            return if is_executable_file(&abs) {
                Some(abs)
            } else {
                None
            };
        }
    }

    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join("node");
            if is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }

    let home = env::var("HOME").unwrap_or_default();
    let fallbacks = [
        format!("{home}/.local/bin/node"),
        format!("{home}/nodejs/bin/node"),
        "/opt/homebrew/bin/node".to_string(),
        "/usr/local/bin/node".to_string(),
        "/Applications/ChatGPT.app/Contents/Resources/node".to_string(),
    ];
    for f in fallbacks {
        let p = PathBuf::from(f);
        if is_executable_file(&p) {
            return Some(p);
        }
    }
    None
}

/// Locate `ac-tools` binary for offline `photoshop_audit_psd`:
/// 1. `AC_TOOLS_BIN` env var (if set & non-empty)
/// 2. Sibling `../ac-tools/dist/ac-tools` relative to executable
/// 3. `~/.local/bin/ac-tools`
/// 4. `ac-tools` on `PATH`
pub fn find_ac_tools_binary() -> Result<PathBuf, String> {
    if let Ok(explicit) = env::var("AC_TOOLS_BIN") {
        let trimmed = explicit.trim();
        let is_dir_like = trimmed.is_empty()
            || trimmed.ends_with('/')
            || trimmed.ends_with("/.")
            || trimmed.ends_with("/..")
            || matches!(trimmed, "." | "..");
        if is_dir_like {
            return Err(format!(
                "AC_TOOLS_BIN is set to an invalid path: '{explicit}'"
            ));
        }
        let p = expand_tilde(trimmed);
        if is_executable_file(&p) {
            let abs = absolutize_explicit_path(p);
            return Ok(abs.canonicalize().unwrap_or(abs));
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

    if let Ok(exe) = env::current_exe() {
        let resolved = exe.canonicalize().unwrap_or(exe);
        let mut cur = resolved.parent();
        for _ in 0..5 {
            let Some(dir) = cur else { break };
            for rel in ["ac-tools/dist/ac-tools", "rust/ac-tools/dist/ac-tools"] {
                let cand = dir.join(rel);
                if is_executable_file(&cand) {
                    return Ok(cand);
                }
            }
            cur = dir.parent();
        }
    }

    if let Ok(home) = env::var("HOME") {
        let cand = PathBuf::from(home).join(".local/bin/ac-tools");
        if is_executable_file(&cand) {
            return Ok(cand);
        }
    }

    if let Ok(cwd) = env::current_dir() {
        for rel in [
            "skills/agent-creator-mac/rust/ac-tools/dist/ac-tools",
            "rust/ac-tools/dist/ac-tools",
        ] {
            let cand = cwd.join(rel);
            if is_executable_file(&cand) {
                return Ok(cand);
            }
        }
    }

    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join("ac-tools");
            if is_executable_file(&cand) {
                return Ok(cand);
            }
        }
    }

    Err(
        "ac-tools binary not found (checked AC_TOOLS_BIN, sibling ../ac-tools/dist/ac-tools, ~/.local/bin/ac-tools, PATH)"
            .to_string(),
    )
}
