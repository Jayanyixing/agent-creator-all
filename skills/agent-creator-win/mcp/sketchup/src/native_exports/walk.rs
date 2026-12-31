use super::{
    array, bake, check_folder, folder, params, preview, publish, Bridge, LICENSE, VERSION,
};
use serde_json::{json, Value};
#[cfg(unix)]
use std::io::Read;
use std::{fs, path::Path};
use unicode_normalization::UnicodeNormalization;

const VIEWER: &[(&str, &[u8])] = &[
    ("walk.css", include_bytes!("../../assets/webwalk/walk.css")),
    ("app.js", include_bytes!("../../assets/webwalk/app.js")),
];
const BAKE: &str = "bake/bake_lighting.py";

#[cfg(unix)]
fn fill_random(bytes: &mut [u8]) -> Result<(), String> {
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(bytes))
        .map_err(|e| e.to_string())
}

#[cfg(windows)]
fn fill_random(bytes: &mut [u8]) -> Result<(), String> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status < 0 {
        return Err(format!(
            "BCryptGenRandom failed (NTSTATUS 0x{:08x})",
            status as u32
        ));
    }
    Ok(())
}

fn uuid() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    fill_random(&mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let h = hex::encode(bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}

fn vietnamese(text: &str) -> bool {
    let s = text.nfc().collect::<String>().to_lowercase();
    s.contains(|c: char| "ơưạảấầẩẫậắằẳẵặẹẻẽếềểễệỉịọỏốồổỗộớờởỡợụủứừửữựỳỵỷỹ".contains(c))
        || s.split(|c: char| c.is_whitespace() || ",.-".contains(c))
            .any(|word| matches!(word, "phòng" | "khách" | "nhà" | "đá" | "đèn"))
}

fn point(v: &Value, scale: f64) -> Result<[f64; 3], String> {
    let n = |i: usize| v[i].as_f64().ok_or("Invalid web walk coordinate");
    let round = |f: f64| (f * scale * 1000. + 0.5).floor() / 1000.;
    Ok([round(n(0)?), round(n(2)?), round(-n(1)?)])
}

fn config(r: &Value, a: &Value) -> Result<Value, String> {
    let stats = &r["stats"];
    let mut stops = Vec::new();
    for c in array(r, "cameras")? {
        if c["perspective"] == false || !c["eye"].is_array() || !c["target"].is_array() {
            continue;
        }
        stops.push(json!({"name":c["name"],"pos":point(&c["eye"],0.001)?,"target":point(&c["target"],0.001)?,"fov":c["fov"]}));
    }
    let mut rooms = Vec::new();
    for room in array(r, "rooms")? {
        let lo = point(&room["min"], 0.001)?;
        let hi = point(&room["max"], 0.001)?;
        rooms.push(json!({"name":room["name"],"level":room["level"],"min":[lo[0],lo[1],hi[2]],"max":[hi[0],hi[1],lo[2]]}));
    }
    let mut lights = Vec::new();
    for light in array(r, "lights")? {
        let p = json!([light["center"][0], light["center"][1], light["bottom"]]);
        lights.push(json!({"name":light["name"],"room":light["room"],"pos":point(&p,0.001)?}));
    }
    let sun = if r["sun"].is_array() {
        json!({"dir":point(&r["sun"],1.)?,"north_angle":r["north_angle"].as_f64().unwrap_or(0.)})
    } else {
        Value::Null
    };
    let title = a["title"]
        .as_str()
        .filter(|t| !t.is_empty())
        .or_else(|| r["title"].as_str())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or("Web walk");
    let lang = a["language"].as_str().unwrap_or_else(|| {
        if vietnamese(title)
            || stops
                .iter()
                .chain(&rooms)
                .any(|s| s["name"].as_str().is_some_and(vietnamese))
        {
            "vi"
        } else {
            "en"
        }
    });
    Ok(
        json!({"title":title,"language":lang,"generator":format!("SketchUp MCP {VERSION}"),"units":"m","up":"Y","eye_height":1.6,
        "bounds":{"min":stats["min_m"],"max":stats["max_m"]},"stops":stops,"rooms":rooms,"lights":lights,"sun":sun,
        "lightmap":stats["lightmap"],"export_id":uuid()?}),
    )
}

fn warnings(r: &Value, cfg: &Value) -> Vec<String> {
    let stats = &r["stats"];
    let n = |key: &str| stats[key].as_u64().unwrap_or(0);
    let mut out = Vec::new();
    let tris = n("triangles_drawn");
    if tris > 1_500_000 {
        out.push(format!("{tris} triangles are drawn: more than about 1.5 million is slow on a laptop and too much for a phone (aim under 200 000 for phones)."));
    } else if tris > 200_000 {
        out.push(format!("{tris} triangles are drawn: fine on a computer, heavy for a phone (aim under 200 000)."));
    }
    if n("draw_calls") > 300 {
        out.push(format!("{} draw calls (one per material, plus one per repeated component): more than about 300 is slow; fewer materials help.",n("draw_calls")));
    }
    if n("largest_texture_px") > 2048 {
        out.push(format!("The largest texture is {} px: more than 2048 px wastes memory and download; resize it in SketchUp.",n("largest_texture_px")));
    }
    let size = n("texture_bytes").saturating_add(n("bin_bytes"));
    if size > 40 * 1024 * 1024 {
        out.push(format!(
            "The model and its textures take {} MB to download.",
            (size as f64 / 1048576.).round()
        ));
    }
    for h in r["heavy_components"].as_array().into_iter().flatten() {
        let t = h["triangles"].as_u64().unwrap_or(0);
        let count = h["placements"].as_u64().unwrap_or(0);
        if t.saturating_mul(count) >= 100_000 {
            out.push(format!(
                "Component \"{}\": {t} triangles × {count} placements.",
                h["component"].as_str().unwrap_or("")
            ));
        }
    }
    if cfg["stops"].as_array().is_none_or(Vec::is_empty) {
        out.push("No scene with a perspective camera: the visitor starts in the middle of the model. Add scenes at eye level for a list of views.".into());
    }
    if let Some(missing) = r["missing_scenes"].as_array().filter(|v| !v.is_empty()) {
        out.push(format!(
            "Scenes not found: {}.",
            missing
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    out
}

// The Ruby exporter writes its model directly. Reject conflicts before calling
// it, including links below the selected folder which could redirect a write.
fn preflight(dir: &Path, overwrite: bool, bake: bool) -> Result<(), String> {
    // lstat follows even the final symlink if the path ends with a slash.
    let dir = dir.components().as_path();
    match fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => return Err(format!("Invalid web walk directory: {}", dir.display())),
        Err(e) => return Err(format!("Cannot inspect '{}': {e}", dir.display())),
    }
    for rel in ["model", "model/tex", "bake"] {
        if rel == "bake" && !bake {
            continue;
        }
        let path = dir.join(rel);
        if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_dir()) {
            return Err(format!("Invalid directory: {}", path.display()));
        }
    }
    let paths = [
        "index.html",
        "app.js",
        "walk.css",
        "LICENSES.txt",
        "README.txt",
        "model/walk.json",
        "model/scene.gltf",
        "model/scene.bin",
        "model/lightmap.json",
        "model/lightmap.jpg",
    ];
    let check = |path: &Path| -> Result<(), String> {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Cannot inspect '{}': {e}", path.display())),
            Ok(_) if !overwrite => Err(format!(
                "{} already exists: use overwrite=true or another empty folder.",
                path.display()
            )),
            Ok(m) if m.is_file() => {
                let st = crate::win_fs::lstat_path(path)
                    .map_err(|e| format!("Cannot inspect '{}': {e}", path.display()))?;
                if st.nlink == 1 {
                    Ok(())
                } else {
                    Err(format!("Invalid or linked file: {}", path.display()))
                }
            }
            Ok(_) => Err(format!("Invalid or linked file: {}", path.display())),
        }
    };
    for rel in paths
        .into_iter()
        .chain([BAKE, "bake/bake.log"].into_iter().filter(|_| bake))
    {
        check(&dir.join(rel))?;
    }
    // Ruby writes tNN_... textures and retires unused entries with that prefix.
    let tex = dir.join("model/tex");
    if tex.is_dir() {
        for item in fs::read_dir(tex).map_err(|e| e.to_string())? {
            let file = item.map_err(|e| e.to_string())?;
            if file
                .file_name()
                .to_string_lossy()
                .split_once('_')
                .is_some_and(|(key, _)| {
                    key.strip_prefix('t')
                        .is_some_and(|n| n.len() >= 2 && n.bytes().all(|b| b.is_ascii_digit()))
                })
            {
                check(&file.path())?;
            }
        }
    }
    Ok(())
}

pub(super) fn export(a: &Value, bridge: &mut Bridge) -> Result<Value, String> {
    let dir = folder(a)?;
    let overwrite = a["overwrite"] == true;
    let do_bake = a["bake"] == true;
    preflight(&dir, overwrite, do_bake)?;
    bridge.exports.bakes.retain(|_, job| !job.finished());
    if let Ok(key) = crate::headless::canonicalize_strict(&dir) {
        if let Some(job) = bridge.exports.bakes.remove(&key) {
            job.stop();
        }
    }
    let mut request = params(
        a,
        &[
            "folder",
            "scenes",
            "current_view",
            "instancing",
            "overwrite",
        ],
    );
    request["folder"] = json!(dir.to_string_lossy());
    if do_bake {
        request["lightmap"] = json!(true);
        request["lightmap_size"] = json!(a["lightmap_size"].as_u64().unwrap_or(4096));
    }
    let r = bridge.call("export_web_walk", request)?;
    check_folder(&dir, &r)?;
    let root = crate::headless::canonicalize_strict(&dir).map_err(|e| e.to_string())?;
    for name in ["model/scene.gltf", "model/scene.bin"] {
        if !fs::symlink_metadata(root.join(name)).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Err(format!("Missing or empty web walk file: {name}"));
        }
    }
    let cfg = config(&r, a)?;
    let title = cfg["title"].as_str().unwrap_or("Web walk");
    let lang = cfg["language"].as_str().unwrap_or("en");
    let escaped = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    let html = include_str!("../../assets/webwalk/index.html")
        .replace("{{LANG}}", lang)
        .replace("{{VERSION}}", VERSION)
        .replace("{{TITLE}}", &escaped);
    let readme=[
        &format!("{title} - web walk made with SketchUp MCP {VERSION}"),"",
        "This folder is a complete static web page. Upload all of it to any web host and open index.html there.",
        "It does not work when index.html is opened straight from the disk: browsers only load the model over http.",
        "For local viewing run python3 -m http.server --bind 127.0.0.1 in this folder, or use preview=true.","",
        "Anyone who can open the page can download the model (model/scene.gltf, scene.bin, tex/).",
        "Controls: click to look, W A S D or arrows to walk, Shift to run, Space to jump, E to open a door, V to see yourself, F to fly;",
        "on a phone, the left thumb walks, the right side looks, a tap opens a door.",
        "Libraries and their licences: LICENSES.txt.",""
    ].join("\r\n");
    let licenses = format!(
        "{}\n\nSketchUp MCP {VERSION}\n{LICENSE}",
        include_str!("../../assets/webwalk/LICENSES.txt")
    );
    let config_json = cfg.to_string();
    let mut files = VIEWER.to_vec();
    files.extend([
        ("index.html", html.as_bytes()),
        ("model/walk.json", config_json.as_bytes()),
        ("README.txt", readme.as_bytes()),
        ("LICENSES.txt", licenses.as_bytes()),
    ]);
    let script;
    if do_bake {
        script = bake::script();
        files.push((BAKE, script.as_bytes()));
    }
    let retire = [
        root.join("model/lightmap.json"),
        root.join("model/lightmap.jpg"),
    ];
    publish(&root, &files, &retire, overwrite)?;
    let mut out = json!({
        "folder":dir,"open":dir.join("index.html"),"title":title,"language":lang,
        "views":array(&cfg,"stops")?.iter().map(|s|&s["name"]).collect::<Vec<_>>(),
        "rooms":array(&cfg,"rooms")?.len(),"lights":array(&cfg,"lights")?.len(),
        "stats":r["stats"],"heavy_components":r["heavy_components"],"warnings":warnings(&r,&cfg),
        "notes":["The page must be served over http (a static host, or preview=true): it does not load from file://.",
        "Lighting is direct only (sun, sky, nearest LT fittings); interiors look flatter than a render until lighting is baked."]
    });
    if do_bake {
        out["bake"] = bake::start(&root, a, &mut bridge.exports)?;
        out["notes"][1]=json!("Baked lighting: sun, sky and LT fittings as set in bake/bake_lighting.py (--sun, --sky, --lamp); run it again with other values to relight.");
    }
    if a["preview"] == true {
        let previews = &mut bridge.exports.previews;
        if !previews.contains_key(&root) {
            let server = preview::start(root.clone())
                .map_err(|e| format!("Cannot start local preview: {e}"))?;
            previews.insert(root.clone(), server);
        }
        out["preview_url"] = json!(previews[&root].url);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_generates_valid_v4() {
        let a = uuid().unwrap();
        let b = uuid().unwrap();
        assert_eq!(a.len(), 36);
        assert_eq!(a.as_bytes()[14], b'4');
        assert!(matches!(a.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
        assert_ne!(a, b);
    }
}
