//! File identity checks before creating destination folders.
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Match Path.resolve(strict=False) for missing files too. Resolve each link
/// before applying a following "..", including links to missing directories.
pub fn resolve_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    fn walk(base: &mut PathBuf, path: &Path, links: &mut usize) {
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    if fs::metadata(&*base).is_ok_and(|m| !m.is_dir()) {
                        base.push("..");
                    } else {
                        base.pop();
                    }
                }
                Component::Normal(part) => {
                    base.push(part);
                    if *links > 0 {
                        if let Ok(target) = fs::read_link(&*base) {
                            *links -= 1;
                            base.pop();
                            walk(base, &target, links);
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
    walk(&mut base, path, &mut 40);
    fs::canonicalize(&base).unwrap_or(base)
}
