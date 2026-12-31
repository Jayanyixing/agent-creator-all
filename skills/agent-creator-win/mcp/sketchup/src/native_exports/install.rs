use super::{array, publish, LICENSE, VERSION};
use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[cfg(windows)]
const PLUGIN_DIR_NAME: &str = "ac_su_mcp";
#[cfg(not(windows))]
const PLUGIN_DIR_NAME: &str = "su_mcp";

#[cfg(windows)]
const PLUGIN_LOADER_NAME: &str = "ac_su_mcp.rb";
#[cfg(not(windows))]
const PLUGIN_LOADER_NAME: &str = "su_mcp.rb";

#[cfg(windows)]
const FILES: &[(&str, &[u8])] = &[
    (
        "ac_su_mcp/main.rb",
        include_bytes!("../../assets/bridge/su_mcp/main.rb"),
    ),
    ("ac_su_mcp/LICENSE", LICENSE.as_bytes()),
    (
        "ac_su_mcp.rb",
        include_bytes!("../../assets/bridge/ac_su_mcp.rb"),
    ),
];

#[cfg(not(windows))]
const FILES: &[(&str, &[u8])] = &[
    (
        "su_mcp/main.rb",
        include_bytes!("../../assets/bridge/su_mcp/main.rb"),
    ),
    ("su_mcp/LICENSE", LICENSE.as_bytes()),
    ("su_mcp.rb", include_bytes!("../../assets/bridge/su_mcp.rb")),
];
#[cfg(windows)]
const RBZ_NAME: &str = "ac_su_mcp.rbz";
#[cfg(not(windows))]
const RBZ_NAME: &str = "su_mcp.rbz";

#[cfg(windows)]
const RBZ: &[u8] = include_bytes!("../../assets/bridge/ac_su_mcp.rbz");
#[cfg(not(windows))]
const RBZ: &[u8] = include_bytes!("../../assets/bridge/su_mcp.rbz");

fn year(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit())
}

// An installer must not follow a redirected Plugins directory into another profile.
fn check_dir(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(format!("Not a regular directory: {}", path.display())),
        Err(e) => Err(format!("Cannot inspect '{}': {e}", path.display())),
    }
}

fn versions(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        if !entry.file_type().is_ok_and(|f| f.is_dir()) {
            continue;
        }
        if let Some(v) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.strip_prefix("SketchUp "))
            .filter(|s| year(s))
        {
            found.push(v.to_owned());
        }
    }
    found.sort();
    found
}

// Keep dry-run strictly read-only. An installed standalone binary may not have
// its assets beside it, so actual installs can materialize the embedded archive.
fn manual_archive(home: &Path, dry: bool) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(path) = env::current_exe() {
        roots.extend(path.ancestors().skip(1).take(6).map(Path::to_owned));
    }
    if let Ok(cwd) = env::current_dir() {
        roots.push(cwd);
    }
    for key in ["CODEX_HOME", "HERMES_HOME"] {
        if let Some(path) = env::var_os(key).filter(|v| !v.is_empty()) {
            roots.push(path.into());
        }
    }
    for sub in [
        ".codex",
        ".claude",
        ".gemini",
        ".gemini/config",
        ".gemini/antigravity",
        ".hermes",
    ] {
        roots.push(home.join(sub));
    }
    #[cfg(windows)]
    let cache = env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Local"))
        .join("agent-creator-win")
        .join("cache")
        .join(VERSION);
    #[cfg(not(windows))]
    let cache = home.join("Library/Caches/agent-creator-mac").join(VERSION);
    let matches = |p: &Path| {
        fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() == RBZ.len() as u64)
            && fs::read(p).is_ok_and(|v| v == RBZ)
    };
    for base in roots {
        for sub in [
            "",
            "skills/agent-creator-win/mcp/sketchup",
            "skills/agent-creator-mac/mcp/sketchup",
        ] {
            let file = base.join(sub).join("assets/bridge").join(RBZ_NAME);
            if matches(&file) {
                return Some(file);
            }
        }
    }
    for dir in cache.ancestors().take_while(|p| *p != home) {
        if dir.parent().is_none() {
            break;
        }
        check_dir(dir).ok()?;
    }
    let file = cache.join(RBZ_NAME);
    if matches(&file) || (!dry && publish(&cache, &[(RBZ_NAME, RBZ)], &[], false).is_ok()) {
        Some(file)
    } else {
        None
    }
}

fn copy_plugins(plugins: &Path, dry: bool) -> Result<&'static str, String> {
    let mut changed = Vec::new();
    for dir in [
        plugins.parent().unwrap(),
        plugins,
        &plugins.join(PLUGIN_DIR_NAME),
    ] {
        check_dir(dir)?;
    }
    let existed = plugins.join(PLUGIN_LOADER_NAME).is_file();
    for &(name, bytes) in FILES {
        let path = plugins.join(name);
        if let Ok(m) = fs::symlink_metadata(&path) {
            if !m.is_file() {
                return Err(format!("Not a regular file: {}", path.display()));
            }
            if m.len() == bytes.len() as u64 && fs::read(&path).is_ok_and(|v| v == bytes) {
                continue;
            }
        }
        changed.push((name, bytes));
    }
    if changed.is_empty() {
        return Ok("unchanged");
    }
    if dry {
        return Ok(if existed {
            "would_update"
        } else {
            "would_install"
        });
    }
    publish(plugins, &changed, &[], true)?;
    Ok(if existed { "updated" } else { "installed" })
}

/// Install or update the SU MCP Bridge Ruby extension for installed SketchUp versions.
/// On Windows, targets `%APPDATA%\SketchUp\SketchUp YYYY\SketchUp\Plugins\su_mcp`;
/// on macOS, targets `~/Library/Application Support/SketchUp YYYY/SketchUp/Plugins/su_mcp`.
/// Set `SKETCHUP_MCP_PORT` (e.g. `9879`) if port `9876` is already used by another bridge such as `sketchup-mcp-pro`.
pub(super) fn install(args: &Value) -> Result<Value, String> {
    let home = crate::win_fs::home_dir()
        .filter(|p| p.is_absolute())
        .ok_or("An absolute HOME / USERPROFILE is required")?;
    #[cfg(windows)]
    let root = {
        let appdata = env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"));
        check_dir(&appdata)?;
        let root = appdata.join("SketchUp");
        check_dir(&root)?;
        root
    };
    #[cfg(not(windows))]
    let root = {
        let root = home.join("Library/Application Support");
        check_dir(&home.join("Library"))?;
        check_dir(&root)?;
        root
    };
    let dry = args["dry_run"] == true;
    let found = versions(&root);
    let mut wanted = Vec::new();
    for v in array(args, "versions")? {
        wanted.push(
            v.as_str()
                .filter(|s| year(s))
                .ok_or("Expected four-digit SketchUp version")?
                .to_owned(),
        );
    }
    if wanted.is_empty() {
        wanted.clone_from(&found);
    }
    let mut results = Vec::new();
    let mut changed = Vec::new();
    let mut failed = Vec::new();
    for v in &wanted {
        let dir = root.join(format!("SketchUp {v}"));
        if !found.contains(v) {
            results.push(json!({"version":v,"status":"skipped","reason":format!("{} not found (open SketchUp {v} at least once).",dir.display())}));
            continue;
        }
        let plugins = dir.join("SketchUp/Plugins");
        let mut item = json!({"version":v,"plugins_dir":plugins});
        match copy_plugins(&plugins, dry) {
            Ok(status) => {
                item["status"] = json!(status);
                if status != "unchanged" {
                    changed.push(v.as_str());
                }
            }
            Err(e) => {
                item["status"] = json!("error");
                item["error"] = json!(e);
                failed.push(v.as_str());
            }
        }
        results.push(item);
    }
    let list = changed.join(", ");
    let mut note = if !changed.is_empty() && dry {
        format!("Dry run: would install/update for SketchUp {list}. Call again with dry_run=false, then fully quit and reopen SketchUp.")
    } else if !changed.is_empty() {
        format!("Bridge copied for SketchUp {list}. Fully quit and reopen SketchUp; check Extensions > SU MCP Bridge > Status.")
    } else if found.is_empty() {
        "No SketchUp version that has been opened at least once was found on this machine.".into()
    } else {
        "Nothing changed.".into()
    };
    if !failed.is_empty() {
        note.push_str(&format!(" Errors for SketchUp {} (see the error field); you can install rbz_path manually via Extension Manager.",failed.join(", ")));
    }
    Ok(
        json!({"dry_run":dry,"sketchup_root":root,"results":results,"rbz_path":manual_archive(&home,dry),"note":note}),
    )
}
