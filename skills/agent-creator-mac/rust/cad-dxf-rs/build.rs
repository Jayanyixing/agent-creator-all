use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());

    let git_sha = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&manifest_dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=CAD_DXF_GIT_SHA={git_sha}");

    if let Some(git_dir) = Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .current_dir(&manifest_dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let git_path = PathBuf::from(&manifest_dir).join(git_dir);
        let head = git_path.join("HEAD");
        if head.exists() {
            println!("cargo:rerun-if-changed={}", head.display());
            if let Ok(head_text) = std::fs::read_to_string(&head) {
                if let Some(ref_rel) = head_text.trim().strip_prefix("ref: ") {
                    let ref_path = git_path.join(ref_rel);
                    if ref_path.exists() {
                        println!("cargo:rerun-if-changed={}", ref_path.display());
                    }
                }
            }
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
