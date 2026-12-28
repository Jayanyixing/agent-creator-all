use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());

    let git_sha = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&manifest_dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=AC_TOOLS_GIT_SHA={git_sha}");

    // Re-run build script when git HEAD changes.
    if let Some(git_dir) = Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .current_dir(&manifest_dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let git_path = {
            let p = PathBuf::from(&git_dir);
            if p.is_absolute() {
                p
            } else {
                manifest_dir.join(p)
            }
        };
        let head = git_path.join("HEAD");
        if head.exists() {
            println!("cargo:rerun-if-changed={}", head.display());
            if let Ok(head_contents) = std::fs::read_to_string(&head) {
                if let Some(ref_path) = head_contents.trim().strip_prefix("ref: ") {
                    let full_ref = git_path.join(ref_path);
                    if full_ref.exists() {
                        println!("cargo:rerun-if-changed={}", full_ref.display());
                    }
                }
            }
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
