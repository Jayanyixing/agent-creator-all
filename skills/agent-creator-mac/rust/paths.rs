//! File identity checks before creating destination folders.
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Match POSIX resolution for missing files too. Resolve each symlink before
/// applying a following "..", and never allow macOS `realpath` to strip
/// `<regular_file>/..` silently across a non-directory parent.
pub fn resolve_best_effort(path: &Path) -> PathBuf {
    let has_parent_dir = path.components().any(|c| matches!(c, Component::ParentDir));
    if !has_parent_dir {
        if let Ok(canon) = fs::canonicalize(path) {
            return canon;
        }
    }
    fn walk(base: &mut PathBuf, path: &Path, links: &mut usize, invalid_parent: &mut bool) {
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    if *invalid_parent || fs::metadata(&*base).is_ok_and(|m| !m.is_dir()) {
                        *invalid_parent = true;
                        base.push("..");
                    } else {
                        base.pop();
                    }
                }
                Component::Normal(part) => {
                    if *invalid_parent || fs::metadata(&*base).is_ok_and(|m| !m.is_dir()) {
                        *invalid_parent = true;
                        base.push(part);
                        continue;
                    }
                    base.push(part);
                    if *links > 0 {
                        if let Ok(target) = fs::read_link(&*base) {
                            *links -= 1;
                            base.pop();
                            walk(base, &target, links, invalid_parent);
                            continue;
                        }
                    }
                    // Canonicalize existing non-symlink ancestors so APFS case and
                    // macOS NFD/NFC spellings match fs::canonicalize(root) even when
                    // the final leaf is missing.
                    if let Ok(canon) = fs::canonicalize(&*base) {
                        *base = canon;
                    }
                }
                other => base.push(other.as_os_str()),
            }
        }
    }
    let mut base = std::env::current_dir()
        .and_then(fs::canonicalize)
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default());
    let mut invalid_parent = false;
    walk(&mut base, path, &mut 40, &mut invalid_parent);
    if invalid_parent {
        base
    } else {
        fs::canonicalize(&base).unwrap_or(base)
    }
}
