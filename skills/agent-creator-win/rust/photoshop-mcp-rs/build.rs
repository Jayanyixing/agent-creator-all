use std::path::PathBuf;
use std::process::Command;

fn git_stdout(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn main() {
    let sha = git_stdout(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let full_version = format!("{pkg_version}+{sha}");

    println!("cargo:rustc-env=PHOTOSHOP_MCP_GIT_SHA={sha}");
    println!("cargo:rustc-env=PHOTOSHOP_MCP_FULL_VERSION={full_version}");

    if let Some(head_path) = git_stdout(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head_path}");
        if let Ok(head_contents) = std::fs::read_to_string(PathBuf::from(&head_path)) {
            if let Some(ref_name) = head_contents.trim().strip_prefix("ref: ") {
                if let Some(ref_path) = git_stdout(&["rev-parse", "--git-path", ref_name.trim()]) {
                    println!("cargo:rerun-if-changed={ref_path}");
                }
            }
        }
    }
    if let Some(packed) = git_stdout(&["rev-parse", "--git-path", "packed-refs"]) {
        println!("cargo:rerun-if-changed={packed}");
    }
}
