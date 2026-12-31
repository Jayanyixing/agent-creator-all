//! File identity checks before creating destination folders.
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Strict POSIX canonicalization for existing paths: verifies the kernel can
/// resolve every intermediate component via `fs::metadata` BEFORE calling
/// `fs::canonicalize`, preventing macOS `realpath(3)` from silently collapsing
/// `<regular_file>/..`, `<missing_dir>/..`, or `<dangling_symlink>/..`.
#[allow(dead_code)]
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

#[cfg(not(windows))]
#[inline]
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

pub fn canonicalize_strict(path: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    if path.components().any(|c| c == Component::ParentDir) {
        let mut base = std::env::current_dir()
            .and_then(|d| fs::canonicalize(d).map(strip_verbatim_prefix))
            .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default());
        let mut invalid_parent = false;
        let mut invalid_err = None;
        let mut links = 40;
        walk_resolved(
            &mut base,
            path,
            &mut links,
            &mut invalid_parent,
            &mut invalid_err,
            false,
        );
        if invalid_parent {
            return Err(invalid_err.unwrap_or_else(|| {
                io::Error::other(format!("Invalid path traversal: '{}'", path.display()))
            }));
        }
        let _ = fs::metadata(&base)?;
        return fs::canonicalize(&base).map(strip_verbatim_prefix);
    }
    let _ = fs::metadata(path)?;
    fs::canonicalize(path).map(strip_verbatim_prefix)
}

fn walk_resolved(
    base: &mut PathBuf,
    path: &Path,
    links: &mut usize,
    invalid_parent: &mut bool,
    invalid_err: &mut Option<io::Error>,
    follow_dangling: bool,
) {
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if *invalid_parent {
                    base.push("..");
                    continue;
                }
                match fs::symlink_metadata(&*base) {
                    Ok(lm) if lm.file_type().is_symlink() => match fs::metadata(&*base) {
                        Ok(m) if m.is_dir() => {
                            match fs::canonicalize(&*base).map(strip_verbatim_prefix) {
                                Ok(canon) => match fs::symlink_metadata(canon.join("..")) {
                                    Ok(_) => {
                                        *base = canon;
                                        base.pop();
                                    }
                                    Err(e) => {
                                        *invalid_parent = true;
                                        invalid_err.get_or_insert(e);
                                        base.push("..");
                                    }
                                },
                                Err(e) => {
                                    *invalid_parent = true;
                                    invalid_err.get_or_insert(e);
                                    base.push("..");
                                }
                            }
                        }
                        Ok(_) => {
                            *invalid_parent = true;
                            invalid_err.get_or_insert_with(|| {
                                io::Error::other(format!("Not a directory: '{}'", base.display()))
                            });
                            base.push("..");
                        }
                        Err(e) => {
                            *invalid_parent = true;
                            invalid_err.get_or_insert(e);
                            base.push("..");
                        }
                    },
                    Ok(lm) if !lm.is_dir() => {
                        *invalid_parent = true;
                        invalid_err.get_or_insert_with(|| {
                            io::Error::other(format!("Not a directory: '{}'", base.display()))
                        });
                        base.push("..");
                    }
                    Ok(_) => match fs::symlink_metadata(base.join("..")) {
                        Ok(_) => {
                            base.pop();
                        }
                        Err(e) => {
                            *invalid_parent = true;
                            invalid_err.get_or_insert(e);
                            base.push("..");
                        }
                    },
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        base.pop();
                    }
                    Err(e) => {
                        *invalid_parent = true;
                        invalid_err.get_or_insert(e);
                        base.push("..");
                    }
                }
            }
            Component::Normal(part) => {
                if *invalid_parent {
                    base.push(part);
                    continue;
                }
                match fs::symlink_metadata(&*base) {
                    Ok(lm) => {
                        if lm.file_type().is_symlink() {
                            if !follow_dangling {
                                match fs::metadata(&*base) {
                                    Ok(m) if m.is_dir() => {}
                                    Ok(_) => {
                                        *invalid_parent = true;
                                        invalid_err.get_or_insert_with(|| {
                                            io::Error::other(format!(
                                                "Not a directory: '{}'",
                                                base.display()
                                            ))
                                        });
                                        base.push(part);
                                        continue;
                                    }
                                    Err(e) => {
                                        *invalid_parent = true;
                                        invalid_err.get_or_insert(e);
                                        base.push(part);
                                        continue;
                                    }
                                }
                            }
                        } else if !lm.is_dir() {
                            *invalid_parent = true;
                            invalid_err.get_or_insert_with(|| {
                                io::Error::other(format!("Not a directory: '{}'", base.display()))
                            });
                            base.push(part);
                            continue;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => {
                        *invalid_parent = true;
                        invalid_err.get_or_insert(e);
                        base.push(part);
                        continue;
                    }
                }
                base.push(part);
                match fs::symlink_metadata(&*base) {
                    Ok(lm) => {
                        if lm.file_type().is_symlink() {
                            if *links == 0 {
                                *invalid_parent = true;
                                invalid_err.get_or_insert_with(|| {
                                    io::Error::other(format!(
                                        "Too many symlink levels in '{}'",
                                        path.display()
                                    ))
                                });
                                continue;
                            }
                            if follow_dangling {
                                if let Ok(target) = fs::read_link(&*base) {
                                    *links -= 1;
                                    base.pop();
                                    walk_resolved(
                                        base,
                                        &target,
                                        links,
                                        invalid_parent,
                                        invalid_err,
                                        true,
                                    );
                                    continue;
                                }
                            } else {
                                // Never dereference a dangling or looped symlink for output paths so
                                // downstream `create_dir_all` or `..` cannot materialize or escape.
                                match fs::metadata(&*base) {
                                    Ok(_) => {
                                        if let Ok(target) = fs::read_link(&*base) {
                                            *links -= 1;
                                            base.pop();
                                            walk_resolved(
                                                base,
                                                &target,
                                                links,
                                                invalid_parent,
                                                invalid_err,
                                                false,
                                            );
                                            continue;
                                        }
                                    }
                                    Err(e) => {
                                        *invalid_parent = true;
                                        invalid_err.get_or_insert(e);
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => {
                        *invalid_parent = true;
                        invalid_err.get_or_insert(e);
                        continue;
                    }
                }
                // Canonicalize existing non-symlink ancestors so APFS case and
                // macOS NFD/NFC spellings match fs::canonicalize(root) even when
                // the final leaf is missing.
                if let Ok(canon) = fs::canonicalize(&*base).map(strip_verbatim_prefix) {
                    *base = canon;
                }
            }
            other => base.push(other.as_os_str()),
        }
    }
}

/// Resolve an output parent directory path, rejecting `<regular_file>/..`,
/// `<dangling_symlink>`, and `<symlink_loop>` while allowing nonexistent plain
/// directory segments to normalize cleanly before creation.
#[allow(dead_code)]
pub fn resolve_output_parent(path: &Path) -> io::Result<PathBuf> {
    let mut base = std::env::current_dir()
        .and_then(|d| fs::canonicalize(d).map(strip_verbatim_prefix))
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default());
    let mut invalid_parent = false;
    let mut invalid_err = None;
    walk_resolved(
        &mut base,
        path,
        &mut 40,
        &mut invalid_parent,
        &mut invalid_err,
        false,
    );
    if invalid_parent {
        return Err(invalid_err.unwrap_or_else(|| {
            io::Error::other(format!("Invalid output parent path: '{}'", path.display()))
        }));
    }
    match fs::symlink_metadata(&base) {
        Ok(m) if m.file_type().is_symlink() => {
            let target_meta = fs::metadata(&base)?;
            if !target_meta.is_dir() {
                return Err(io::Error::other(format!(
                    "Output parent '{}' is not a directory",
                    base.display()
                )));
            }
        }
        Ok(m) if !m.is_dir() => {
            return Err(io::Error::other(format!(
                "Output parent '{}' is not a directory",
                base.display()
            )));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(strip_verbatim_prefix(
        fs::canonicalize(&base).unwrap_or(base),
    ))
}

/// Match POSIX resolution for missing files too (used for read-only `--root` containment
/// and alias checks where following dangling symlinks exposes out-of-root targets), while
/// still refusing to let macOS `realpath` strip `<regular_file>/..`.
#[allow(dead_code)]
pub fn resolve_best_effort(path: &Path) -> PathBuf {
    let has_parent_dir = path.components().any(|c| matches!(c, Component::ParentDir));
    if !has_parent_dir {
        if let Ok(canon) = canonicalize_strict(path) {
            return canon;
        }
    }
    let mut base = std::env::current_dir()
        .and_then(|d| fs::canonicalize(d).map(strip_verbatim_prefix))
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default());
    let mut invalid_parent = false;
    let mut invalid_err = None;
    walk_resolved(
        &mut base,
        path,
        &mut 40,
        &mut invalid_parent,
        &mut invalid_err,
        true,
    );
    if invalid_parent {
        strip_verbatim_prefix(base)
    } else {
        strip_verbatim_prefix(fs::canonicalize(&base).unwrap_or(base))
    }
}
