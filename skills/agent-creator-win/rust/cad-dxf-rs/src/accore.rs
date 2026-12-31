//! Pure native Rust Headless `AcCoreConsole` engine (macOS & Windows).
//!
//! Matches `accore.py` & `server.py` 100%:
//! - Isolated pure-ASCII scratch dir (`cwd=wdir`, zero `.log` pollution)
//! - Sibling asset staging (symlink on Unix; hard_link/copy on Windows, up to 256 siblings)
//! - Process-tree timeout cleanup (POSIX `setsid` + `killpg`; Windows Job Object)
//! - `PRELUDE_MAC` (NEVER `vl-load-com` on macOS!), UTF-8 BOM on `job.lsp`, `CADMCP|` sentinel
//! - `READBACK_LISP` verification (`verify=true`) and atomic file replacement

use std::collections::HashSet;
use std::env;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "../../console_io.rs"]
mod console_io;
#[path = "../../paths.rs"]
mod paths;

pub fn canonicalize_strict(path: &Path) -> std::io::Result<PathBuf> {
    paths::canonicalize_strict(path)
}

pub fn resolve_output_parent(path: &Path) -> std::io::Result<PathBuf> {
    paths::resolve_output_parent(path)
}

use regex::Regex;
use serde_json::{json, Map, Value};
use tempfile::Builder;

use crate::dxf::model::{blank_dxf_bytes, DXF_VERSIONS};
use crate::live;
use crate::win_fs;
use crate::worker;

pub const ACCORE_ENV: &str = "CAD_ACCORECONSOLE";
pub const ACCORE_ENV_ALT: &str = "ACCORECONSOLE_BIN";
pub const WORKDIR_ENV: &str = "CAD_WORKDIR";
pub const SENTINEL: &str = "CADMCP|";
pub const MAX_TIMEOUT: u64 = 3600;
pub const DXF_PRECISION: &str = "16";
pub const DWG_VERSIONS: &[&str] = &["R14", "2000", "2004", "2007", "2010", "2013", "2018"];

/// Exact 6-byte binary DWG header magic for each supported `dwg_version`.
pub fn expected_dwg_magic(dwg_version: &str) -> Option<&'static str> {
    match dwg_version.trim().to_ascii_uppercase().as_str() {
        "R14" => Some("AC1014"),
        "2000" | "R2000" => Some("AC1015"),
        "2004" | "R2004" => Some("AC1018"),
        "2007" | "R2007" => Some("AC1021"),
        "2010" | "R2010" => Some("AC1024"),
        "2013" | "R2013" => Some("AC1027"),
        "2018" | "R2018" => Some("AC1032"),
        _ => None,
    }
}

fn format_prelude_mac(gdir: &str, in_name: &str, out_name: &str, save_flag: &str) -> String {
    format!(
        "(setvar \"FILEDIA\" 0)\n\
         (setvar \"CMDDIA\" 0)\n\
         (setq cad-dir \"{gdir}/\")\n\
         (setq cad-in  \"{gdir}/{in_name}\")\n\
         (setq cad-out \"{gdir}/{out_name}\")\n\
         (setq cad-save {save_flag})\n\
         (defun cad-emit (s)\n\
           (setq s (if (= (type s) 'STR) s (vl-princ-to-string s)))\n\
           (setq s (vl-string-translate (strcat (chr 10) (chr 13)) \"  \" s))\n\
           (princ (strcat (chr 10) \"CADMCP|\" s (chr 10))))\n"
    )
}

const EPILOGUE: &str = r#"
(if cad-save
  (if (= (strcase "{ver}") "DXF")
    (command "_.SAVEAS" "DXF" "{prec}" cad-out)
    (command "_.SAVEAS" "{ver}" cad-out)))
(princ (strcat (chr 10) "CADMCP|__DONE__" (chr 10)))
"#;

const READBACK_LISP: &str = r#"
(princ (strcat "\n__CAD_INSUNITS=" (itoa (getvar "INSUNITS")) "\n"))
(princ (strcat "\n__CAD_TOTAL=" (itoa (if (setq _ss (ssget "_X")) (sslength _ss) 0)) "\n"))
(princ (strcat "\n__CAD_MODEL=" (itoa (if (setq _ss (ssget "_X" '((410 . "Model")))) (sslength _ss) 0)) "\n"))
(setq _lcnt 0)
(foreach _p (dictsearch (namedobjdict) "ACAD_LAYOUT")
  (if (= (car _p) 3)
    (progn
      (setq _lcnt (1+ _lcnt))
      (princ (strcat "\n__CAD_LAYOUT=" (cdr _p) "\n")))))
(princ (strcat "\n__CAD_LAYOUT_COUNT=" (itoa _lcnt) "\n"))
"#;

pub fn default_encoding() -> &'static str {
    if cfg!(target_os = "windows") {
        "utf-16-le"
    } else {
        "utf-8"
    }
}

pub fn lisp_escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

pub(crate) fn lisp_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    let raw = raw.replace('\\', "/");
    lisp_escape(&raw)
}

#[cfg(all(test, unix))]
#[test]
fn posix_lisp_path_preserves_literal_backslashes() {
    assert_eq!(lisp_path(Path::new("/a\\b/\"\r\n")), r#"/a\\b/\"\r\n"#);
}

pub fn expand_path(raw: &str) -> PathBuf {
    win_fs::expand_home(raw)
}

fn is_executable_file(p: &Path) -> bool {
    win_fs::is_executable_file(p)
}

/// Locate AcCoreConsole (`CAD_ACCORECONSOLE` / `ACCORECONSOLE_BIN` -> OS default install path).
pub fn find_accoreconsole() -> Result<String, String> {
    for env_name in [ACCORE_ENV, ACCORE_ENV_ALT] {
        if let Ok(override_val) = env::var(env_name) {
            if !override_val.is_empty() {
                let p = expand_path(&override_val);
                if !is_executable_file(&p) {
                    return Err(format!(
                        "{env_name}={override_val} is not an executable file"
                    ));
                }
                return Ok(p.to_string_lossy().into_owned());
            }
        }
    }

    let mut candidates: Vec<String> = Vec::new();
    #[cfg(windows)]
    {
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
        for autodesk_dir in roots {
            if let Ok(rd) = fs::read_dir(&autodesk_dir) {
                for ver_entry in rd.flatten() {
                    let vname = ver_entry.file_name().to_string_lossy().into_owned();
                    if !vname.to_ascii_lowercase().starts_with("autocad ") {
                        continue;
                    }
                    let bin = ver_entry.path().join("accoreconsole.exe");
                    if is_executable_file(&bin) {
                        candidates.push(bin.to_string_lossy().into_owned());
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(autodesk_dir) = fs::read_dir("/Applications/Autodesk") {
            for ver_entry in autodesk_dir.flatten() {
                let vname = ver_entry.file_name().to_string_lossy().into_owned();
                if !vname.starts_with("AutoCAD ") {
                    continue;
                }
                if let Ok(inner) = fs::read_dir(ver_entry.path()) {
                    for app_entry in inner.flatten() {
                        let aname = app_entry.file_name().to_string_lossy().into_owned();
                        if aname.starts_with("AutoCAD ") && aname.ends_with(".app") {
                            let bin = app_entry.path().join(
                                "Contents/Helpers/AcCoreConsole.app/Contents/MacOS/AcCoreConsole",
                            );
                            if is_executable_file(&bin) {
                                candidates.push(bin.to_string_lossy().into_owned());
                            }
                        }
                    }
                }
            }
        }
    }

    candidates.sort();
    candidates.reverse();
    candidates.into_iter().next().ok_or_else(|| {
        #[cfg(windows)]
        {
            format!(
                "AcCoreConsole not found under %ProgramFiles%\\Autodesk\\AutoCAD *\\accoreconsole.exe. \
                 Install AutoCAD for Windows, or set {ACCORE_ENV} to the binary path."
            )
        }
        #[cfg(not(windows))]
        {
            format!(
                "AcCoreConsole not found under /Applications/Autodesk/AutoCAD *. \
                 Install AutoCAD for Mac, or set {ACCORE_ENV} to the binary path."
            )
        }
    })
}

fn workroot() -> PathBuf {
    let base = env::var(WORKDIR_ENV)
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    base.join("cadmcp")
}

pub fn mkwork() -> Result<(String, PathBuf), String> {
    let job = format!("{:012x}", fastrand::u64(..) & 0xffff_ffff_ffff);
    let wdir = workroot().join(&job);
    fs::create_dir_all(&wdir)
        .map_err(|e| format!("Failed to create workdir {}: {e}", wdir.display()))?;
    Ok((job, wdir))
}

pub fn cleanup(wdir: &Path) {
    let Ok(p) = fs::canonicalize(wdir) else {
        return;
    };
    let Ok(root) = fs::canonicalize(workroot()) else {
        return;
    };
    if p == root || !p.starts_with(&root) {
        return;
    }
    let _ = fs::remove_dir_all(&p);
}

/// Return whether `raw` syntactically names a directory (trailing separator, `.`, `..`).
pub fn is_dir_like_path(raw: &str) -> bool {
    win_fs::is_dir_like_path(raw)
}

/// Returns the resolved destination path string.
pub fn atomic_write_bytes_raw(dest_path: &Path, data: &[u8]) -> Result<String, String> {
    let raw = dest_path.to_string_lossy();
    if is_dir_like_path(&raw) {
        return Err(format!(
            "Destination path is a directory: {}",
            dest_path.display()
        ));
    }
    let expanded = expand_path(&raw);
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        env::current_dir()
            .map_err(|e| format!("Cannot resolve cwd: {e}"))?
            .join(expanded)
    };
    let parent_raw = abs
        .parent()
        .ok_or_else(|| format!("Invalid destination path: {}", abs.display()))?;
    let fname = abs
        .file_name()
        .ok_or_else(|| format!("Destination path has no filename: {}", abs.display()))?;
    let resolved_parent = resolve_output_parent(parent_raw)
        .map_err(|e| format!("Invalid destination parent '{}': {e}", parent_raw.display()))?;
    let pre_dst = resolved_parent.join(fname);
    if fs::metadata(&pre_dst).is_ok_and(|m| m.is_dir())
        || fs::symlink_metadata(&pre_dst).is_ok_and(|m| m.is_dir())
    {
        return Err(format!(
            "Destination path is an existing directory: {}",
            pre_dst.display()
        ));
    }
    fs::create_dir_all(&resolved_parent).map_err(|e| {
        format!(
            "Failed to create parent dir {}: {e}",
            resolved_parent.display()
        )
    })?;
    let canon_parent = canonicalize_strict(&resolved_parent).map_err(|e| {
        format!(
            "Cannot resolve destination directory {}: {e}",
            resolved_parent.display()
        )
    })?;
    let final_dst = canon_parent.join(fname);
    if fs::metadata(&final_dst).is_ok_and(|m| m.is_dir())
        || fs::symlink_metadata(&final_dst).is_ok_and(|m| m.is_dir())
    {
        return Err(format!(
            "Destination path is an existing directory: {}",
            final_dst.display()
        ));
    }

    let staging = Builder::new()
        .prefix(".cadmcp-")
        .tempdir_in(&canon_parent)
        .map_err(|e| format!("Failed to create atomic staging dir: {e}"))?;
    let tmp = staging.path().join(fname);
    fs::write(&tmp, data).map_err(|e| format!("Failed to write temp file: {e}"))?;
    fs::rename(&tmp, &final_dst).map_err(|e| format!("Atomic rename failed: {e}"))?;
    Ok(final_dst.to_string_lossy().into_owned())
}

pub fn atomic_write_bytes(dest_path: &Path, data: &[u8]) -> Result<Value, String> {
    let dst = atomic_write_bytes_raw(dest_path, data)?;
    Ok(json!({ "path": dst, "bytes": data.len() }))
}

fn is_safe_sibling_ext(name: &str) -> bool {
    matches!(
        Path::new(name)
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some(
            "dwg"
                | "dxf"
                | "ctb"
                | "stb"
                | "shx"
                | "ttf"
                | "otf"
                | "pc3"
                | "pmp"
                | "png"
                | "jpg"
                | "jpeg"
                | "tif"
                | "tiff"
                | "bmp"
                | "pdf"
        )
    )
}

/// Symlink up to 256 safe regular sibling CAD asset files from `src_file`'s parent directory into `wdir`.
/// Never symlinks startup scripts (.lsp/.fas/.vlx/.scr/.mnl), directories, symlinks, or source/output aliases.
pub fn stage_siblings(
    src_file: &Path,
    wdir: &Path,
    reserved_names: &HashSet<String>,
) -> Vec<String> {
    stage_siblings_excluding(src_file, wdir, reserved_names, None)
}

pub fn stage_siblings_excluding(
    src_file: &Path,
    wdir: &Path,
    reserved_names: &HashSet<String>,
    exclude_output: Option<&Path>,
) -> Vec<String> {
    let mut staged = Vec::new();
    let Ok(src_resolved) = canonicalize_strict(src_file) else {
        return staged;
    };
    let Some(parent) = src_resolved.parent() else {
        return staged;
    };
    let mut excluded_ids: HashSet<win_fs::Id> = HashSet::new();
    if let Ok(st) = win_fs::stat_path(&src_resolved) {
        excluded_ids.insert(st.id);
    }
    if let Some(out) = exclude_output {
        if let Ok(st) = win_fs::stat_path(out) {
            excluded_ids.insert(st.id);
        }
    }
    let Ok(rd) = fs::read_dir(parent) else {
        return staged;
    };

    for entry in rd.flatten().take(256) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.')
            || reserved_names.contains(&name.to_ascii_lowercase())
            || !is_safe_sibling_ext(&name)
        {
            continue;
        }
        let Ok(lmeta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !lmeta.is_file() {
            continue;
        }
        if let Ok(lstat) = win_fs::lstat_path(&entry.path()) {
            if excluded_ids.contains(&lstat.id) {
                continue;
            }
        }
        let dst = wdir.join(&name);
        if fs::symlink_metadata(&dst).is_ok() {
            continue;
        }
        #[cfg(unix)]
        let staged_ok = symlink(entry.path(), &dst).is_ok();
        #[cfg(windows)]
        let staged_ok = fs::hard_link(entry.path(), &dst)
            .or_else(|_| fs::copy(entry.path(), &dst).map(|_| ()))
            .is_ok();
        if staged_ok {
            staged.push(name);
        }
    }
    staged
}

fn decode_console_bytes(raw: &[u8]) -> String {
    if raw.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&raw[2..]);
        return cow.into_owned();
    }
    #[cfg(windows)]
    {
        // Real Windows accoreconsole.exe outputs UTF-16-LE even without a BOM.
        if raw.len() >= 4 && raw.len() % 2 == 0 {
            let sample = raw.len().min(256);
            let odd_zeros = raw[..sample]
                .iter()
                .skip(1)
                .step_by(2)
                .filter(|&&b| b == 0)
                .count();
            let even_zeros = raw[..sample].iter().step_by(2).filter(|&&b| b == 0).count();
            if odd_zeros * 4 >= sample && even_zeros == 0 {
                let (cow, _, _) = encoding_rs::UTF_16LE.decode(raw);
                return cow.strip_prefix('\u{FEFF}').unwrap_or(&cow).to_string();
            }
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

/// Run a child command with POSIX process-group isolation and clean timeout termination (`killpg`).
/// Returns `(exit_code, stdout_text, stderr_text)`.
pub fn run_command(
    program: &str,
    args: &[String],
    timeout_secs: u64,
    cwd: Option<&Path>,
    merge_stderr: bool,
    stdin_bytes: Option<&[u8]>,
) -> Result<(i32, String, String), String> {
    if !(1..=MAX_TIMEOUT).contains(&timeout_secs) {
        return Err(format!("Invalid timeout: {timeout_secs}"));
    }
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let output = console_io::run(&mut cmd, stdin_bytes, timeout_secs).map_err(|err| {
        if err.kind() == std::io::ErrorKind::TimedOut {
            format!("{program} did not finish within {timeout_secs}s")
        } else {
            format!("cannot run {program}: {err}")
        }
    })?;
    let (exit_status, raw_out, raw_err) = (output.status, output.stdout, output.stderr);
    let rc = exit_status.code().unwrap_or(-1);
    let out_str = decode_console_bytes(&raw_out);
    let err_str = decode_console_bytes(&raw_err);

    if merge_stderr {
        let merged = if err_str.is_empty() {
            out_str
        } else if out_str.is_empty() {
            err_str
        } else {
            format!("{out_str}\n{err_str}")
        };
        Ok((rc, merged, String::new()))
    } else {
        Ok((rc, out_str, err_str))
    }
}

fn validate_output_extension(output_path: &str, dwg_version: &str) -> Result<(), String> {
    if output_path.is_empty() {
        let ver = dwg_version.trim().to_ascii_uppercase();
        if ver != "DXF" && !DWG_VERSIONS.contains(&ver.as_str()) {
            return Err("Unsupported dwg_version".into());
        }
        return Ok(());
    }
    let ver = dwg_version.trim().to_ascii_uppercase();
    let suffix = Path::new(output_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();

    if ver == "DXF" {
        if suffix != ".dxf" {
            return Err(format!(
                "dwg_version='DXF' requires a .dxf output path, got '{output_path}'"
            ));
        }
    } else {
        if !DWG_VERSIONS.contains(&ver.as_str()) {
            let mut sorted: Vec<&str> = DWG_VERSIONS.to_vec();
            sorted.sort();
            return Err(format!(
                "Unsupported dwg_version '{dwg_version}'; use 'DXF' or one of {sorted:?}"
            ));
        }
        if suffix != ".dwg" {
            return Err(format!(
                "dwg_version='{ver}' writes binary DWG and requires a .dwg output path, got '{output_path}'"
            ));
        }
    }
    Ok(())
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(count - max_chars).collect()
    }
}

fn parse_readback(output: &str) -> Result<Value, String> {
    let normalized = output.replace("\r\n", "\n");
    let output = normalized.as_str();
    let mut insunits = 0i64;
    let mut total_entities = 0i64;
    let mut model_entities = 0i64;

    for (marker, slot) in [
        ("INSUNITS", &mut insunits),
        ("TOTAL", &mut total_entities),
        ("MODEL", &mut model_entities),
    ] {
        let re = Regex::new(&format!(r"(?m)^__CAD_{marker}=([0-9]+)$")).unwrap();
        let cap = re
            .captures(output)
            .ok_or_else(|| format!("Missing {marker} in AutoCAD readback"))?;
        *slot = cap[1]
            .parse::<i64>()
            .map_err(|_| format!("Invalid {marker} value in AutoCAD readback"))?;
    }
    let layout_count = {
        let re = Regex::new(r"(?m)^__CAD_LAYOUT_COUNT=([0-9]+)$").unwrap();
        let cap = re
            .captures(output)
            .ok_or_else(|| "Missing LAYOUT_COUNT in AutoCAD readback".to_string())?;
        cap[1]
            .parse::<usize>()
            .map_err(|_| "Invalid LAYOUT_COUNT in AutoCAD readback".to_string())?
    };

    let layout_re = Regex::new(r"(?m)^__CAD_LAYOUT=([^\r\n]+)$").unwrap();
    let layouts: Vec<String> = layout_re
        .captures_iter(output)
        .map(|c| c[1].to_string())
        .collect();

    if layouts.len() != layout_count || !layouts.iter().any(|l| l.eq_ignore_ascii_case("model")) {
        return Err(format!("Incomplete AutoCAD layout readback: {layouts:?}"));
    }

    Ok(json!({
        "insunits": insunits,
        "total_entities": total_entities,
        "model_entities": model_entities,
        "layouts": layouts,
    }))
}

fn readback_drawing(
    accore_bin: &str,
    drawing_path: &Path,
    wdir: &Path,
    timeout: u64,
) -> Result<Value, String> {
    let scr = wdir.join("verify_readback.scr");
    fs::write(&scr, format!("{READBACK_LISP}\n_.QUIT\n"))
        .map_err(|e| format!("Failed to write readback script: {e}"))?;
    let args = vec![
        "/i".to_string(),
        drawing_path.to_string_lossy().into_owned(),
        "/s".to_string(),
        scr.to_string_lossy().into_owned(),
        "/readonly".to_string(),
    ];
    let (rc, out, _) = run_command(accore_bin, &args, timeout, Some(wdir), true, None)?;
    if rc != 0 {
        return Err(format!(
            "Readback AcCoreConsole exited {rc}: {}",
            tail_chars(&out, 600)
        ));
    }
    parse_readback(&out)
}

/// `autocad_status` MCP tool implementation.
pub fn autocad_status() -> Value {
    let platform = if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    };

    let mut headless = Map::new();
    headless.insert(
        "runs_on".into(),
        json!("this machine, as an isolated child process"),
    );

    let accore_top = match find_accoreconsole() {
        Ok(bin_path) => {
            headless.insert("available".into(), json!(true));
            headless.insert("accoreconsole".into(), json!(bin_path));
            headless.insert("encoding".into(), json!(default_encoding()));
            json!(bin_path)
        }
        Err(e) => {
            headless.insert("available".into(), json!(false));
            headless.insert("error".into(), json!(e));
            Value::Null
        }
    };

    let live_desktop = live::status(false);

    json!({
        "platform": platform,
        "engine": format!("cad-dxf-rs/{}+{}", env!("CARGO_PKG_VERSION"), env!("CAD_DXF_GIT_SHA")),
        "accoreconsole": accore_top,
        "headless": Value::Object(headless),
        "live_desktop": live_desktop,
    })
}

/// `autocad_accoreconsole_switches` MCP tool implementation.
pub fn autocad_accoreconsole_switches() -> Value {
    let accore_bin = match find_accoreconsole() {
        Ok(b) => b,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let (_, wdir) = match mkwork() {
        Ok(w) => w,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let res = match run_command(
        &accore_bin,
        &["/?".to_string()],
        30,
        Some(&wdir),
        true,
        Some(b"_.QUIT\n"),
    ) {
        Ok((rc, out, err)) => {
            let combined = format!("{out}{err}");
            json!({
                "ok": true,
                "exit_code": rc,
                "help": tail_chars(&combined, 6000),
            })
        }
        Err(e) => json!({ "ok": false, "error": e }),
    };
    cleanup(&wdir);
    res
}

#[derive(Debug, Clone)]
pub struct RunLispOptions {
    pub input_dwg: String,
    pub output_dwg: String,
    pub dwg_version: String,
    pub timeout: u64,
    pub keep_workdir: bool,
    pub readonly: bool,
    pub verify: bool,
    pub stage_siblings: bool,
}

impl Default for RunLispOptions {
    fn default() -> Self {
        Self {
            input_dwg: String::new(),
            output_dwg: String::new(),
            dwg_version: "2018".to_string(),
            timeout: 180,
            keep_workdir: false,
            readonly: false,
            verify: false,
            stage_siblings: true,
        }
    }
}

/// `autocad_run_lisp` MCP tool implementation.
pub fn autocad_run_lisp(code: &str, opts: &RunLispOptions) -> Value {
    if !(1..=MAX_TIMEOUT).contains(&opts.timeout) {
        return json!({"ok":false,"error":"Invalid timeout"});
    }
    if !opts.input_dwg.is_empty() && is_dir_like_path(&opts.input_dwg) {
        return json!({
            "ok": false,
            "error": format!("Input path is a directory: {}", opts.input_dwg)
        });
    }
    if !opts.input_dwg.is_empty()
        && !matches!(
            Path::new(&opts.input_dwg)
                .extension()
                .and_then(|x| x.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("dwg" | "dxf")
        )
    {
        return json!({"ok":false,"error":"Input must be a .dwg or .dxf file"});
    }
    if !opts.output_dwg.is_empty() && is_dir_like_path(&opts.output_dwg) {
        return json!({
            "ok": false,
            "error": format!("Output path is a directory: {}", opts.output_dwg)
        });
    }
    if let Err(e) = validate_output_extension(&opts.output_dwg, &opts.dwg_version) {
        return json!({ "ok": false, "error": e });
    }
    if opts.readonly && !opts.output_dwg.is_empty() {
        return json!({ "ok": false, "error": "Cannot combine readonly=True with output_dwg" });
    }
    let accore_bin = match find_accoreconsole() {
        Ok(b) => b,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let (_, wdir) = match mkwork() {
        Ok(w) => w,
        Err(e) => return json!({ "ok": false, "error": e }),
    };

    let result = run_lisp_in_workdir(&accore_bin, code, opts, &wdir);
    if !opts.keep_workdir {
        cleanup(&wdir);
    }
    result
}

fn run_lisp_in_workdir(accore_bin: &str, code: &str, opts: &RunLispOptions, wdir: &Path) -> Value {
    let gdir = lisp_path(wdir);
    let ver_upper = opts.dwg_version.trim().to_ascii_uppercase();

    let in_ext = if opts.input_dwg.is_empty() {
        ".dxf".to_string()
    } else {
        Path::new(&opts.input_dwg)
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| format!(".{}", s.to_ascii_lowercase()))
            .unwrap_or_else(|| ".dxf".to_string())
    };
    let in_name = format!("in{in_ext}");
    let out_name = if ver_upper == "DXF" {
        "out.dxf"
    } else {
        "out.dwg"
    };
    let in_local = wdir.join(&in_name);

    let mut staged_siblings: Vec<String> = Vec::new();
    if !opts.input_dwg.is_empty() {
        let src_expanded = expand_path(&opts.input_dwg);
        let Ok(src_path) = canonicalize_strict(&src_expanded) else {
            return json!({
                "ok": false,
                "error": format!("Input drawing not found: {}", src_expanded.display())
            });
        };
        if !src_path.is_file() {
            return json!({
                "ok": false,
                "error": format!("Input drawing not found: {}", src_path.display())
            });
        }
        match fs::read(&src_path) {
            Ok(bytes) => {
                if let Err(e) = fs::write(&in_local, &bytes) {
                    return json!({ "ok": false, "error": format!("Failed to stage input: {e}") });
                }
            }
            Err(e) => {
                return json!({ "ok": false, "error": format!("Cannot read input drawing: {e}") });
            }
        }
        if opts.stage_siblings {
            let mut reserved = HashSet::new();
            reserved.insert(in_name.to_ascii_lowercase());
            reserved.insert(out_name.to_ascii_lowercase());
            reserved.insert("job.lsp".to_string());
            reserved.insert("job.scr".to_string());
            reserved.insert("verify_readback.scr".to_string());
            let out_excl = (!opts.output_dwg.is_empty()).then(|| expand_path(&opts.output_dwg));
            staged_siblings =
                stage_siblings_excluding(&src_path, wdir, &reserved, out_excl.as_deref());
        }
    } else if let Err(e) = fs::write(&in_local, blank_dxf_bytes()) {
        return json!({ "ok": false, "error": format!("Failed to write blank input DXF: {e}") });
    }

    let save_flag = if opts.output_dwg.is_empty() {
        "nil"
    } else {
        "T"
    };
    let prelude = format_prelude_mac(&gdir, &in_name, out_name, save_flag);
    let epilogue = EPILOGUE
        .replace("{ver}", &ver_upper)
        .replace("{prec}", DXF_PRECISION);

    let mut lisp_body = String::new();
    lisp_body.push_str(&prelude);
    lisp_body.push_str(code);
    lisp_body.push('\n');
    if !opts.output_dwg.is_empty() && opts.verify {
        lisp_body.push_str(READBACK_LISP);
    }
    lisp_body.push_str(&epilogue);

    // UTF-8 BOM ensures AutoCAD's (load ...) reads CJK strings as UTF-8 on all locales
    let mut lsp_bytes = Vec::with_capacity(3 + lisp_body.len());
    lsp_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    lsp_bytes.extend_from_slice(lisp_body.as_bytes());
    if let Err(e) = fs::write(wdir.join("job.lsp"), &lsp_bytes) {
        return json!({ "ok": false, "error": format!("Failed to write job.lsp: {e}") });
    }

    let scr_text = format!("(setvar \"SECURELOAD\" 0)\n(load \"{gdir}/job.lsp\")\n_.QUIT\n");
    if let Err(e) = fs::write(wdir.join("job.scr"), scr_text.as_bytes()) {
        return json!({ "ok": false, "error": format!("Failed to write job.scr: {e}") });
    }

    let mut argv = vec![
        "/i".to_string(),
        in_local.to_string_lossy().into_owned(),
        "/s".to_string(),
        wdir.join("job.scr").to_string_lossy().into_owned(),
    ];
    if opts.readonly {
        argv.push("/readonly".to_string());
    }

    let (rc, out, err) = match run_command(accore_bin, &argv, opts.timeout, Some(wdir), true, None)
    {
        Ok(r) => r,
        Err(e) => {
            return json!({
                "ok": false,
                "exit_code": Value::Null,
                "emitted": [],
                "stdout": "",
                "stderr": "",
                "work_dir": wdir.to_string_lossy(),
                "error": format!(
                    "{e} - almost always a script waiting for an unanswered command prompt. \
                     Raise timeout or supply all command arguments."
                ),
            });
        }
    };

    let sent_re = Regex::new(&format!(r"(?m)^{}(.*)$", regex::escape(SENTINEL))).unwrap();
    let all_emitted: Vec<String> = sent_re
        .captures_iter(&out)
        .map(|c| c[1].trim().to_string())
        .collect();

    let has_done = all_emitted.iter().any(|e| e == "__DONE__");
    let emitted: Vec<String> = all_emitted
        .into_iter()
        .filter(|e| e != "__DONE__")
        .collect();
    let mut ok = rc == 0 && has_done;

    let mut res = Map::new();
    res.insert("ok".into(), json!(ok));
    res.insert("exit_code".into(), json!(rc));
    res.insert("emitted".into(), json!(emitted));
    res.insert("stdout".into(), json!(tail_chars(&out, 8000)));
    res.insert("stderr".into(), json!(tail_chars(&err, 2000)));
    res.insert("work_dir".into(), json!(wdir.to_string_lossy()));
    if !staged_siblings.is_empty() {
        res.insert("staged_siblings_count".into(), json!(staged_siblings.len()));
    }

    if !opts.output_dwg.is_empty() && ok {
        let out_local = wdir.join(out_name);
        let save_outcome: Result<Value, String> = (|| {
            let meta = fs::metadata(&out_local)
                .map_err(|_| format!("SAVEAS did not produce {out_name}"))?;
            if !meta.is_file() || meta.len() == 0 {
                return Err(format!("SAVEAS did not produce {out_name}"));
            }
            let data = fs::read(&out_local)
                .map_err(|e| format!("cannot read {}: {e}", out_local.display()))?;
            if ver_upper == "DXF" {
                let drawing = crate::dxf::parser::parse_bytes(&data, "staged output.dxf")
                    .map_err(|e| format!("Cannot validate staged DXF: {e}"))?;
                if drawing.header.acadver != "AC1032" {
                    return Err(format!(
                        "Expected R2018 DXF (AC1032), got {}",
                        drawing.header.acadver
                    ));
                }
            } else {
                let expected = expected_dwg_magic(&ver_upper)
                    .ok_or_else(|| format!("Unsupported dwg_version '{ver_upper}'"))?;
                let magic_slice = &data[..data.len().min(6)];
                let actual_magic = String::from_utf8_lossy(magic_slice).into_owned();
                res.insert("version_magic".into(), json!(actual_magic));
                if data.len() < 6
                    || !magic_slice.starts_with(b"AC10")
                    || magic_slice != expected.as_bytes()
                {
                    res.insert("requested_version".into(), json!(ver_upper));
                    res.insert("expected_magic".into(), json!(expected));
                    res.insert("actual_magic".into(), json!(actual_magic));
                    if data.len() < 6 {
                        return Err(format!(
                            "Invalid DWG header magic: staged file too short ({} bytes < 6) for requested_version='{ver_upper}' (expected '{expected}', got '{actual_magic}')",
                            data.len()
                        ));
                    }
                    return Err(format!(
                        "Invalid DWG header magic for requested_version='{ver_upper}': expected '{expected}', got '{actual_magic}'"
                    ));
                }
            }
            if opts.verify {
                let src_rb = parse_readback(&out)?;
                let dst_rb = readback_drawing(accore_bin, &out_local, wdir, opts.timeout.min(120))?;
                let mut diffs: Vec<&str> = Vec::new();
                for k in ["insunits", "total_entities", "model_entities"] {
                    if src_rb.get(k) != dst_rb.get(k) {
                        diffs.push(k);
                    }
                }
                let src_lays: HashSet<String> = src_rb["layouts"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                let dst_lays: HashSet<String> = dst_rb["layouts"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                if src_lays != dst_lays {
                    diffs.push("layouts");
                }
                res.insert(
                    "verification".into(),
                    json!({
                        "source": src_rb,
                        "output": dst_rb,
                        "diffs": diffs,
                    }),
                );
                if !diffs.is_empty() {
                    return Err(format!(
                        "Readback verification mismatch in {diffs:?}: source={src_rb}, output={dst_rb}"
                    ));
                }
            }
            atomic_write_bytes(Path::new(&opts.output_dwg), &data)
        })();

        match save_outcome {
            Ok(saved_info) => {
                if let Some(p) = saved_info.get("path").and_then(|v| v.as_str()) {
                    crate::dxf::summary::invalidate_cache(Path::new(p));
                }
                res.insert("saved".into(), saved_info);
            }
            Err(e) => {
                ok = false;
                res.insert("ok".into(), json!(ok));
                res.insert("saved".into(), Value::Null);
                res.insert("save_error".into(), json!(e));
                res.insert("error".into(), json!(e));
            }
        }
    }

    Value::Object(res)
}

/// `autocad_convert` MCP tool implementation.
pub fn autocad_convert(
    input_path: &str,
    output_path: &str,
    version: &str,
    verify: bool,
    timeout: u64,
) -> Value {
    if is_dir_like_path(input_path) {
        return json!({
            "ok": false,
            "error": format!("Input path is a directory: {input_path}")
        });
    }
    let src_exp = expand_path(input_path);
    let Ok(src) = canonicalize_strict(&src_exp) else {
        return json!({ "ok": false, "error": format!("Input file not found: {}", src_exp.display()) });
    };
    let src_stat = match fs::metadata(&src) {
        Ok(m) if m.is_file() => match win_fs::stat_path(&src) {
            Ok(st) => st,
            Err(_) => {
                return json!({ "ok": false, "error": format!("Input file not found: {}", src.display()) });
            }
        },
        _ => {
            return json!({ "ok": false, "error": format!("Input file not found: {}", src.display()) });
        }
    };

    // Match the location we will publish to even before its directories
    // exist. Leave the leaf intact so replacing an output link is atomic.
    if is_dir_like_path(output_path) {
        return json!({
            "ok": false,
            "error": format!("Output path is a directory: {output_path}")
        });
    }
    let requested = expand_path(output_path);
    let (Some(parent), Some(leaf)) = (requested.parent(), requested.file_name()) else {
        return json!({"ok":false, "error":"Expected an output file path"});
    };
    let dst = match resolve_output_parent(parent) {
        Ok(p) => p.join(leaf),
        Err(e) => {
            return json!({
                "ok": false,
                "error": format!("Invalid output parent path: {e}")
            });
        }
    };
    if fs::symlink_metadata(&dst).is_ok_and(|m| m.is_dir()) {
        return json!({
            "ok": false,
            "error": format!("Output path is an existing directory: {}", dst.display())
        });
    }
    if let Ok(dst_meta) = fs::metadata(&dst) {
        if dst_meta.is_dir() {
            return json!({
                "ok": false,
                "error": format!("Output path is an existing directory: {}", dst.display())
            });
        }
        if let Ok(dst_stat) = win_fs::stat_path(&dst) {
            if src_stat.id == dst_stat.id {
                return json!({ "ok": false, "error": "Input and output paths must be different files" });
            }
        }
    }
    if let Ok(dst_canon) = canonicalize_strict(&dst) {
        if dst_canon == src {
            return json!({ "ok": false, "error": "Input and output paths must be different files" });
        }
    }

    let dst_ext = dst
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();

    if dst_ext == ".dwg" {
        let mut ver = version.trim().to_ascii_uppercase();
        if let Some(rest) = ver.strip_prefix('R') {
            if DWG_VERSIONS.contains(&rest) {
                ver = rest.to_string();
            }
        }
        return autocad_run_lisp(
            "(cad-emit \"converted\")",
            &RunLispOptions {
                input_dwg: src.to_string_lossy().into_owned(),
                output_dwg: dst.to_string_lossy().into_owned(),
                dwg_version: ver,
                timeout,
                keep_workdir: false,
                readonly: false,
                verify,
                stage_siblings: true,
            },
        );
    }

    if dst_ext == ".dxf" {
        let raw = version.trim().to_ascii_uppercase();
        let target_dxf_ver = match raw.as_str() {
            "DXF" => "R2018".to_owned(),
            v if v.starts_with('R') => raw,
            _ => format!("R{raw}"),
        };
        if !DXF_VERSIONS.contains(&target_dxf_ver.as_str()) {
            return json!({"ok":false,"error":format!("Unsupported DXF version '{version}'")});
        }
        if target_dxf_ver != "R2018" {
            let Ok(td) = Builder::new().prefix("cadmcp_conv_").tempdir() else {
                return json!({ "ok": false, "error": "Failed to create conversion temp dir" });
            };
            let tmp_dxf = td.path().join("r2018.dxf");
            let mut res = autocad_run_lisp(
                "(cad-emit \"converted\")",
                &RunLispOptions {
                    input_dwg: src.to_string_lossy().into_owned(),
                    output_dwg: tmp_dxf.to_string_lossy().into_owned(),
                    dwg_version: "DXF".to_string(),
                    timeout,
                    keep_workdir: false,
                    readonly: false,
                    verify,
                    stage_siblings: true,
                },
            );
            if res.get("ok").and_then(|v| v.as_bool()) != Some(true) {
                return res;
            }
            // Never publish an intermediate or rely on its readback for the final format.
            let staged = td.path().join("retargeted.dxf");
            let rt = worker::retarget(&tmp_dxf, &staged, &target_dxf_ver, verify, timeout);
            if rt.get("ok").and_then(Value::as_bool) != Some(true) {
                return rt;
            }
            if verify {
                res["intermediate_verification"] = res["verification"].take();
                res["verification"] = rt["verification"].clone();
            }
            let data = match fs::read(&staged) {
                Ok(data) if !data.is_empty() => data,
                _ => return json!({"ok":false,"error":"Final DXF staging file missing or empty"}),
            };
            match atomic_write_bytes(&dst, &data) {
                Ok(mut saved) => {
                    saved["dxfversion"] = json!(target_dxf_ver);
                    res["saved"] = saved;
                    crate::dxf::summary::invalidate_cache(&dst);
                }
                Err(e) => return json!({"ok":false,"error":e}),
            }
            return res;
        }
        return autocad_run_lisp(
            "(cad-emit \"converted\")",
            &RunLispOptions {
                input_dwg: src.to_string_lossy().into_owned(),
                output_dwg: dst.to_string_lossy().into_owned(),
                dwg_version: "DXF".to_string(),
                timeout,
                keep_workdir: false,
                readonly: false,
                verify,
                stage_siblings: true,
            },
        );
    }

    json!({
        "ok": false,
        "error": format!("Unsupported output extension '{dst_ext}'; use .dwg or .dxf")
    })
}
