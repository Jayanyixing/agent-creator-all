use crate::delivery_version::{canonicalize_strict, resolve_output_parent};
use crate::protected_io::{expand as expand_home, is_dir_like_path, lstat_path, stat_path};
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashSet;
#[cfg(unix)]
use std::ffi::CString;
use std::fs::{self, File};
use std::io::Read;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

#[path = "../../console_io.rs"]
mod console_io;

const DWG_VERSIONS: &[&str] = &["R14", "2000", "2004", "2007", "2010", "2013", "2018"];

fn expected_dwg_magic(version: &str) -> Option<&'static [u8; 6]> {
    match version {
        "R14" => Some(b"AC1014"),
        "2000" => Some(b"AC1015"),
        "2004" => Some(b"AC1018"),
        "2007" => Some(b"AC1021"),
        "2010" => Some(b"AC1024"),
        "2013" => Some(b"AC1027"),
        "2018" => Some(b"AC1032"),
        _ => None,
    }
}

// Leading/trailing newlines separate values from the command echoed by AutoCAD.
const READBACK_LISP: &str = r#"(princ (strcat "\n__CAD_INSUNITS=" (itoa (getvar "INSUNITS")) "\n"))
(princ (strcat "\n__CAD_TOTAL=" (itoa (if (setq _ss (ssget "_X")) (sslength _ss) 0)) "\n"))
(princ (strcat "\n__CAD_MODEL=" (itoa (if (setq _ss (ssget "_X" '((410 . "Model")))) (sslength _ss) 0)) "\n"))
(setq _count 0)
(foreach _p (dictsearch (namedobjdict) "ACAD_LAYOUT") (if (= (car _p) 3) (progn (setq _count (1+ _count)) (princ (strcat "\n__CAD_LAYOUT=" (cdr _p) "\n")))))
(princ (strcat "\n__CAD_LAYOUT_COUNT=" (itoa _count) "\n"))
"#;

#[derive(Debug)]
enum ConvertError {
    InputOrEnv(&'static str, String), // exit 2 -> status "error"
    Failed(&'static str, String),     // exit 1 -> status "failed"
    FailedWithFields {
        kind: &'static str,
        message: String,
        fields: Vec<(&'static str, Value)>,
    }, // exit 1 -> status "failed" with structured extra fields
}

#[derive(Debug, Clone, Serialize)]
struct ReadbackInfo {
    insunits: i64,
    total_entities: i64,
    model_entities: i64,
    layouts: Vec<String>,
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        unsafe { libc::access(cpath.as_ptr(), libc::X_OK) == 0 }
    }
    #[cfg(windows)]
    {
        true
    }
}

fn find_accoreconsole() -> Result<String, ConvertError> {
    if let Ok(env_bin) = std::env::var("ACCORECONSOLE_BIN") {
        let trimmed = env_bin.trim();
        let p = Path::new(trimmed);
        if is_dir_like_path(trimmed) || !is_executable_file(p) {
            return Err(ConvertError::InputOrEnv(
                "FileNotFoundError",
                format!("ACCORECONSOLE_BIN is not an executable file: {env_bin}"),
            ));
        }
        return Ok(trimmed.to_string());
    }

    let mut matches: Vec<String> = Vec::new();
    #[cfg(unix)]
    {
        let base = Path::new("/Applications/Autodesk");
        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries.flatten() {
                let dir_name = entry.file_name();
                let dir_str = dir_name.to_string_lossy();
                if !dir_str.starts_with("AutoCAD ") {
                    continue;
                }
                if let Ok(sub_entries) = fs::read_dir(entry.path()) {
                    for sub in sub_entries.flatten() {
                        let sub_name = sub.file_name();
                        let sub_str = sub_name.to_string_lossy();
                        if !(sub_str.starts_with("AutoCAD ") && sub_str.ends_with(".app")) {
                            continue;
                        }
                        let candidate = sub.path().join(
                            "Contents/Helpers/AcCoreConsole.app/Contents/MacOS/AcCoreConsole",
                        );
                        if is_executable_file(&candidate) {
                            matches.push(candidate.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
    }
    #[cfg(windows)]
    {
        for root_env in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Some(pf) = std::env::var_os(root_env) {
                let base = PathBuf::from(pf).join("Autodesk");
                if let Ok(entries) = fs::read_dir(&base) {
                    for entry in entries.flatten() {
                        let dir_name = entry.file_name();
                        let dir_str = dir_name.to_string_lossy();
                        if !dir_str.starts_with("AutoCAD ") {
                            continue;
                        }
                        let candidate = entry.path().join("accoreconsole.exe");
                        if is_executable_file(&candidate) {
                            matches.push(candidate.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
    }

    matches.sort_by(|a, b| b.cmp(a));
    matches.dedup();
    matches.into_iter().next().ok_or_else(|| {
        #[cfg(windows)]
        let msg = "accoreconsole.exe not found under %ProgramFiles%\\Autodesk\\AutoCAD *; set ACCORECONSOLE_BIN";
        #[cfg(not(windows))]
        let msg = "AcCoreConsole not found under /Applications/Autodesk/AutoCAD */; set ACCORECONSOLE_BIN";
        ConvertError::InputOrEnv("FileNotFoundError", msg.to_string())
    })
}

fn has_dwg_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dwg"))
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (stat_path(a), stat_path(b)) {
        (Ok(sa), Ok(sb)) => sa.id == sb.id,
        _ => false,
    }
}

// Both console passes use the same input directory. Link only data files,
// never startup scripts, directories or an alias of either drawing.
fn stage_siblings(src: &Path, dst: &Path, work: &Path) -> std::io::Result<()> {
    let source = stat_path(src)?.id;
    let previous = stat_path(dst).ok().map(|s| s.id);
    for entry in fs::read_dir(src.parent().unwrap())? {
        let entry = entry?;
        let name = entry.file_name();
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if lower.starts_with('.')
            || matches!(lower.as_str(), "in.dxf" | "out.dwg")
            || !matches!(
                Path::new(&lower).extension().and_then(|s| s.to_str()),
                Some("dwg" | "dxf" | "ctb" | "stb")
            )
        {
            continue;
        }
        let meta = entry.metadata()?; // DirEntry does not follow symlinks.
        if !meta.is_file() {
            continue;
        }
        let eid = lstat_path(&entry.path())?.id;
        if eid != source && Some(eid) != previous {
            let target = work.join(&name);
            #[cfg(unix)]
            symlink(entry.path(), &target)?;
            #[cfg(windows)]
            if fs::hard_link(entry.path(), &target).is_err() {
                fs::copy(entry.path(), &target)?;
            }
        }
    }
    Ok(())
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        chars[chars.len() - max_chars..].iter().collect()
    }
}

fn decode_console_bytes(raw: &[u8]) -> String {
    if raw.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&raw[2..]);
        return cow.into_owned();
    }
    #[cfg(windows)]
    {
        // Windows accoreconsole.exe emits UTF-16LE without a BOM.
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

fn run_console(
    console: &str,
    drawing: &Path,
    script: &Path,
    workdir: &Path,
    readonly: bool,
    timeout_secs: u64,
) -> Result<String, ConvertError> {
    if !(1..=3600).contains(&timeout_secs) {
        return Err(ConvertError::InputOrEnv(
            "ValueError",
            "Timeout must be 1 to 3600 seconds".into(),
        ));
    }
    let mut cmd = Command::new(console);
    cmd.arg("/i")
        .arg(drawing)
        .arg("/s")
        .arg(script)
        .current_dir(workdir);
    if readonly {
        cmd.arg("/readonly");
    }

    let output = console_io::run(&mut cmd, None, timeout_secs).map_err(|err| {
        if err.kind() == std::io::ErrorKind::TimedOut {
            ConvertError::Failed(
                "TimeoutExpired",
                format!("AcCoreConsole timed out after {timeout_secs}s"),
            )
        } else {
            ConvertError::Failed("OSError", err.to_string())
        }
    })?;
    let (status, out_bytes, err_bytes) = (output.status, output.stdout, output.stderr);
    let mut combined = decode_console_bytes(&out_bytes);
    if !err_bytes.is_empty() {
        combined.push_str(&decode_console_bytes(&err_bytes));
    }

    if !status.success() {
        let rc = status.code().unwrap_or(-1);
        let tail = if combined.is_empty() {
            "(no output)".to_string()
        } else {
            tail_chars(&combined, 800)
        };
        return Err(ConvertError::Failed(
            "RuntimeError",
            format!("AcCoreConsole failed (rc={rc}):\n{tail}"),
        ));
    }

    Ok(combined)
}

fn marker_regex(marker: &str) -> Regex {
    Regex::new(&format!(r"(?m)^__CAD_{marker}=([0-9]+)\r?$")).unwrap()
}

fn layout_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^__CAD_LAYOUT=([^\r\n]+)\r?$").unwrap())
}

fn parse_readback(output: &str) -> Result<ReadbackInfo, ConvertError> {
    let parse_num = |marker: &str| -> Result<i64, ConvertError> {
        let re = marker_regex(marker);
        let caps = re.captures(output).ok_or_else(|| {
            ConvertError::Failed(
                "RuntimeError",
                format!("Missing {marker} in AutoCAD readback"),
            )
        })?;
        caps[1].parse::<i64>().map_err(|_| {
            ConvertError::Failed(
                "RuntimeError",
                format!("Invalid {marker} in AutoCAD readback"),
            )
        })
    };

    let insunits = parse_num("INSUNITS")?;
    let total_entities = parse_num("TOTAL")?;
    let model_entities = parse_num("MODEL")?;
    let layout_count = parse_num("LAYOUT_COUNT")?;

    let layouts: Vec<String> = layout_regex()
        .captures_iter(output)
        .map(|c| c[1].to_string())
        .collect();
    let names: HashSet<String> = layouts.iter().map(|n| n.to_lowercase()).collect();
    if !names.contains("model") || names.len() as i64 != layout_count {
        return Err(ConvertError::Failed(
            "RuntimeError",
            format!("Incomplete AutoCAD layout readback: {layouts:?}"),
        ));
    }

    Ok(ReadbackInfo {
        insunits,
        total_entities,
        model_entities,
        layouts,
    })
}

fn ascii_temp_root() -> PathBuf {
    let td = std::env::temp_dir();
    if td.to_str().is_some_and(|s| s.is_ascii()) {
        return td;
    }
    #[cfg(windows)]
    {
        if let Some(sysroot) = std::env::var_os("SystemRoot") {
            let p = PathBuf::from(sysroot).join("Temp");
            if p.is_dir() && p.to_str().is_some_and(|s| s.is_ascii()) {
                return p;
            }
        }
        let c_temp = PathBuf::from("C:\\Temp");
        if c_temp.is_dir() {
            return c_temp;
        }
        td
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/tmp")
    }
}

fn move_file_cross_fs(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(src, dst)?;
            let _ = fs::remove_file(src);
            Ok(())
        }
    }
}

fn dxf_to_dwg(
    src_dxf: &Path,
    dst_dwg: &Path,
    version: &str,
    verify: bool,
    timeout: u64,
) -> Result<Map<String, Value>, ConvertError> {
    dxf_to_dwg_with_console(src_dxf, dst_dwg, version, verify, timeout, None)
}

fn expand_tilde(path: &Path) -> PathBuf {
    expand_home(&path.to_string_lossy())
}

fn dxf_to_dwg_with_console(
    src_dxf: &Path,
    dst_dwg: &Path,
    version: &str,
    verify: bool,
    timeout: u64,
    console_override: Option<&str>,
) -> Result<Map<String, Value>, ConvertError> {
    let raw_src = src_dxf.to_string_lossy();
    if is_dir_like_path(&raw_src) {
        return Err(ConvertError::InputOrEnv(
            "IsADirectoryError",
            src_dxf.display().to_string(),
        ));
    }
    let raw_dst = dst_dwg.to_string_lossy();
    if is_dir_like_path(&raw_dst) {
        return Err(ConvertError::InputOrEnv(
            "IsADirectoryError",
            dst_dwg.display().to_string(),
        ));
    }
    let src_dxf = expand_tilde(src_dxf);
    let dst_dwg = expand_tilde(dst_dwg);
    let src_dxf = src_dxf.as_path();
    let dst_dwg = dst_dwg.as_path();

    if !has_dwg_ext(dst_dwg) {
        return Err(ConvertError::InputOrEnv(
            "ValueError",
            format!("Expected a .dwg output path: {}", dst_dwg.display()),
        ));
    }

    let src_resolved = canonicalize_strict(src_dxf).map_err(|_| {
        ConvertError::InputOrEnv(
            "FileNotFoundError",
            format!("Input DXF not found: {}", src_dxf.display()),
        )
    })?;
    if !src_resolved.is_file() {
        return Err(ConvertError::InputOrEnv(
            "FileNotFoundError",
            format!("Input DXF not found: {}", src_resolved.display()),
        ));
    }

    // Resolve parent aliases, never the destination leaf. The final rename
    // replaces an output link instead of modifying its target.
    let parent = dst_dwg
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dst_resolved = resolve_output_parent(parent)
        .map_err(|e| ConvertError::InputOrEnv("ValueError", format!("Invalid output path: {e}")))?
        .join(dst_dwg.file_name().unwrap());
    if dst_resolved.exists() && same_file(&src_resolved, &dst_resolved) {
        return Err(ConvertError::InputOrEnv(
            "ValueError",
            "DXF input and DWG output must be different files".to_string(),
        ));
    }
    if dst_resolved.is_symlink() && !dst_resolved.exists() {
        return Err(ConvertError::InputOrEnv(
            "ValueError",
            "Output is a dangling symlink".into(),
        ));
    }
    if dst_resolved.is_dir() {
        return Err(ConvertError::InputOrEnv(
            "IsADirectoryError",
            dst_resolved.display().to_string(),
        ));
    }
    let Some(expected_magic_bytes) = expected_dwg_magic(version) else {
        return Err(ConvertError::InputOrEnv(
            "ValueError",
            format!(
                "Unsupported DWG version '{version}'; expected one of {:?}",
                DWG_VERSIONS
            ),
        ));
    };
    let expected_magic = std::str::from_utf8(expected_magic_bytes).unwrap();

    let console = match console_override {
        Some(c) => c.to_string(),
        None => find_accoreconsole()?,
    };

    // Stage pure-ASCII paths inside TemporaryDirectory so CJK/spaces, existing targets,
    // and AcCoreConsole's working-dir *.log files never touch the project directory.
    let tmp = tempfile::Builder::new()
        .prefix("cadmac_d2d_")
        .tempdir_in(ascii_temp_root())
        .map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;
    let tmp_dir = tmp.path();
    let tmp_in = tmp_dir.join("in.dxf");
    let tmp_out = tmp_dir.join("out.dwg");
    let save_scr = tmp_dir.join("save.scr");

    fs::copy(&src_resolved, &tmp_in).map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;
    stage_siblings(&src_resolved, &dst_resolved, tmp_dir)
        .map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;
    let save_body = format!(
        "{}(command \"_.SAVEAS\" \"{version}\" \"{}\")\n_.QUIT\n",
        if verify { READBACK_LISP } else { "" },
        tmp_out
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\r', "\\r")
            .replace('\n', "\\n")
    );
    fs::write(&save_scr, save_body).map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;

    let conv_out = run_console(&console, &tmp_in, &save_scr, tmp_dir, false, timeout)?;
    let out_meta = fs::metadata(&tmp_out).ok();
    if !tmp_out.is_file() || out_meta.as_ref().is_none_or(|m| m.len() == 0) {
        return Err(ConvertError::Failed(
            "RuntimeError",
            format!(
                "SAVEAS did not produce DWG:\n{}",
                tail_chars(&conv_out, 800)
            ),
        ));
    }
    let out_bytes = out_meta.unwrap().len();
    let mut magic = [0u8; 6];
    let mut f = File::open(&tmp_out).map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;
    let mut nread = 0usize;
    while nread < magic.len() {
        let k = f
            .read(&mut magic[nread..])
            .map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;
        if k == 0 {
            break;
        }
        nread += k;
    }
    let magic_slice = &magic[..nread];
    let actual_magic: String = magic_slice
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '\u{FFFD}'
            }
        })
        .collect();

    if magic_slice.len() != 6 || magic_slice != expected_magic_bytes.as_slice() {
        let message = if magic_slice.len() < 6 {
            format!(
                "Truncated DWG header ({} bytes, expected 6): requested_version={version}, expected_magic={expected_magic}, actual_magic={actual_magic:?}",
                magic_slice.len()
            )
        } else if !magic_slice.starts_with(b"AC10") {
            format!(
                "Invalid DWG header: requested_version={version}, expected_magic={expected_magic}, actual_magic={actual_magic:?}"
            )
        } else {
            format!(
                "DWG version mismatch: requested_version={version}, expected_magic={expected_magic}, actual_magic={actual_magic}"
            )
        };
        return Err(ConvertError::FailedWithFields {
            kind: "RuntimeError",
            message,
            fields: vec![
                ("requested_version", Value::String(version.to_string())),
                ("expected_magic", Value::String(expected_magic.to_string())),
                ("actual_magic", Value::String(actual_magic)),
            ],
        });
    }

    let mut summary = Map::new();
    summary.insert("version_magic".to_string(), Value::String(actual_magic));
    summary.insert("bytes".to_string(), Value::Number(out_bytes.into()));

    if verify {
        let source = parse_readback(&conv_out)?;
        let v_scr = tmp_dir.join("verify.scr");
        fs::write(&v_scr, format!("{READBACK_LISP}_.QUIT\n"))
            .map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;
        let verify_out = run_console(&console, &tmp_out, &v_scr, tmp_dir, true, timeout)?;
        let result = parse_readback(&verify_out)?;

        let mut changed: Vec<&str> = Vec::new();
        if source.insunits != result.insunits {
            changed.push("insunits");
        }
        if source.total_entities != result.total_entities {
            changed.push("total_entities");
        }
        if source.model_entities != result.model_entities {
            changed.push("model_entities");
        }
        let src_layouts: HashSet<&str> = source.layouts.iter().map(String::as_str).collect();
        let dst_layouts: HashSet<&str> = result.layouts.iter().map(String::as_str).collect();
        if src_layouts != dst_layouts {
            changed.push("layouts");
        }
        if !changed.is_empty() {
            return Err(ConvertError::Failed(
                "RuntimeError",
                format!("DWG readback differs in {changed:?}: DXF={source:?}, DWG={result:?}"),
            ));
        }

        summary.insert("source".to_string(), serde_json::to_value(&source).unwrap());
        summary.insert(
            "insunits".to_string(),
            Value::Number(result.insunits.into()),
        );
        summary.insert(
            "total_entities".to_string(),
            Value::Number(result.total_entities.into()),
        );
        summary.insert(
            "model_entities".to_string(),
            Value::Number(result.model_entities.into()),
        );
        summary.insert(
            "layouts".to_string(),
            serde_json::to_value(&result.layouts).unwrap(),
        );
    }

    let parent = dst_resolved.parent().ok_or_else(|| {
        ConvertError::Failed(
            "OSError",
            "Destination path has no parent directory".to_string(),
        )
    })?;
    fs::create_dir_all(parent).map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;

    // Stage on destination volume; a failed cross-volume copy leaves any existing DWG intact.
    let staging = tempfile::Builder::new()
        .prefix(".cadmac-")
        .tempdir_in(parent)
        .map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;
    let staged = staging.path().join("delivery.dwg");
    move_file_cross_fs(&tmp_out, &staged)
        .map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;
    fs::rename(&staged, &dst_resolved)
        .map_err(|e| ConvertError::Failed("OSError", e.to_string()))?;

    summary.insert(
        "output".to_string(),
        Value::String(dst_resolved.to_string_lossy().to_string()),
    );
    Ok(summary)
}

pub fn run(args: &[String]) -> u8 {
    let mut input_dxf: Option<String> = None;
    let mut output_dwg: Option<String> = None;
    let mut version = "2018".to_string();
    let mut no_verify = false;
    let mut timeout: u64 = 120;
    let mut i = 0;
    let mut positional_only = false;

    while i < args.len() {
        let a = &args[i];
        if !positional_only {
            if a == "--" {
                positional_only = true;
                i += 1;
                continue;
            }
            if a == "-h" || a == "--help" {
                println!(
                    "usage: ac-tools dxf-to-dwg [-h] [--version {{2000,2004,2007,2010,2013,2018,R14}}] [--no-verify] [--timeout TIMEOUT] input_dxf [output_dwg]"
                );
                return 0;
            }
            if a == "--no-verify" {
                no_verify = true;
                i += 1;
                continue;
            }
            if a == "--version" {
                if i + 1 >= args.len() {
                    eprintln!("dxf-to-dwg: error: argument --version: expected one argument");
                    return 2;
                }
                version = args[i + 1].clone();
                if !DWG_VERSIONS.contains(&version.as_str()) {
                    eprintln!(
                        "dxf-to-dwg: error: argument --version: invalid choice: '{version}' (choose from {:?})",
                        DWG_VERSIONS
                    );
                    return 2;
                }
                i += 2;
                continue;
            }
            if let Some(val) = a.strip_prefix("--version=") {
                version = val.to_string();
                if !DWG_VERSIONS.contains(&version.as_str()) {
                    eprintln!(
                        "dxf-to-dwg: error: argument --version: invalid choice: '{version}' (choose from {:?})",
                        DWG_VERSIONS
                    );
                    return 2;
                }
                i += 1;
                continue;
            }
            if a == "--timeout" {
                if i + 1 >= args.len() {
                    eprintln!("dxf-to-dwg: error: argument --timeout: expected one argument");
                    return 2;
                }
                match args[i + 1].parse::<u64>() {
                    Ok(v) if (1..=3600).contains(&v) => timeout = v,
                    _ => {
                        eprintln!(
                            "dxf-to-dwg: error: argument --timeout: must be 1 to 3600 seconds, got: '{}'",
                            args[i + 1]
                        );
                        return 2;
                    }
                }
                i += 2;
                continue;
            }
            if let Some(val) = a.strip_prefix("--timeout=") {
                match val.parse::<u64>() {
                    Ok(v) if (1..=3600).contains(&v) => timeout = v,
                    _ => {
                        eprintln!(
                            "dxf-to-dwg: error: argument --timeout: must be 1 to 3600 seconds, got: '{val}'"
                        );
                        return 2;
                    }
                }
                i += 1;
                continue;
            }
            if a.starts_with('-') {
                eprintln!("dxf-to-dwg: error: unrecognized arguments: {a}");
                return 2;
            }
        }
        if input_dxf.is_none() {
            input_dxf = Some(a.clone());
        } else if output_dwg.is_none() {
            output_dwg = Some(a.clone());
        } else {
            eprintln!("dxf-to-dwg: error: unrecognized arguments: {a}");
            return 2;
        }
        i += 1;
    }

    let Some(input_dxf) = input_dxf else {
        eprintln!("dxf-to-dwg: error: the following arguments are required: input_dxf");
        return 2;
    };

    let src_path = PathBuf::from(&input_dxf);
    let dst_path = match output_dwg {
        Some(p) => PathBuf::from(p),
        None => src_path.with_extension("dwg"),
    };

    let (result, code) = match dxf_to_dwg(&src_path, &dst_path, &version, !no_verify, timeout) {
        Ok(mut info) => {
            info.insert("status".to_string(), Value::String("ok".to_string()));
            info.insert("verified".to_string(), Value::Bool(!no_verify));
            (Value::Object(info), 0)
        }
        Err(ConvertError::InputOrEnv(kind, msg)) => {
            let mut m = Map::new();
            m.insert("status".to_string(), Value::String("error".to_string()));
            m.insert(
                "reason".to_string(),
                Value::String(format!("{kind}: {msg}")),
            );
            (Value::Object(m), 2)
        }
        Err(ConvertError::Failed(kind, msg)) => {
            let mut m = Map::new();
            m.insert("status".to_string(), Value::String("failed".to_string()));
            m.insert(
                "reason".to_string(),
                Value::String(format!("{kind}: {msg}")),
            );
            (Value::Object(m), 1)
        }
        Err(ConvertError::FailedWithFields {
            kind,
            message,
            fields,
        }) => {
            let mut m = Map::new();
            m.insert("status".to_string(), Value::String("failed".to_string()));
            m.insert(
                "reason".to_string(),
                Value::String(format!("{kind}: {message}")),
            );
            for (k, v) in fields {
                m.insert(k.to_string(), v);
            }
            (Value::Object(m), 1)
        }
    };

    println!("{}", serde_json::to_string_pretty(&result).unwrap());
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::time::{Duration, Instant};
    use tempfile::TempDir;

    #[test]
    fn parse_readback_valid_and_invalid() {
        let ok = "__CAD_INSUNITS=4\n__CAD_TOTAL=3\n__CAD_MODEL=2\n__CAD_LAYOUT=Model\n__CAD_LAYOUT=图纸一\n__CAD_LAYOUT_COUNT=2\n";
        assert!(parse_readback(&ok.replace('\n', "\r\n")).is_ok());
        let info = parse_readback(ok).unwrap();
        assert_eq!(info.insunits, 4);
        assert_eq!(info.total_entities, 3);
        assert_eq!(info.model_entities, 2);
        assert_eq!(info.layouts, vec!["Model", "图纸一"]);

        assert!(parse_readback("").is_err());
        assert!(parse_readback(&ok.replace("__CAD_LAYOUT=图纸一\n", "")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_process_group() {
        let dir = TempDir::new().unwrap();
        let script = dir.path().join("hang.sh");
        fs::write(&script, "#!/bin/sh\nsleep 30 &\nsleep 30\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let start = Instant::now();
        let res = run_console(
            script.to_str().unwrap(),
            dir.path(),
            dir.path(),
            dir.path(),
            true,
            1,
        );
        assert!(res.is_err());
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn rejects_invalid_destinations_before_console_lookup() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("project.dxf");
        fs::write(&src, b"DXF").unwrap();
        let hardlink = dir.path().join("alias.dwg");
        fs::hard_link(&src, &hardlink).unwrap();
        let subdir = dir.path().join("dir.dwg");
        fs::create_dir(&subdir).unwrap();
        let bad_ext = dir.path().join("bad.pdf");

        #[allow(unused_mut)]
        let mut targets = vec![src.clone(), hardlink, subdir, bad_ext];
        #[cfg(unix)]
        {
            let symlink_dst = dir.path().join("link.dwg");
            std::os::unix::fs::symlink(&src, &symlink_dst).unwrap();
            targets.push(symlink_dst);
        }

        for dst in &targets {
            let err = dxf_to_dwg(&src, dst, "2018", true, 10).unwrap_err();
            assert!(matches!(err, ConvertError::InputOrEnv(_, _)));
        }
    }

    #[test]
    fn dwg_version_magic_table_is_complete() {
        let cases = [
            ("R14", b"AC1014"),
            ("2000", b"AC1015"),
            ("2004", b"AC1018"),
            ("2007", b"AC1021"),
            ("2010", b"AC1024"),
            ("2013", b"AC1027"),
            ("2018", b"AC1032"),
        ];
        assert_eq!(cases.len(), DWG_VERSIONS.len());
        for (ver, expected) in cases {
            assert_eq!(expected_dwg_magic(ver), Some(expected));
        }
        assert_eq!(expected_dwg_magic("1999"), None);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_dwg_version_mismatch_and_truncated_header_preserving_existing_file() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("plan.dxf");
        let dst = dir.path().join("plan.dwg");
        let sentinel = b"PREVIOUS_DELIVERY_BYTES_KEEP_INTACT";
        fs::write(&src, b"DXF").unwrap();
        fs::write(&dst, sentinel).unwrap();

        let make_fake_console = |name: &str, payload: &str| -> PathBuf {
            let p = dir.path().join(name);
            let script = format!(
                "#!/bin/sh\n\
out=$(sed -n 's/.*\"_.SAVEAS\" \"[^\"]*\" \"\\([^\"]*\\)\".*/\\1/p' \"$4\")\n\
if [ -n \"$out\" ]; then printf '%s' '{payload}' > \"$out\"; fi\n\
printf '__CAD_INSUNITS=4\\n__CAD_TOTAL=1\\n__CAD_MODEL=1\\n__CAD_LAYOUT=Model\\n__CAD_LAYOUT_COUNT=1\\n'\n"
            );
            fs::write(&p, script).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
            p
        };

        // 1. Requested --version 2000 (AC1015) but console writes AC1032 with matching readback
        let mismatch_bin = make_fake_console("fake_ac1032.sh", "AC1032fake_payload");
        let err = dxf_to_dwg_with_console(&src, &dst, "2000", true, 10, mismatch_bin.to_str())
            .unwrap_err();
        match err {
            ConvertError::FailedWithFields {
                message, fields, ..
            } => {
                assert!(
                    message.contains("2000")
                        && message.contains("AC1015")
                        && message.contains("AC1032"),
                    "{message}"
                );
                let map: std::collections::HashMap<&str, Value> = fields.into_iter().collect();
                assert_eq!(map["requested_version"], Value::String("2000".to_string()));
                assert_eq!(map["expected_magic"], Value::String("AC1015".to_string()));
                assert_eq!(map["actual_magic"], Value::String("AC1032".to_string()));
            }
            other => panic!("expected FailedWithFields, got {other:?}"),
        }
        assert_eq!(fs::read(&dst).unwrap(), sentinel);

        // 2. Truncated < 6 byte header (AC10) -> rejected, existing file untouched
        let short_bin = make_fake_console("fake_short.sh", "AC10");
        let err =
            dxf_to_dwg_with_console(&src, &dst, "2018", true, 10, short_bin.to_str()).unwrap_err();
        match err {
            ConvertError::FailedWithFields {
                message, fields, ..
            } => {
                assert!(message.contains("Truncated DWG header"), "{message}");
                let map: std::collections::HashMap<&str, Value> = fields.into_iter().collect();
                assert_eq!(map["requested_version"], Value::String("2018".to_string()));
                assert_eq!(map["expected_magic"], Value::String("AC1032".to_string()));
                assert_eq!(map["actual_magic"], Value::String("AC10".to_string()));
            }
            other => panic!("expected FailedWithFields, got {other:?}"),
        }
        assert_eq!(fs::read(&dst).unwrap(), sentinel);

        // 3. Matching version 2000 -> AC1015 succeeds and publishes
        let ok_bin = make_fake_console("fake_ac1015.sh", "AC1015valid_2000_dwg");
        let ok = dxf_to_dwg_with_console(&src, &dst, "2000", true, 10, ok_bin.to_str()).unwrap();
        assert_eq!(ok["version_magic"], Value::String("AC1015".to_string()));
        assert_eq!(fs::read(&dst).unwrap(), b"AC1015valid_2000_dwg");
    }
}
