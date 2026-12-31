use super::ExportState;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Debug)]
pub(super) struct Bake {
    cancel: Sender<()>,
    worker: JoinHandle<i32>,
}

impl Bake {
    pub fn finished(&self) -> bool {
        self.worker.is_finished()
    }
    pub fn stop(self) {
        let _ = self.cancel.send(());
        let _ = self.worker.join();
    }
}

fn blender() -> Option<PathBuf> {
    for key in ["SKETCHUP_MCP_BLENDER", "BLENDER"] {
        if let Some(s) = crate::bridge::setting(key) {
            let file = PathBuf::from(s);
            return file.is_file().then_some(file);
        }
    }
    let mut candidates = Vec::new();
    if cfg!(target_os = "macos") {
        for entry in fs::read_dir("/Applications")
            .into_iter()
            .flatten()
            .flatten()
        {
            if entry.file_name().to_string_lossy().starts_with("Blender") {
                candidates.push(entry.path().join("Contents/MacOS/Blender"));
            }
        }
        candidates.sort();
        candidates.reverse();
    } else if cfg!(windows) {
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let exe = dir.join("blender.exe");
                if exe.is_file() {
                    candidates.push(exe);
                }
            }
        }
        let pf = std::env::var_os("ProgramFiles")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        let bf = pf.join("Blender Foundation");
        let mut versions = Vec::new();
        for entry in fs::read_dir(&bf).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().starts_with("blender") {
                let exe = entry.path().join("blender.exe");
                if exe.is_file() {
                    versions.push((name, exe));
                }
            }
        }
        versions.sort_by(|a, b| b.0.cmp(&a.0));
        candidates.extend(versions.into_iter().map(|(_, p)| p));
    } else {
        candidates.extend(
            [
                "/usr/bin/blender",
                "/usr/local/bin/blender",
                "/snap/bin/blender",
            ]
            .map(PathBuf::from),
        );
    }
    candidates.into_iter().find(|c| c.is_file())
}

// Keep the bundled upstream script intact. Blender 5 moved compositing to a
// node group and changed file outputs. Only delete scratch files we created.
pub(super) fn script() -> String {
    include_str!("../../assets/webwalk/bake_lighting.py")
        .replace("bg = world.node_tree.nodes[\"Background\"]", "bg = next(n for n in world.node_tree.nodes if n.type == 'BACKGROUND')")
        .replace(r#"tmp = os.path.join(FOLDER, "bake", "_denoise")"#, "import tempfile\n        scratch = tempfile.TemporaryDirectory(dir=os.path.join(FOLDER, 'bake'))\n        tmp = scratch.name")
        .replace("tree = sc.node_tree", r#"if hasattr(sc, "node_tree"):
            tree = sc.node_tree
        else:
            tree = sc.compositing_node_group = bpy.data.node_groups.new("Denoise", "CompositorNodeTree")"#)
        .replace(r#"fo.base_path = tmp
        fo.format.file_format = "OPEN_EXR"
        fo.format.color_depth = "32"
        fo.file_slots[0].path = "atlas""#, r#"if hasattr(fo, "file_output_items"):
            fo.directory = tmp
            fo.format.media_type = "IMAGE"
            fo.file_name = "atlas"
            fo.file_output_items.new("RGBA", "atlas")
        else:
            fo.base_path = tmp
            fo.file_slots[0].path = "atlas"
        fo.format.file_format = "OPEN_EXR"
        fo.format.color_depth = "32""#)
        .replace("    import shutil\n    shutil.rmtree(os.path.join(FOLDER, \"bake\", \"_denoise\"), ignore_errors=True)", "    scratch.cleanup()")
}

fn tail(log: &Path) -> Vec<String> {
    let Ok(mut f) = File::open(log) else {
        return vec![];
    };
    let size = f.metadata().map(|m| m.len()).unwrap_or_default();
    let _ = f.seek(SeekFrom::Start(size.saturating_sub(65536)));
    let mut bytes = Vec::new();
    let _ = f.take(65536).read_to_end(&mut bytes);
    let mut lines: Vec<_> = String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains("Synchronizing object"))
        .take(8)
        .map(str::to_string)
        .collect();
    lines.reverse();
    lines
}

pub(super) fn start(dir: &Path, args: &Value, state: &mut ExportState) -> Result<Value, String> {
    let script = dir.join("bake/bake_lighting.py");
    let log = dir.join("bake/bake.log");
    let info = dir.join("model/lightmap.json");
    let binary = blender();
    let samples = args["bake_samples"].as_u64().unwrap_or(64).to_string();
    let wait = Duration::from_secs_f64(args["bake_wait"].as_f64().unwrap_or(60.).clamp(0., 100.));
    let options = [
        "-b",
        "-P",
        script.to_str().ok_or("Invalid bake path")?,
        "--",
        "--samples",
        &samples,
    ];
    let quoted = |s: &str| {
        if s.contains(' ') {
            format!("\"{s}\"")
        } else {
            s.to_owned()
        }
    };
    let command = std::iter::once(
        binary
            .as_ref()
            .and_then(|p| p.to_str())
            .unwrap_or("blender"),
    )
    .chain(options)
    .map(quoted)
    .collect::<Vec<_>>()
    .join(" ");
    let mut out = json!({"command":command,"script":script,"log":log});
    let Some(exe) = binary else {
        out["state"] = json!("blender_not_found");
        out["note"]=json!("Blender was not found. Install Blender 3.6+ or set SKETCHUP_MCP_BLENDER to the executable. The page works without baked light. Run the command to bake it.");
        return Ok(out);
    };
    let writer = File::create(&log).map_err(|e| e.to_string())?;
    let stderr = writer.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.args(options)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(stderr)
        .env_remove("SKETCHUP_MCP_TOKEN");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            out["state"] = json!("failed");
            out["exit_code"] = json!(-1);
            out["log_tail"] = json!([e.to_string()]);
            return Ok(out);
        }
    };
    let (cancel, rx) = mpsc::channel();
    let (done, completion) = mpsc::channel();
    let worker = thread::spawn(move || {
        // Reap completed jobs even when no more MCP requests arrive. Only a
        // replacement export cancels a bake. A closing MCP session detaches it.
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Err(_) => break child.wait().ok(),
                _ => {}
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(()) => {
                    let _ = child.kill();
                    break child.wait().ok();
                }
                Err(RecvTimeoutError::Disconnected) => break child.wait().ok(),
                Err(RecvTimeoutError::Timeout) => {}
            }
        };
        let code = status.and_then(|s| s.code()).unwrap_or(-1);
        let _ = done.send(());
        code
    });
    if completion.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
        state.bakes.insert(dir.to_owned(), Bake { cancel, worker });
        out["state"] = json!("running");
        out["note"]=json!(format!("Blender is still baking (it goes on after this answer). It is finished when {} exists; the last line of the log then starts with WEBWALK_BAKE done. Reload the page after that.",info.display()));
    } else {
        let code = worker.join().unwrap_or(-1);
        if info.is_file() {
            out["state"] = json!("done");
            out["result"] = serde_json::from_slice(&fs::read(info).map_err(|e| e.to_string())?)
                .map_err(|e| format!("Invalid lightmap.json: {e}"))?;
        } else {
            out["state"] = json!("failed");
            out["exit_code"] = json!(code);
            out["log_tail"] = json!(tail(&log));
        }
    }
    Ok(out)
}
