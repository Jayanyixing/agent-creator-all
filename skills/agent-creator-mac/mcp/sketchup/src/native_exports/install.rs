use super::{array, publish, LICENSE, VERSION};
use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const FILES: &[(&str, &[u8])] = &[
    (
        "su_mcp/main.rb",
        include_bytes!("../../assets/bridge/su_mcp/main.rb"),
    ),
    ("su_mcp/LICENSE", LICENSE.as_bytes()),
    ("su_mcp.rb", include_bytes!("../../assets/bridge/su_mcp.rb")),
];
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
    let cache = home.join("Library/Caches/agent-creator-mac").join(VERSION);
    let matches = |p: &Path| {
        fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() == RBZ.len() as u64)
            && fs::read(p).is_ok_and(|v| v == RBZ)
    };
    for base in roots {
        for sub in ["", "skills/agent-creator-mac/mcp/sketchup"] {
            let file = base.join(sub).join("assets/bridge/su_mcp.rbz");
            if matches(&file) {
                return Some(file);
            }
        }
    }
    for dir in cache.ancestors().take_while(|p| *p != home) {
        check_dir(dir).ok()?;
    }
    let file = cache.join("su_mcp.rbz");
    if matches(&file) || (!dry && publish(&cache, &[("su_mcp.rbz", RBZ)], &[], false).is_ok()) {
        Some(file)
    } else {
        None
    }
}

fn copy_plugins(plugins: &Path, dry: bool) -> Result<&'static str, String> {
    let mut changed = Vec::new();
    for dir in [plugins.parent().unwrap(), plugins, &plugins.join("su_mcp")] {
        check_dir(dir)?;
    }
    let existed = plugins.join("su_mcp.rb").is_file();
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

pub(super) fn install(args: &Value) -> Result<Value, String> {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("An absolute HOME is required")?;
    let root = home.join("Library/Application Support");
    check_dir(&home.join("Library"))?;
    check_dir(&root)?;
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
