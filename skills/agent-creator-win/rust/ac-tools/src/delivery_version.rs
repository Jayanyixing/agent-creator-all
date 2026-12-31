use crate::protected_io::{
    is_dir_like_path, lstat_path, open_read_nonblock, stat_file, stat_path, FileStat,
};
use indexmap::IndexMap;
use serde::{de, Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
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

// serde_json::Value normally keeps only the last occurrence of an object key.
// Check decoded keys (including Unicode escapes) before any insertion.
pub(crate) struct UniqueJson(pub(crate) Value);

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = UniqueJson;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON value with unique object keys")
            }

            fn visit_map<A: de::MapAccess<'de>>(
                self,
                mut input: A,
            ) -> Result<UniqueJson, A::Error> {
                let mut object = Map::new();
                while let Some(key) = input.next_key::<String>()? {
                    if object.contains_key(&key) {
                        return Err(de::Error::custom(format!(
                            "Duplicate version record key: {key}"
                        )));
                    }
                    object.insert(key, input.next_value::<UniqueJson>()?.0);
                }
                Ok(UniqueJson(Value::Object(object)))
            }

            fn visit_seq<A: de::SeqAccess<'de>>(
                self,
                mut input: A,
            ) -> Result<UniqueJson, A::Error> {
                let mut array = Vec::new();
                while let Some(item) = input.next_element::<UniqueJson>()? {
                    array.push(item.0);
                }
                Ok(UniqueJson(Value::Array(array)))
            }
            fn visit_str<E>(self, value: &str) -> Result<UniqueJson, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_bool<E>(self, value: bool) -> Result<UniqueJson, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_i64<E>(self, value: i64) -> Result<UniqueJson, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_u64<E>(self, value: u64) -> Result<UniqueJson, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_f64<E>(self, value: f64) -> Result<UniqueJson, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_unit<E>(self) -> Result<UniqueJson, E> {
                Ok(UniqueJson(Value::Null))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

#[derive(Debug)]
enum HashError {
    NotFound,
    Other(String),
}

#[path = "../../paths.rs"]
mod paths;
pub use paths::{canonicalize_strict, resolve_best_effort, resolve_output_parent};

/// The receipt directory is physical, but the caller can use another
/// spelling of the project (including a symlinked working directory).
/// Rebase at the deepest shared directory, leaving the tail and leaf live.
fn review_path(path: &Path, receipt: &Path, parent: &Path) -> Result<PathBuf, String> {
    // On Windows, `std::path::absolute` calls GetFullPathNameW which silently collapses
    // `<regular_file>/..` before we can inspect it. Validate any `..` prefix on the raw
    // path first with `canonicalize_strict`.
    let mut absolute = if let Some(raw_prefix) = path.ancestors().find(|part| part.ends_with(".."))
    {
        let base = canonicalize_strict(raw_prefix).map_err(|e| e.to_string())?;
        base.join(path.strip_prefix(raw_prefix).unwrap())
    } else {
        std::path::absolute(path).map_err(|e| e.to_string())?
    };
    let identity = |dir: &Path| stat_path(dir).map(|s| s.id).map_err(|e| e.to_string());
    let mut live_link = None;
    if let Some(prefix) = absolute.ancestors().find(|part| part.ends_with("..")) {
        // Resolve *through* the last parent step. A link followed by ".."
        // need not lead back to the directory holding the link.
        let base = canonicalize_strict(prefix).map_err(|e| e.to_string())?;
        absolute = base.join(absolute.strip_prefix(prefix).unwrap());
    } else if path.is_relative()
        && receipt.is_relative()
        && !receipt.components().any(|p| p == Component::ParentDir)
    {
        // Only an explicitly named common project identifies a logical
        // branch. Keep links below it, including a switchable version link.
        // Match leading entries by lstat identity so case-insensitive volumes
        // (APFS) recognize `Proj/` vs `proj/` and identical symlink entries
        // `Entry/` vs `entry/` without equating distinct symlinks.
        let record = std::path::absolute(receipt).map_err(|e| e.to_string())?;
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let rec_rel = record.parent().and_then(|p| p.strip_prefix(&cwd).ok());
        let src_rel = absolute.parent().and_then(|p| p.strip_prefix(&cwd).ok());
        if let (Some(rec_rel), Some(src_rel)) = (rec_rel, src_rel) {
            let mut r_cur = cwd.clone();
            let mut s_cur = cwd.clone();
            let mut shared_src: Option<PathBuf> = None;
            for (rc, sc) in rec_rel.components().zip(src_rel.components()) {
                r_cur.push(rc.as_os_str());
                s_cur.push(sc.as_os_str());
                let same_step = if rc == sc {
                    true
                } else {
                    matches!(
                        (lstat_path(&r_cur), lstat_path(&s_cur)),
                        (Ok(rm), Ok(sm)) if rm.id == sm.id
                    )
                };
                if !same_step {
                    break;
                }
                shared_src = Some(s_cur.clone());
            }
            if let Some(shared) = shared_src {
                // Keep the entire chain, starting at the outermost switchable
                // branch. Replacing either link must be visible to verify.
                live_link = absolute
                    .ancestors()
                    .skip(1)
                    .take_while(|dir| *dir != shared.as_path())
                    .filter(|dir| dir.is_symlink())
                    .last();
            }
        }
    }
    if absolute.starts_with(parent) {
        return Ok(absolute);
    }
    let mut aliases = HashMap::new();
    // If a directory occurs twice (e.g. a link back to the project), keep
    // the first spelling so a later switch of the link is still detected.
    for dir in live_link.unwrap_or(&absolute).ancestors().skip(1) {
        aliases.insert(identity(dir)?, dir);
    }
    for dir in parent.ancestors() {
        if let Some(shared) = aliases.get(&identity(dir)?) {
            return Ok(dir.join(absolute.strip_prefix(shared).unwrap()));
        }
    }
    Ok(absolute)
}

/// Lexical `os.path.relpath(target, base_dir)` normalized with POSIX `/` separators.
fn relpath(target: &Path, base_dir: &Path) -> String {
    let t_comps: Vec<_> = target.components().collect();
    let b_comps: Vec<_> = base_dir.components().collect();
    let mut common = 0;
    while common < t_comps.len() && common < b_comps.len() && t_comps[common] == b_comps[common] {
        common += 1;
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in common..b_comps.len() {
        parts.push("..".to_string());
    }
    for comp in &t_comps[common..] {
        parts.push(comp.as_os_str().to_string_lossy().replace('\\', "/"));
    }
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

fn same_stat(a: &FileStat, b: &FileStat) -> bool {
    a.id == b.id && a.size == b.size && a.mtime == b.mtime && a.ctime == b.ctime
}

// Resolve directory aliases (including the macOS temporary directory) before computing
// relative names, while preserving the reviewed leaf if it is a symlink.
fn physical_parent_path(path: &Path) -> Result<PathBuf, String> {
    let leaf = path
        .file_name()
        .ok_or_else(|| format!("Invalid path: {}", path.display()))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(canonicalize_strict(parent)
        .map_err(|e| e.to_string())?
        .join(leaf))
}

fn open_regular(path: &Path) -> std::io::Result<File> {
    let initial_meta = fs::metadata(path)?;
    if !initial_meta.is_file() {
        return Err(std::io::Error::other(format!(
            "Expected a regular file: {}",
            path.display()
        )));
    }
    let initial = stat_path(path)?;
    let file = open_read_nonblock(path)?;
    let opened_meta = file.metadata()?;
    let opened = stat_file(&file)?;
    if !opened_meta.is_file() || !same_stat(&initial, &opened) {
        return Err(std::io::Error::other(format!(
            "File changed while opening: {}",
            path.display()
        )));
    }
    Ok(file)
}

fn hash_regular_file(path: &Path, root: Option<&Path>) -> Result<String, HashError> {
    let mut file = open_regular(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            HashError::NotFound
        } else {
            HashError::Other(e.to_string())
        }
    })?;
    let start = stat_file(&file).map_err(|e| HashError::Other(e.to_string()))?;
    if let Some(root) = root {
        let resolved = canonicalize_strict(path).map_err(|e| HashError::Other(e.to_string()))?;
        let current = stat_path(&resolved).map_err(|e| HashError::Other(e.to_string()))?;
        if !resolved.starts_with(root) || !same_stat(&start, &current) {
            return Err(HashError::Other(format!(
                "Artifact outside root or changed: {}",
                path.display()
            )));
        }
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

    let end = stat_path(path).map_err(|e| HashError::Other(e.to_string()))?;
    if !same_stat(&start, &end) {
        return Err(HashError::Other(format!(
            "File changed while hashing: {}",
            path.display()
        )));
    }

    Ok(hex::encode(hasher.finalize()))
}

fn hash_many_parallel(paths: &[PathBuf], root: Option<&Path>) -> Vec<Result<String, HashError>> {
    if paths.len() <= 1 {
        return paths.iter().map(|p| hash_regular_file(p, root)).collect();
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
                    .map(|(offset, p)| (start_idx + offset, hash_regular_file(p, root)))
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
    if is_dir_like_path(receipt_str) {
        return Err(format!("Invalid receipt path: {receipt_str}"));
    }
    let receipt_path = Path::new(receipt_str);
    let receipt_abs = physical_parent_path(receipt_path)?;
    let receipt_parent = receipt_abs
        .parent()
        .ok_or_else(|| format!("Invalid receipt path: {receipt_str}"))?;
    let receipt_resolved = resolve_best_effort(&receipt_abs);
    let receipt_stat = stat_path(&receipt_abs).ok();

    let mut planned: Vec<(String, String, PathBuf)> = Vec::with_capacity(reviews.len());
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut identities = HashSet::new();

    for (filename, scope) in reviews {
        if is_dir_like_path(filename) {
            return Err(format!("Invalid artifact path: {filename}"));
        }
        let path_abs = review_path(Path::new(filename), receipt_path, receipt_parent)?;
        let name = relpath(&path_abs, receipt_parent);
        let path_resolved = resolve_best_effort(&path_abs);
        let st = stat_path(&path_abs).map_err(|e| e.to_string())?;
        let identity = st.id;
        let same_inode = receipt_stat.as_ref().is_some_and(|r| r.id == identity);
        if scope.trim().is_empty()
            || seen_names.contains(&name)
            || path_resolved == receipt_resolved
            || same_inode
            || !identities.insert(identity)
        {
            return Err(format!(
                "Each distinct artifact needs a review scope: {filename}"
            ));
        }
        seen_names.insert(name.clone());
        planned.push((name, scope.clone(), path_abs));
    }

    let hash_paths: Vec<PathBuf> = planned.iter().map(|(_, _, p)| p.clone()).collect();
    let hashes = hash_many_parallel(&hash_paths, None);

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
    let temp_path = temp.into_temp_path();

    match fs::hard_link(&temp_path, &receipt_abs) {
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

fn verify_cmd(receipt_str: &str, root: Option<&Path>) -> (Value, u8) {
    match verify_impl(receipt_str, root) {
        Ok((val, code)) => (val, code),
        Err(reason) => {
            let mut m = Map::new();
            m.insert("status".to_string(), Value::String("pending".to_string()));
            m.insert("reason".to_string(), Value::String(reason));
            (Value::Object(m), 2)
        }
    }
}

fn verify_impl(receipt_str: &str, root: Option<&Path>) -> Result<(Value, u8), String> {
    if is_dir_like_path(receipt_str) {
        return Err(format!("Invalid receipt path: {receipt_str}"));
    }
    let receipt_path = Path::new(receipt_str);
    let receipt_abs = physical_parent_path(receipt_path)?;
    let receipt_parent = receipt_abs
        .parent()
        .ok_or_else(|| format!("Invalid receipt path: {receipt_str}"))?;

    let root = root
        .map(canonicalize_strict)
        .transpose()
        .map_err(|e| format!("Invalid root: {e}"))?;
    if root.as_ref().is_some_and(|p| !p.is_dir()) {
        return Err("Expected a directory for --root".into());
    }
    let mut receipt = open_regular(&receipt_abs).map_err(|e| e.to_string())?;
    let receipt_stat = stat_file(&receipt).map_err(|e| e.to_string())?;
    let mut identities = HashSet::from([receipt_stat.id]);
    let mut raw = String::new();
    receipt
        .read_to_string(&mut raw)
        .map_err(|e| e.to_string())?;
    let UniqueJson(document) = serde_json::from_str(&raw).map_err(|e| e.to_string())?;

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
            || is_dir_like_path(name)
            || Path::new(name).is_absolute()
            || scope.is_none_or(|s| s.trim().is_empty())
            || sha256.is_none_or(|h| !is_lower_hex_64(h))
        {
            return Err(format!("Invalid version entry: {name}"));
        }
        let candidate = receipt_parent.join(name);
        // Trusted project receipts can refer to sibling directories. With an explicit
        // boundary, preflight every resolved artifact before reading any of them.
        if let Some(root) = &root {
            let resolved = match canonicalize_strict(&candidate) {
                Ok(real) => real,
                Err(e) if e.kind() == ErrorKind::NotFound => resolve_best_effort(&candidate),
                Err(e) => return Err(e.to_string()),
            };
            if !resolved.starts_with(root) {
                return Err(format!("Artifact outside root: {name}"));
            }
        }
        if let Ok(st) = stat_path(&candidate) {
            if !identities.insert(st.id) {
                return Err(format!("Duplicate artifact or receipt alias: {name}"));
            }
        }
        entries.push((
            name.clone(),
            scope.unwrap().to_string(),
            sha256.unwrap().to_string(),
            candidate,
        ));
    }

    let hash_paths: Vec<PathBuf> = entries.iter().map(|(_, _, _, p)| p.clone()).collect();
    let hashes = hash_many_parallel(&hash_paths, root.as_deref());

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
            let mut root = None;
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
                        println!(
                            "usage: ac-tools delivery-version verify receipt [--root PROJECT_DIR]"
                        );
                        return 0;
                    }
                    if a == "--root" || a.starts_with("--root=") {
                        let value = if let Some(value) = a.strip_prefix("--root=") {
                            value
                        } else {
                            i += 1;
                            let Some(value) = args.get(i).filter(|v| !v.starts_with('-')) else {
                                eprintln!("delivery-version verify: --root requires a directory");
                                return 2;
                            };
                            value.as_str()
                        };
                        root = Some(Path::new(value));
                        i += 1;
                        continue;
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
            let (val, code) = verify_cmd(&receipt, root);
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
        let (v1, c1) = verify_cmd(moved_receipt.to_str().unwrap(), None);
        assert_eq!(c1, 0);
        assert_eq!(v1["status"], "matched");

        // Modify + delete detection
        fs::write(moved.join("平面.pdf"), b"replotted").unwrap();
        fs::remove_file(moved.join("平面.dwg")).unwrap();
        let (v2, c2) = verify_cmd(moved_receipt.to_str().unwrap(), None);
        assert_eq!(c2, 1);
        assert_eq!(v2["status"], "mismatch");
        assert_eq!(v2["files"][0]["status"], "missing");
        assert_eq!(v2["files"][1]["status"], "changed");
    }

    #[test]
    fn duplicate_json_keys_are_rejected_before_mapping() {
        for raw in [
            r#"{"files":{}, "files":{}}"#,
            r#"{"files":{"a.pdf":{}, "\u0061.pdf":{}}}"#,
            r#"{"files":{"a.pdf":{"scope":"first","scope":"last"}}}"#,
        ] {
            assert!(serde_json::from_str::<UniqueJson>(raw).is_err());
        }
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
        let (v2, c2) = verify_cmd(receipt.to_str().unwrap(), None);
        assert_eq!(c2, 2);
        assert_eq!(v2["status"], "pending");

        // R20 (O3): verify --root must reject macOS `<regular_file>/..` traversal.
        let reg_blocker = dir.path().join("reg_blocker");
        fs::write(&reg_blocker, b"FILE").unwrap();
        let pdf = dir.path().join("ok.pdf");
        fs::write(&pdf, b"PDF").unwrap();
        let ok_receipt = dir.path().join("ok.json");
        let (_, rc_rec) = record_cmd(
            ok_receipt.to_str().unwrap(),
            &[(pdf.to_string_lossy().to_string(), "p1".to_string())],
        );
        assert_eq!(rc_rec, 0);
        let bad_root = reg_blocker.join("..");
        let (vr, cr) = verify_cmd(ok_receipt.to_str().unwrap(), Some(&bad_root));
        assert_eq!(cr, 2, "verify --root <regfile>/.. must fail: {vr}");
        assert_eq!(vr["status"], "pending");
    }
}
