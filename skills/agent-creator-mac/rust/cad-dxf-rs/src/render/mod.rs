//! Pure native Rust white-paper DXF preview renderer (`.png` via tiny-skia and `.svg` vector).

pub mod font;
pub mod raster;
pub mod scene;
pub mod svg;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::dxf::model::DxfLoadError;
use crate::dxf::summary::load_cached;
use crate::render::raster::render_scene_png_file_checked;
use crate::render::scene::build_scene;
use crate::render::svg::render_scene_svg_file_checked;

fn random_hex8() -> String {
    format!("{:08x}", fastrand::u32(..))
}

#[derive(Debug, Clone)]
pub struct PreviewOptions {
    pub layout: String,
    pub mono: bool,
    pub dpi: u32,
    pub width_in: f64,
    pub height_in: f64,
    pub stroke_px: f64,
    pub display_px: f64,
    pub timeout_secs: Option<u64>,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            layout: "Model".to_string(),
            mono: false,
            dpi: 150,
            width_in: 16.0,
            height_in: 12.0,
            stroke_px: 1.4,
            display_px: 800.0,
            timeout_secs: None,
        }
    }
}

/// Render `dxf_path` (ModelSpace or any named PaperSpace layout) to `.png` or `.svg`.
/// Matches `render.py`'s JSON response contract 100%.
pub fn preview(dxf_path: &str, output_path: &str, opts: &PreviewOptions) -> Value {
    match preview_inner(dxf_path, output_path, opts) {
        Ok(v) => v,
        Err(e) => e.to_error_json(),
    }
}

fn preview_inner(
    dxf_path: &str,
    output_path: &str,
    opts: &PreviewOptions,
) -> Result<Value, DxfLoadError> {
    let expanded = crate::accore::expand_path(dxf_path);
    let src = expanded.as_path();
    if !src.is_file() {
        return Err(DxfLoadError::simple(format!(
            "DXF file not found: {dxf_path}"
        )));
    }
    if src
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dwg"))
    {
        return Err(DxfLoadError::simple(
            "drawing_preview expects a .dxf file; convert DWG first with autocad_convert.",
        ));
    }

    let out_path: PathBuf = if output_path.trim().is_empty() {
        let preview_dir = env::temp_dir().join("cadmcp_previews");
        fs::create_dir_all(&preview_dir)
            .map_err(|e| DxfLoadError::simple(format!("Failed to create preview dir: {e}")))?;
        let stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("preview");
        preview_dir.join(format!("{stem}_{}.png", random_hex8()))
    } else {
        if crate::accore::is_dir_like_path(output_path) {
            return Err(DxfLoadError::simple(format!(
                "Output path is a directory: {output_path}"
            )));
        }
        PathBuf::from(output_path)
    };

    let ext = out_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext != "png" && ext != "svg" {
        let suffix = if ext.is_empty() {
            String::new()
        } else {
            format!(".{ext}")
        };
        return Err(DxfLoadError::simple(format!(
            "unknown preview format: '{suffix}' (use .png or .svg)"
        )));
    }

    let deadline = opts
        .timeout_secs
        .map(|s| Instant::now() + Duration::from_secs(s.max(1)));
    let doc = load_cached(src)?;
    if deadline.is_some_and(|d| Instant::now() >= d) {
        return Err(DxfLoadError::simple(
            "drawing_preview timed out while loading DXF",
        ));
    }
    let mut scene = build_scene(&doc, &opts.layout, opts.mono).map_err(DxfLoadError::simple)?;
    if deadline.is_some_and(|d| Instant::now() >= d) {
        return Err(DxfLoadError::simple(
            "drawing_preview timed out while building preview scene",
        ));
    }

    let written = if ext == "svg" {
        let (path, svg_capped) = render_scene_svg_file_checked(
            &scene,
            &out_path,
            opts.stroke_px,
            opts.display_px,
            deadline,
        )
        .map_err(DxfLoadError::simple)?;
        if svg_capped {
            scene.incomplete = true;
            scene
                .warnings
                .push("SVG output size limit reached; remaining primitives omitted".to_string());
        }
        path
    } else {
        let (path, raster_capped) = render_scene_png_file_checked(
            &scene,
            &out_path,
            opts.width_in,
            opts.height_in,
            opts.dpi,
            deadline,
        )
        .map_err(DxfLoadError::simple)?;
        if raster_capped {
            scene.incomplete = true;
            scene.warnings.push(
                "PNG rasterization work/overdraw limit reached; remaining primitives omitted"
                    .to_string(),
            );
        }
        path
    };

    let bytes = fs::metadata(&written).map(|m| m.len()).map_err(|e| {
        DxfLoadError::simple(format!("Failed to stat written preview '{written}': {e}"))
    })?;

    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("path".into(), json!(written));
    out.insert("format".into(), json!(ext));
    out.insert("layout".into(), json!(scene.layout_name));
    out.insert("mono".into(), json!(opts.mono));
    out.insert("bytes".into(), json!(bytes));
    if scene.incomplete {
        out.insert("incomplete".into(), json!(true));
    }
    if !scene.warnings.is_empty() {
        out.insert("warnings".into(), json!(scene.warnings));
    }
    Ok(Value::Object(out))
}
