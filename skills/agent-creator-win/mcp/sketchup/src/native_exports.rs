//! Client-side export steps for SU MCP Bridge 1.10.0 (Khuong Doan, MIT).
//! All viewer resources, scripts, and license texts are embedded at build time.
mod bake;
mod install;
mod preview;
mod walk;

use crate::bridge::{Bridge, VERSION};
use crate::headless::{publish_staged_files_transactionally, validate_export_stem};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const LICENSE: &str = include_str!("../assets/LICENSE");

#[derive(Debug, Default)]
pub(crate) struct ExportState {
    // Only the enhanced MCP wrapper already stages the complete OBJ bundle.
    pub(crate) render_staged: bool,
    previews: HashMap<PathBuf, preview::Preview>,
    bakes: HashMap<PathBuf, bake::Bake>,
}

pub(crate) fn call(tool: &str, args: &Value, bridge: &mut Bridge) -> Result<Value, String> {
    let payload = match tool {
        "install_sketchup_bridge" => install::install(args)?,
        "export_for_render" => render(args, bridge)?,
        "export_web_walk" => walk::export(args, bridge)?,
        _ => return Err(format!("Unsupported export tool: {tool}")),
    };
    Ok(crate::native::text(payload))
}

fn folder(args: &Value) -> Result<PathBuf, String> {
    let raw = args["folder"].as_str().unwrap_or_default();
    let dir = PathBuf::from(raw);
    if !dir.is_absolute() {
        return Err("folder must be an absolute path".into());
    }
    crate::headless::normalize_dir_target(&dir)
}

fn check_folder(dir: &Path, response: &Value) -> Result<(), String> {
    if let Some(returned) = response["folder"].as_str() {
        if Path::new(returned) != dir {
            return Err("SketchUp returned an unexpected export folder".into());
        }
    }
    Ok(())
}

fn params(args: &Value, names: &[&str]) -> Value {
    let mut result = json!({});
    for &key in names {
        if !args[key].is_null() {
            result[key] = args[key].clone();
        }
    }
    result
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match &value[key] {
        Value::Null => Ok(&[]),
        Value::Array(v) => Ok(v),
        _ => Err(format!("Invalid '{key}' in SketchUp export receipt")),
    }
}

// Publish only the files owned by this operation, without modifying texture
// trees or unrelated files. The same staging helper protects the native OBJ path.
fn publish(
    dir: &Path,
    files: &[(&str, &[u8])],
    retire: &[PathBuf],
    overwrite: bool,
) -> Result<(), String> {
    let scratch = TempDir::new().map_err(|e| e.to_string())?;
    let mut pairs = Vec::new();
    for (i, (relative, bytes)) in files.iter().enumerate() {
        let src = scratch.path().join(i.to_string());
        fs::write(&src, bytes).map_err(|e| e.to_string())?;
        pairs.push((src, dir.join(relative)));
    }
    publish_staged_files_transactionally(&pairs, retire, dir, None, overwrite)
}

fn render(args: &Value, bridge: &mut Bridge) -> Result<Value, String> {
    let target = folder(args)?;
    match fs::symlink_metadata(&target) {
        Ok(m) if m.file_type().is_symlink() => {
            let meta = fs::metadata(&target).map_err(|e| {
                format!(
                    "Output folder '{}' is a dangling or invalid symlink: {e}",
                    target.display()
                )
            })?;
            if !meta.is_dir() {
                return Err(format!(
                    "Output folder '{}' exists and is not a directory",
                    target.display()
                ));
            }
        }
        Ok(m) if !m.is_dir() => {
            return Err(format!(
                "Output folder '{}' exists and is not a directory",
                target.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!("Invalid output folder '{}': {e}", target.display()));
        }
    }
    let explicit_name = args["name"]
        .as_str()
        .map(validate_export_stem)
        .transpose()?;
    let scratch = (!bridge.exports.render_staged)
        .then(|| {
            tempfile::Builder::new()
                .tempdir_in(crate::win_fs::temp_dir())
                .or_else(|_| TempDir::new())
        })
        .transpose()
        .map_err(|e| format!("Cannot stage render export: {e}"))?;
    let dir = match &scratch {
        Some(tmp) => crate::headless::canonicalize_strict(tmp.path()).map_err(|e| e.to_string())?,
        None => target.clone(),
    };
    let mut request = params(args, &["scenes", "current_view", "overwrite"]);
    if let Some(name) = &explicit_name {
        request["name"] = json!(name);
    }
    request["folder"] = json!(dir);
    let raw = bridge.call("export_for_render", request)?;
    check_folder(&dir, &raw)?;
    let stem = validate_export_stem(raw["name"].as_str().ok_or("Missing render export name")?)?;
    if explicit_name.as_deref().is_some_and(|name| name != stem) {
        return Err(format!("Desktop returned an unexpected OBJ name: {stem}"));
    }
    let obj = dir.join(format!("{stem}.obj"));
    let mtl = dir.join(format!("{stem}.mtl"));
    for (key, file) in [("obj", &obj), ("mtl", &mtl)] {
        if raw[key].as_str().map(Path::new) != Some(file.as_path())
            || !fs::symlink_metadata(file).is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            return Err(format!(
                "Invalid or missing render file '{key}': {}",
                file.display()
            ));
        }
    }
    let cameras = array(&raw, "cameras")?;
    let lights = array(&raw, "lights")?;
    let cams_name = format!("{stem}_cameras.json");
    let lights_name = format!("{stem}_lights.json");
    let script_name = format!("{stem}_blender.py");
    // Build the receipt from final locations. The Python script resolves the
    // same files relative to __file__ so it remains portable after publication.
    let mut files = json!({
        "obj":target.join(format!("{stem}.obj")), "mtl":target.join(format!("{stem}.mtl")),
        "cameras":target.join(&cams_name), "lights":target.join(&lights_name)
    });
    let mut notes=vec!["Light power (20 W per fitting), material roughness and render settings in the Blender script are starting values."];
    if lights.is_empty() {
        notes.push("No object tagged LT: the Blender scene gets no lights (add some, or a sky).");
    }
    let mut result = json!({
        "cameras":cameras.iter().map(|c| &c["name"]).collect::<Vec<_>>(),
        "lights":lights.len(), "notes":notes
    });
    for key in ["faces_given_inherited_material", "units", "up_axis"] {
        if let Some(value) = raw.get(key) {
            result[key] = value.clone();
        }
    }
    if !array(&raw, "missing_scenes")?.is_empty() {
        result["missing_scenes"] = raw["missing_scenes"].clone();
    }
    let cam_json = serde_json::to_vec_pretty(cameras).map_err(|e| e.to_string())?;
    let light_json = serde_json::to_vec_pretty(lights).map_err(|e| e.to_string())?;
    let mut extra = vec![
        (cams_name.as_str(), cam_json.as_slice()),
        (lights_name.as_str(), light_json.as_slice()),
    ];
    let script;
    if args["blender_script"] != false {
        script =
            include_str!("../assets/render.py").replace("__MODEL_STEM__", &json!(stem).to_string());
        let path = target.join(&script_name);
        files["blender_script"] = json!(path);
        result["run"] = json!(format!("blender -b -P \"{}\"", path.display()));
        extra.push((&script_name, script.as_bytes()));
    }
    for (name, data) in extra {
        use std::io::Write;
        fs::File::create_new(dir.join(name))
            .and_then(|mut f| f.write_all(data))
            .map_err(|e| format!("Cannot stage {name}: {e}"))?;
    }
    if scratch.is_some() {
        let mut staged = Vec::new();
        crate::mcp::collect_staged_files(&dir, &dir, &mut staged)?;
        let mut pairs = Vec::with_capacity(staged.len());
        for src in staged {
            let rel = src.strip_prefix(&dir).map_err(|e| e.to_string())?;
            let dst = target.join(rel);
            pairs.push((src, dst));
        }
        publish_staged_files_transactionally(
            &pairs,
            &[],
            &target,
            None,
            args["overwrite"] == true,
        )?;
    }
    result["files"] = files;
    Ok(result)
}
