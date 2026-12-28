use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use tempfile::NamedTempFile;

const CHUNK_SIZE: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
struct FileEntry {
    scope: String,
    sha256: String,
}

#[derive(Debug, Serialize)]
struct ReceiptDocument {
    schema_version: i64,
    files: IndexMap<String, FileEntry>,
}

#[derive(Debug)]
enum HashError {
    NotFound,
    Other(String),
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

fn absolute_lexical(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(normalize_lexical(path))
    } else {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        Ok(normalize_lexical(&cwd.join(path)))
    }
}

/// Match Python's `Path.resolve()` even for non-existent leaves or dangling symlinks
/// (crucial on macOS where `/var` -> `/private/var`).
pub fn resolve_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let mut cur = absolute_lexical(path).unwrap_or_else(|_| path.to_path_buf());
    for _ in 0..40 {
        if let Ok(canon) = fs::canonicalize(&cur) {
            return canon;
        }
        if let Ok(link_target) = fs::read_link(&cur) {
            let next = if link_target.is_absolute() {
                link_target
            } else {
                cur.parent()
                    .map(|p| p.join(&link_target))
                    .unwrap_or(link_target)
            };
            cur = normalize_lexical(&next);
            continue;
        }
        break;
    }
    let mut existing = cur.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        if let Some(name) = existing.file_name() {
            tail.push(name.to_os_string());
        } else {
            break;
        }
        match existing.parent() {
            Some(p) if !p.as_os_str().is_empty() => existing = p,
            _ => break,
        }
    }
    let mut base = fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    base
}

/// Lexical `os.path.relpath(target, base_dir)`.
fn relpath(target: &Path, base_dir: &Path) -> String {
    let t_comps: Vec<_> = target.components().collect();
    let b_comps: Vec<_> = base_dir.components().collect();
    let mut common = 0;
    while common < t_comps.len() && common < b_comps.len() && t_comps[common] == b_comps[common] {
        common += 1;
    }
    let mut out = PathBuf::new();
    for _ in common..b_comps.len() {
        out.push("..");
    }
    for comp in &t_comps[common..] {
        out.push(comp.as_os_str());
    }
    if out.as_os_str().is_empty() {
        ".".to_string()
    } else {
        out.to_string_lossy().to_string()
    }
}

fn same_stat(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.size() == b.size()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}

fn hash_regular_file(path: &Path) -> Result<String, HashError> {
    let meta = fs::metadata(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            HashError::NotFound
        } else {
            HashError::Other(e.to_string())
        }
    })?;
    if (meta.mode() & u32::from(libc::S_IFMT)) != u32::from(libc::S_IFREG) {
        return Err(HashError::Other(format!(
            "Expected a regular file: {}",
            path.display()
        )));
    }

    let mut file = File::open(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            HashError::NotFound
        } else {
            HashError::Other(e.to_string())
        }
    })?;
    let start = file
        .metadata()
        .map_err(|e| HashError::Other(e.to_string()))?;
    if (start.mode() & u32::from(libc::S_IFMT)) != u32::from(libc::S_IFREG) {
        return Err(HashError::Other(format!(
            "Expected a regular file: {}",
            path.display()
        )));
    }

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| HashError::Other(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }

    let end = fs::metadata(path).map_err(|e| HashError::Other(e.to_string()))?;
    if !same_stat(&start, &end) {
        return Err(HashError::Other(format!(
            "File changed while hashing: {}",
            path.display()
        )));
    }

    Ok(hex::encode(hasher.finalize()))
}

fn hash_many_parallel(paths: &[PathBuf]) -> Vec<Result<String, HashError>> {
    if paths.len() <= 1 {
        return paths.iter().map(|p| hash_regular_file(p)).collect();
    }
    let max_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
        .min(paths.len());

    let mut results: Vec<Option<Result<String, HashError>>> =
        (0..paths.len()).map(|_| None).collect();
    let chunk_size = paths.len().div_ceil(max_threads);

    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for (chunk_idx, chunk) in paths.chunks(chunk_size).enumerate() {
            let start_idx = chunk_idx * chunk_size;
            handles.push(s.spawn(move || {
                chunk
                    .iter()
                    .enumerate()
                    .map(|(offset, p)| (start_idx + offset, hash_regular_file(p)))
                    .collect::<Vec<_>>()
            }));
        }
        for h in handles {
            for (idx, res) in h.join().expect("hashing worker panicked") {
                results[idx] = Some(res);
            }
        }
    });

    results.into_iter().map(|r| r.unwrap()).collect()
}

fn is_lower_hex_64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn record_cmd(receipt_str: &str, reviews: &[(String, String)]) -> (Value, u8) {
    match record_impl(receipt_str, reviews) {
        Ok(val) => (val, 0),
        Err(reason) => {
            let mut m = Map::new();
            m.insert("status".to_string(), Value::String("pending".to_string()));
            m.insert("reason".to_string(), Value::String(reason));
            (Value::Object(m), 2)
        }
    }
}

fn record_impl(receipt_str: &str, reviews: &[(String, String)]) -> Result<Value, String> {
    let receipt_path = Path::new(receipt_str);
    let receipt_abs = absolute_lexical(receipt_path)?;
    let receipt_parent = receipt_abs
        .parent()
        .ok_or_else(|| format!("Invalid receipt path: {receipt_str}"))?;
    let receipt_resolved = resolve_best_effort(&receipt_abs);
    let receipt_meta = fs::metadata(&receipt_abs).ok();

    let mut planned: Vec<(String, String, PathBuf)> = Vec::with_capacity(reviews.len());
    let mut seen_names: HashSet<String> = HashSet::new();

    for (filename, scope) in reviews {
        let path_abs = absolute_lexical(Path::new(filename))?;
        let name = relpath(&path_abs, receipt_parent);
        let path_resolved = resolve_best_effort(&path_abs);
        let same_inode = match (&receipt_meta, fs::metadata(&path_abs).ok()) {
            (Some(rm), Some(pm)) => rm.dev() == pm.dev() && rm.ino() == pm.ino(),
            _ => false,
        };
        if scope.trim().is_empty()
            || seen_names.contains(&name)
            || path_resolved == receipt_resolved
            || same_inode
        {
            return Err(format!(
                "Each distinct artifact needs a review scope: {filename}"
            ));
        }
        seen_names.insert(name.clone());
        planned.push((name, scope.clone(), path_abs));
    }

    let hash_paths: Vec<PathBuf> = planned.iter().map(|(_, _, p)| p.clone()).collect();
    let hashes = hash_many_parallel(&hash_paths);

    let mut files: IndexMap<String, FileEntry> = IndexMap::with_capacity(planned.len());
    for ((name, scope, path_abs), res) in planned.into_iter().zip(hashes) {
        let sha256 = match res {
            Ok(h) => h,
            Err(HashError::NotFound) => {
                return Err(format!(
                    "No such file or directory: '{}'",
                    path_abs.display()
                ));
            }
            Err(HashError::Other(msg)) => return Err(msg),
        };
        files.insert(name, FileEntry { scope, sha256 });
    }

    let document = ReceiptDocument {
        schema_version: 1,
        files: files.clone(),
    };
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?
    );

    // Publish atomically without replacing any existing receipt.
    let mut temp = NamedTempFile::new_in(receipt_parent).map_err(|e| e.to_string())?;
    temp.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    temp.flush().map_err(|e| e.to_string())?;

    match fs::hard_link(temp.path(), &receipt_abs) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            return Err(format!("File exists: '{}'", receipt_path.display()));
        }
        Err(_) => {
            // exFAT / NAS fallback: exclusive creation never overwrites an existing receipt.
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&receipt_abs)
                .map_err(|e| e.to_string())?;
            f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
            f.flush().map_err(|e| e.to_string())?;
        }
    }

    let mut out = Map::new();
    out.insert("status".to_string(), Value::String("recorded".to_string()));
    out.insert(
        "receipt".to_string(),
        Value::String(receipt_str.to_string()),
    );
    out.insert(
        "files".to_string(),
        serde_json::to_value(&files).map_err(|e| e.to_string())?,
    );
    Ok(Value::Object(out))
}

fn verify_cmd(receipt_str: &str) -> (Value, u8) {
    match verify_impl(receipt_str) {
        Ok((val, code)) => (val, code),
        Err(reason) => {
            let mut m = Map::new();
            m.insert("status".to_string(), Value::String("pending".to_string()));
            m.insert("reason".to_string(), Value::String(reason));
            (Value::Object(m), 2)
        }
    }
}

fn verify_impl(receipt_str: &str) -> Result<(Value, u8), String> {
    let receipt_path = Path::new(receipt_str);
    let receipt_abs = absolute_lexical(receipt_path)?;
    let receipt_parent = receipt_abs
        .parent()
        .ok_or_else(|| format!("Invalid receipt path: {receipt_str}"))?;

    let raw = fs::read_to_string(&receipt_abs).map_err(|e| e.to_string())?;
    let document: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;

    let obj = document
        .as_object()
        .ok_or_else(|| "Invalid or empty version record".to_string())?;
    let sv = obj
        .get("schema_version")
        .and_then(|v| v.as_i64())
        .filter(|&v| v == 1);
    let files_map = obj.get("files").and_then(|v| v.as_object());
    if sv.is_none() || files_map.is_none() || files_map.unwrap().is_empty() {
        return Err("Invalid or empty version record".to_string());
    }
    let files_map = files_map.unwrap();

    let mut entries: Vec<(String, String, String, PathBuf)> = Vec::with_capacity(files_map.len());
    for (name, entry) in files_map {
        let entry_obj = entry.as_object();
        let scope = entry_obj
            .and_then(|o| o.get("scope"))
            .and_then(|v| v.as_str());
        let sha256 = entry_obj
            .and_then(|o| o.get("sha256"))
            .and_then(|v| v.as_str());
        if name.is_empty()
            || Path::new(name).is_absolute()
            || scope.is_none_or(|s| s.trim().is_empty())
            || sha256.is_none_or(|h| !is_lower_hex_64(h))
        {
            return Err(format!("Invalid version entry: {name}"));
        }
        entries.push((
            name.clone(),
            scope.unwrap().to_string(),
            sha256.unwrap().to_string(),
            receipt_parent.join(name),
        ));
    }

    let hash_paths: Vec<PathBuf> = entries.iter().map(|(_, _, _, p)| p.clone()).collect();
    let hashes = hash_many_parallel(&hash_paths);

    let mut results = Vec::with_capacity(entries.len());
    let mut states = HashSet::new();

    for ((name, scope, expected_sha256, _), res) in entries.into_iter().zip(hashes) {
        let mut item = Map::new();
        item.insert("file".to_string(), Value::String(name));
        item.insert("scope".to_string(), Value::String(scope));
        item.insert(
            "expected_sha256".to_string(),
            Value::String(expected_sha256.clone()),
        );
        match res {
            Ok(actual) => {
                let st = if actual == expected_sha256 {
                    "matched"
                } else {
                    "changed"
                };
                item.insert("actual_sha256".to_string(), Value::String(actual));
                item.insert("status".to_string(), Value::String(st.to_string()));
                states.insert(st);
            }
            Err(HashError::NotFound) => {
                item.insert("status".to_string(), Value::String("missing".to_string()));
                states.insert("missing");
            }
            Err(HashError::Other(reason)) => {
                item.insert(
                    "status".to_string(),
                    Value::String("unverified".to_string()),
                );
                item.insert("reason".to_string(), Value::String(reason));
                states.insert("unverified");
            }
        }
        results.push(Value::Object(item));
    }

    let (status, code) = if states.contains("unverified") {
        ("pending", 2)
    } else if states.len() == 1 && states.contains("matched") {
        ("matched", 0)
    } else {
        ("mismatch", 1)
    };

    let mut out = Map::new();
    out.insert("status".to_string(), Value::String(status.to_string()));
    out.insert("files".to_string(), Value::Array(results));
    Ok((Value::Object(out), code))
}

pub fn run(args: &[String]) -> u8 {
    if args.is_empty() {
        eprintln!("usage: ac-tools delivery-version {{record,verify}} ...");
        return 2;
    }
    if args[0] == "-h" || args[0] == "--help" {
        println!(
            "usage: ac-tools delivery-version {{record,verify}} ...\n\
             \n\
             Bind review scopes to file versions and verify the bytes before delivery."
        );
        return 0;
    }

    match args[0].as_str() {
        "record" => {
            let mut receipt: Option<String> = None;
            let mut reviews: Vec<(String, String)> = Vec::new();
            let mut i = 1;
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
                            "usage: ac-tools delivery-version record receipt --review FILE SCOPE [--review FILE SCOPE ...]"
                        );
                        return 0;
                    }
                    if a == "--review" {
                        if i + 2 >= args.len() {
                            eprintln!("delivery-version record: error: argument --review: expected 2 arguments");
                            return 2;
                        }
                        reviews.push((args[i + 1].clone(), args[i + 2].clone()));
                        i += 3;
                        continue;
                    }
                    if a.starts_with('-') {
                        eprintln!("delivery-version record: error: unrecognized arguments: {a}");
                        return 2;
                    }
                }
                if receipt.is_none() {
                    receipt = Some(a.clone());
                } else {
                    eprintln!("delivery-version record: error: unrecognized arguments: {a}");
                    return 2;
                }
                i += 1;
            }
            let Some(receipt) = receipt else {
                eprintln!(
                    "delivery-version record: error: the following arguments are required: receipt"
                );
                return 2;
            };
            if reviews.is_empty() {
                eprintln!(
                    "delivery-version record: error: the following arguments are required: --review"
                );
                return 2;
            }
            let (val, code) = record_cmd(&receipt, &reviews);
            println!("{}", serde_json::to_string_pretty(&val).unwrap());
            code
        }
        "verify" => {
            let mut receipt: Option<String> = None;
            let mut i = 1;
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
                        println!("usage: ac-tools delivery-version verify receipt");
                        return 0;
                    }
                    if a.starts_with('-') {
                        eprintln!("delivery-version verify: error: unrecognized arguments: {a}");
                        return 2;
                    }
                }
                if receipt.is_none() {
                    receipt = Some(a.clone());
                } else {
                    eprintln!("delivery-version verify: error: unrecognized arguments: {a}");
                    return 2;
                }
                i += 1;
            }
            let Some(receipt) = receipt else {
                eprintln!(
                    "delivery-version verify: error: the following arguments are required: receipt"
                );
                return 2;
            };
            let (val, code) = verify_cmd(&receipt);
            println!("{}", serde_json::to_string_pretty(&val).unwrap());
            code
        }
        other => {
            eprintln!("delivery-version: error: invalid choice: '{other}' (choose from 'record', 'verify')");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn record_verify_relocation_change_and_rejections() {
        let dir = TempDir::new().unwrap();
        let proj = dir.path().join("项目 A");
        fs::create_dir(&proj).unwrap();
        let dwg = proj.join("平面.dwg");
        let pdf = proj.join("平面.pdf");
        fs::write(&dwg, b"DWG test bytes").unwrap();
        fs::write(&pdf, b"PDF test bytes").unwrap();
        let receipt = proj.join("复核.json");

        let (val, code) = record_cmd(
            receipt.to_str().unwrap(),
            &[
                (dwg.to_string_lossy().to_string(), "布局 A-01".to_string()),
                (
                    pdf.to_string_lossy().to_string(),
                    "第 2 页，轴网".to_string(),
                ),
            ],
        );
        assert_eq!(code, 0);
        assert_eq!(val["status"], "recorded");

        // Re-recording over existing receipt must fail and preserve original
        let orig = fs::read(&receipt).unwrap();
        let (_, code2) = record_cmd(
            receipt.to_str().unwrap(),
            &[(dwg.to_string_lossy().to_string(), "布局 B".to_string())],
        );
        assert_eq!(code2, 2);
        assert_eq!(fs::read(&receipt).unwrap(), orig);

        // Aliasing receipt to input file must fail and preserve input
        let (_, code3) = record_cmd(
            pdf.to_str().unwrap(),
            &[(pdf.to_string_lossy().to_string(), "页 1".to_string())],
        );
        assert_eq!(code3, 2);
        assert_eq!(fs::read(&pdf).unwrap(), b"PDF test bytes");

        // Relocation works because paths are relative
        let moved = dir.path().join("moved");
        fs::rename(&proj, &moved).unwrap();
        let moved_receipt = moved.join("复核.json");
        let (v1, c1) = verify_cmd(moved_receipt.to_str().unwrap());
        assert_eq!(c1, 0);
        assert_eq!(v1["status"], "matched");

        // Modify + delete detection
        fs::write(moved.join("平面.pdf"), b"replotted").unwrap();
        fs::remove_file(moved.join("平面.dwg")).unwrap();
        let (v2, c2) = verify_cmd(moved_receipt.to_str().unwrap());
        assert_eq!(c2, 1);
        assert_eq!(v2["status"], "mismatch");
        assert_eq!(v2["files"][0]["status"], "missing");
        assert_eq!(v2["files"][1]["status"], "changed");
    }

    #[test]
    fn non_regular_file_and_invalid_receipt_are_pending() {
        let dir = TempDir::new().unwrap();
        let subdir = dir.path().join("subdir");
        fs::create_dir(&subdir).unwrap();
        let receipt = dir.path().join("r.json");

        let (v, c) = record_cmd(
            receipt.to_str().unwrap(),
            &[(subdir.to_string_lossy().to_string(), "目录".to_string())],
        );
        assert_eq!(c, 2);
        assert_eq!(v["status"], "pending");
        assert!(!receipt.exists());

        fs::write(&receipt, r#"{"schema_version": 1.0, "files": {"a": {"scope":"x","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}}}"#).unwrap();
        let (v2, c2) = verify_cmd(receipt.to_str().unwrap());
        assert_eq!(c2, 2);
        assert_eq!(v2["status"], "pending");
    }
}
