//! PDF vector overlay. Only the chosen pages and supplied controls participate.
mod content;
mod geometry;
mod loader;
mod pdf;
mod precision;

use crate::protected_io::{expand, read_file, Outputs};
use geometry::{Comparison, Edge, Matrix, Point, Rect};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};
use tiny_skia::{Color, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

type Result<T> = std::result::Result<T, String>;
const HELP: &str =
    "Usage: ac-tools pdf-overlay <reference.pdf> <generated.pdf> <controls.json> <output_dir> \
    [--reference-page N] [--generated-page N] [--crop LEFT BOTTOM RIGHT TOP] [--overwrite]\n\
    Place options before -- to pass filenames that begin with a hyphen.";
const NAMES: [&str; 2] = ["overlay.png", "differences.json"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Controls {
    reference: Vec<Point>,
    generated: Vec<Point>,
    tolerance_pt: f64,
    #[serde(
        alias = "line_width_tolerance_pt",
        alias = "lineweight_tolerance_pt",
        alias = "linewidth_tolerance_pt"
    )]
    width_tolerance_pt: Option<f64>,
}
struct Args {
    paths: [PathBuf; 4],
    pages: [u32; 2],
    crop: Option<Rect>,
    overwrite: bool,
}

// Borrow potentially large difference lists and stream them to disk.
#[derive(Serialize)]
struct Report<'a> {
    #[serde(flatten)]
    metadata: Value,
    geometry: GeometryReport<'a>,
    width: WidthReport<'a>,
}
#[derive(Serialize)]
struct GeometryReport<'a> {
    matched: usize,
    missing: &'a [Edge],
    extra: &'a [Edge],
}
#[derive(Serialize)]
struct WidthReport<'a> {
    tolerance_pt: f64,
    compared: usize,
    max_delta_pt: f64,
    exceeded: usize,
    differences: &'a [geometry::WidthDiff],
}
fn arguments(args: &[String]) -> Result<Args> {
    let mut pages = [None; 2];
    let mut crop = None;
    let mut overwrite = false;
    let mut files = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--" => {
                for path in it {
                    if path.is_empty() {
                        return Err("Empty PDF overlay path".into());
                    }
                    files.push(expand(path));
                }
                break;
            }
            "--reference-page" | "--generated-page" => {
                let i = usize::from(arg == "--generated-page");
                if pages[i].is_some() {
                    return Err(format!("Duplicate option {arg}"));
                }
                pages[i] = Some(
                    it.next()
                        .and_then(|v| v.parse::<u32>().ok())
                        .filter(|v| *v > 0)
                        .ok_or("Expected a positive one-based page number")?,
                );
            }
            "--crop" if crop.is_none() => {
                let mut r = [0.; 4];
                for v in &mut r {
                    *v = it
                        .next()
                        .and_then(|x| x.parse::<f64>().ok())
                        .filter(|x| x.is_finite())
                        .ok_or("Expected four finite crop coordinates")?;
                }
                if r[2] - r[0] < 1e-6 || r[3] - r[1] < 1e-6 {
                    return Err("Empty or reversed crop rectangle".into());
                }
                crop = Some(r);
            }
            "--overwrite" if !overwrite => overwrite = true,
            _ if arg.starts_with('-') || arg.is_empty() => {
                return Err(format!("Unknown or repeated option {arg}"))
            }
            _ => files.push(expand(arg)),
        }
    }
    Ok(Args {
        paths: files.try_into().map_err(|_| HELP)?,
        pages: pages.map(|p| p.unwrap_or(1)),
        crop,
        overwrite,
    })
}

fn render(d: &Comparison, view: Rect, path: &Path) -> Result<[u32; 2]> {
    let [l, b, r, t] = view;
    let scale = (2304. / (r - l).max(t - b)).min(256.);
    let [w, h] = [r - l, t - b].map(|s| (s * scale).ceil() as u32 + 24);
    let mut pixmap = Pixmap::new(w, h).ok_or("Cannot allocate PDF overlay")?;
    pixmap.fill(Color::WHITE);
    let clip = geometry::Clip::rect(view, Matrix::ID);
    let pt = |[x, y]: Point| {
        (
            (12. + (x - l) * scale) as f32,
            (12. + (t - y) * scale) as f32,
        )
    };
    let mut draw = |edges: &[Edge], rgb: [u8; 3], width: f32| {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], 255);
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            ..Default::default()
        };
        for chunk in edges.chunks(2048) {
            let mut pb = PathBuilder::new();
            for e in chunk {
                let (mut a, mut b) = (e.start, e.end);
                if !clip.trim(&mut a, &mut b) {
                    continue;
                }
                let ((x, y), (u, v)) = (pt(a), pt(b));
                pb.move_to(x, y);
                pb.line_to(u, v);
            }
            if let Some(line) = pb.finish() {
                pixmap.stroke_path(&line, &paint, &stroke, Transform::identity(), None);
            }
        }
    };
    let (gray, red, blue) = ([121, 128, 136], [215, 28, 44], [0, 76, 212]);
    draw(&d.common, gray, 1.55);
    draw(&d.missing, red, 4.);
    draw(&d.extra, blue, 2.45);
    for chunk in d.widths.chunks(2048) {
        let v: Vec<_> = chunk.iter().map(|p| p.reference).collect();
        draw(&v, red, 6.);
        draw(&v, blue, 2.4);
    }
    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut buf, w, h);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(pixmap.data())
            .map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    fs::write(path, buf).map_err(|e| e.to_string())?;
    Ok([w, h])
}

fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn execute(args: Args) -> Result<(bool, Value)> {
    let [reference, generated, controls, dir] = &args.paths;
    let controls_data = read_file(controls)?;
    let c: Controls =
        serde_json::from_slice(&controls_data).map_err(|e| format!("Invalid control file: {e}"))?;
    let tol = c.tolerance_pt;
    let wt = c.width_tolerance_pt.unwrap_or(tol);
    if !tol.is_finite() || !(1e-7..=1e9).contains(&tol) || !(0.0..=1e9).contains(&wt) {
        return Err("Invalid geometry or stroke width tolerance".into());
    }
    let fit = geometry::register(&c)?;
    let load = |path: &Path, page: u32, m: Matrix| -> Result<(pdf::Page, String)> {
        let data = read_file(path)?;
        let result = pdf::extract(&data, page, m, tol)
            .map_err(|e| format!("{} page {page}: {e}", path.display()))?;
        Ok((result, hash(&data)))
    };
    let (a, ha) = load(reference, args.pages[0], Matrix::ID)?;
    let (b, hb) = load(generated, args.pages[1], fit.matrix)?;
    let [w, h] = a.size;
    let mut view = [0., 0., w, h];
    if let Some([l, b, r, t]) = args.crop {
        if l < 0. || b < 0. || r > w || t > h {
            return Err("Crop extends outside the visible reference page".into());
        }
        view = [l, b, r, t];
    } else {
        for e in &b.edges {
            for [x, y] in [e.start, e.end] {
                view = [
                    view[0].min(x),
                    view[1].min(y),
                    view[2].max(x),
                    view[3].max(y),
                ];
            }
        }
    }
    let mut warnings = Vec::new();
    for (key, page) in [("reference", &a), ("generated", &b)] {
        warnings.extend(page.warnings.iter().map(|s| format!("{key}: {s}")));
    }
    if fit.max_residual_pt > tol + 1e-9 {
        warnings.push("Control point residual exceeds tolerance".to_owned());
    }
    if fit.determinant < 0. {
        warnings.push("Registration reflects the drawing".to_owned());
    }
    let d = geometry::compare(&a.edges, &b.edges, tol, wt)?;
    let review = !warnings.is_empty()
        || !d.missing.is_empty()
        || !d.extra.is_empty()
        || !d.widths.is_empty();
    let out = Outputs::new(dir, &NAMES, &args.paths[..3], args.overwrite)?;
    let size = render(&d, view, &out.stage().join(NAMES[0]))?;
    let mut ai = a.info;
    let mut bi = b.info;
    ai["sha256"] = json!(ha);
    bi["sha256"] = json!(hb);
    ai["path"] = json!(reference);
    bi["path"] = json!(generated);
    let info = json!({
        "schema_version":1, "review_required":review, "drawing_accepted":!review,
        "scope":"Selected page vector paths and stroke widths only",
        "inputs":{"reference":ai,"generated":bi,"controls":{"path":controls,"sha256":hash(&controls_data)}},
        "reference_page":args.pages[0],"generated_page":args.pages[1],
        "registration":fit,"tolerance_pt":tol,
        "overlay":{"path":out.dir().join(NAMES[0]),"view_pt":view,"size_px":size,
            "legend":{"gray":"matched","red":"reference only","blue":"generated only","red_blue":"width difference"}},
        "warnings":warnings,
    });
    let summary = json!({"ok":true,"review_required":review,"drawing_accepted":!review,
        "overlay":out.dir().join(NAMES[0]),"report":out.dir().join(NAMES[1]),
        "missing":d.missing.len(),"extra":d.extra.len(),"width_exceeded":d.widths.len(),"warnings":warnings});
    let report = Report {
        metadata: info,
        geometry: GeometryReport {
            matched: d.common.len() + d.widths.len(),
            missing: &d.missing,
            extra: &d.extra,
        },
        width: WidthReport {
            tolerance_pt: wt,
            compared: d.compared_widths,
            max_delta_pt: d.max_width_delta,
            exceeded: d.widths.len(),
            differences: &d.widths,
        },
    };
    let mut writer =
        BufWriter::new(fs::File::create(out.stage().join(NAMES[1])).map_err(|e| e.to_string())?);
    serde_json::to_writer_pretty(&mut writer, &report).map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())?;
    drop(writer);
    out.commit()?;
    Ok((review, summary))
}

pub fn run(args: &[String]) -> u8 {
    if args.len() == 1 && matches!(args[0].as_str(), "-h" | "--help") {
        println!("{HELP}");
        return 0;
    }
    match arguments(args).and_then(execute) {
        Ok((review, summary)) => {
            println!("{summary}");
            if review {
                2
            } else {
                0
            }
        }
        Err(e) => {
            eprintln!("pdf-overlay: {e}");
            println!(
                "{}",
                json!({"ok":false,"review_required":true,"drawing_accepted":false,"error":e})
            );
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn double_dash_preserves_literal_paths() {
        let args = [
            "--reference-page",
            "2",
            "--",
            "-a.pdf",
            "--b.pdf",
            "-h",
            "--overwrite",
        ]
        .map(String::from);
        let parsed = arguments(&args).unwrap();
        assert_eq!(parsed.pages, [2, 1]);
        assert_eq!(
            parsed.paths,
            ["-a.pdf", "--b.pdf", "-h", "--overwrite"].map(PathBuf::from)
        );
        assert!(!parsed.overwrite);
    }
    #[test]
    fn overlay_has_distinct_reference_generated_and_matching_ink() {
        let edge = |y| Edge {
            start: [1., y],
            end: [7., y],
            paint: geometry::Paint::Stroke,
            width_pt: 1.,
        };
        let d = Comparison {
            missing: vec![edge(0.2)],
            extra: vec![edge(0.4)],
            common: vec![edge(0.6)],
            ..Default::default()
        };
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("overlay.png");
        render(&d, [0., 0., 8., 1.], &out).unwrap();
        let image = Pixmap::decode_png(&fs::read(out).unwrap()).unwrap();
        let ink = |y: f64| {
            let p = image.pixel(300, (12. + 256. * (1. - y)) as u32).unwrap();
            (p.red(), p.green(), p.blue())
        };
        let (r, _, b) = ink(0.2);
        assert!(r > 170 && b < 90);
        let (r, _, b) = ink(0.4);
        assert!(b > 160 && r < 90);
        let (r, g, b) = ink(0.6);
        assert!(r < 200 && r.abs_diff(g) < 20 && r.abs_diff(b) < 25);
        assert_eq!(ink(0.8), (255, 255, 255));
    }
}
