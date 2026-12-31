use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());

    // Emit rerun-if-changed hints for git HEAD and its target ref so the embedded SHA stays fresh.
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--git-path", "HEAD"])
        .current_dir(&manifest_dir)
        .output()
    {
        if out.status.success() {
            let rel = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !rel.is_empty() {
                let head_path = PathBuf::from(&manifest_dir).join(&rel);
                println!("cargo:rerun-if-changed={}", head_path.display());
                if let Ok(head_contents) = fs::read_to_string(&head_path) {
                    if let Some(ref_name) = head_contents.trim().strip_prefix("ref: ") {
                        if let Ok(ref_out) = Command::new("git")
                            .args(["rev-parse", "--git-path", ref_name.trim()])
                            .current_dir(&manifest_dir)
                            .output()
                        {
                            if ref_out.status.success() {
                                let ref_rel =
                                    String::from_utf8_lossy(&ref_out.stdout).trim().to_string();
                                if !ref_rel.is_empty() {
                                    let ref_path = PathBuf::from(&manifest_dir).join(&ref_rel);
                                    println!("cargo:rerun-if-changed={}", ref_path.display());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let sha = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&manifest_dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=SKETCHUP_MCP_GIT_SHA={sha}");
}
