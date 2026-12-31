//! Offline reference/render comparison. The CLI and JSON schema follow
//! blender-workbench/scripts/compare.py (1Pio/blender-workbench, MIT).
mod metrics;
mod raster;
use crate::protected_io::{expand, read_file, Outputs};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

type Size = [usize; 2];
type Mask = Option<Arc<[u8]>>;
type Pair = [Mask; 2];
type Matrix = [[f64; 3]; 2];
type Result<T> = std::result::Result<T, String>;
const SIDES: [&str; 2] = ["reference", "candidate"];
const NAMES: [&str; 3] = ["report.json", "overlay.png", "side_by_side.png"];
const HELP: &str = r#"Usage: ac-tools img-compare --reference IMAGE --candidate IMAGE --out DIR
       [--spec JSON] [--fit pad|reference] [--align bbox] [--overwrite]

Compare a reference and a render. Outputs strict JSON to stdout and report.json,
overlay.png (annotated), and side_by_side.png (raw). Overwrite only replaces
the three artifacts, never inputs. Use --reference=--name.png for a filename
beginning with option characters. Use --fit pad to keep pixels at top-left,
or --fit reference to resize the candidate. --align bbox retains raw metrics.

Spec example (mask paths relative to the spec file):
  {"reference":{"hsv":{"lower":[0,90,60],"upper":[30,255,255]}},
   "candidate":{"alpha":true},
   "regions":[{"name":"opening","rect":[0.2,0,0.8,0.3],"min_component_area":4}],
   "landmarks":[{"name":"tip","reference":[100,25],"candidate":[104,29]}]}

Choose one selector per side: {"mask":"binary.png"}, {"alpha":true}, or hsv.
HSV uses H=0..179, S/V=0..255 inclusive, without hue wrapping. Masks and alpha
use >127 (raw samples for 16-bit grayscale mask files). Source images are
scaled to 8-bit for HSV and display. If every alpha value is above 127, the
image remains visual-only unless you specify a selector.
Region rectangles are normalized in each source. Landmark coordinates are
original image pixels. Deltas are candidate minus reference. Metrics describe
2D image features only."#;

#[derive(Default)]
struct Options {
    paths: [PathBuf; 2],
    out: PathBuf,
    spec: Option<PathBuf>,
    fit: String,
    align: bool,
    overwrite: bool,
}

fn parse(args: &[String]) -> Result<Option<Options>> {
    let mut options = Options::default();
    let mut flags = args.iter();
    while let Some(arg) = flags.next() {
        if matches!(arg.as_str(), "-h" | "--help") {
            return Ok(None);
        }
        let (key, value) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
        if key == "--overwrite" && value.is_none() {
            options.overwrite = true;
            continue;
        }
        let value = value
            .or_else(|| {
                flags
                    .next()
                    .map(String::as_str)
                    .filter(|v| *v != "-h" && !v.starts_with("--"))
            })
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("Expected a value for {key}"))?;
        match key {
            "--reference" => options.paths[0] = expand(value),
            "--candidate" => options.paths[1] = expand(value),
            "--out" => options.out = expand(value),
            "--spec" => options.spec = Some(expand(value)),
            "--fit" if matches!(value, "pad" | "reference") => options.fit = value.into(),
            "--align" if value == "bbox" => options.align = true,
            _ => return Err(format!("Invalid option or value: {key} {value}")),
        }
    }
    if options.out.as_os_str().is_empty() || options.paths.iter().any(|p| p.as_os_str().is_empty())
    {
        return Err("--reference, --candidate and --out are required".into());
    }
    Ok(Some(options))
}

fn check_keys(v: &Value, allowed: &[&str], label: &str) -> Result<()> {
    let obj = v
        .as_object()
        .ok_or_else(|| format!("{label} must be a JSON object"))?;
    let mut unknown: Vec<_> = obj
        .keys()
        .filter(|k| !allowed.contains(&k.as_str()))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        unknown.sort();
        return Err(format!("Unknown {label} keys: {}", unknown.join(", ")));
    }
    Ok(())
}
fn numbers<const N: usize>(v: &Value, label: &str) -> Result<[f64; N]> {
    let error = || format!("{label} must contain {N} finite numbers");
    let items = v.as_array().filter(|a| a.len() == N).ok_or_else(error)?;
    let mut values = [0.; N];
    for (dst, v) in values.iter_mut().zip(items) {
        *dst = v.as_f64().filter(|x| x.is_finite()).ok_or_else(error)?;
    }
    Ok(values)
}
fn entries<'a>(spec: &'a Value, key: &str) -> Result<&'a [Value]> {
    match spec.get(key) {
        None => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        _ => Err(format!("{key} must be a list")),
    }
}

fn extract(
    img: &raster::Image,
    selector: &Value,
    base: &Path,
    label: &str,
    inputs: &mut Vec<PathBuf>,
) -> Result<Mask> {
    let obj = selector
        .as_object()
        .ok_or_else(|| format!("{label} must be a JSON object"))?;
    if obj.len() > 1
        || obj
            .keys()
            .any(|k| !matches!(k.as_str(), "mask" | "alpha" | "hsv"))
    {
        return Err(format!("{label}: choose exactly one of mask, alpha, hsv"));
    }
    if let Some(path) = obj.get("mask") {
        let path = base.join(
            path.as_str()
                .ok_or_else(|| format!("{label}.mask must be a file path"))?,
        );
        let external = raster::Source::open(&path)?;
        if external.size != img.size {
            return Err(format!(
                "{label}: mask dimensions must match its source image"
            ));
        }
        let external = external.decode_mask()?;
        inputs.push(path);
        return Ok(Some(
            external
                .pixels()
                .par_iter()
                .map(|p| {
                    // Pillow RGB -> L, including pixels with zero alpha in an external mask.
                    u8::from(
                        19595 * p[0] as u32 + 38470 * p[1] as u32 + 7471 * p[2] as u32 + 32768
                            >= 128 * 65536,
                    )
                })
                .collect::<Vec<_>>()
                .into(),
        ));
    }
    if let Some(hsv) = obj.get("hsv") {
        check_keys(hsv, &["lower", "upper"], "hsv")?;
        if hsv.get("lower").is_none() || hsv.get("upper").is_none() {
            return Err(format!("{label}.hsv requires lower and upper"));
        }
        let lo = numbers::<3>(&hsv["lower"], "hsv.lower")?;
        let hi = numbers::<3>(&hsv["upper"], "hsv.upper")?;
        for (i, limit) in [179., 255., 255.].iter().enumerate() {
            if lo[i].fract() != 0.
                || hi[i].fract() != 0.
                || lo[i] < 0.
                || lo[i] > hi[i]
                || hi[i] > *limit
            {
                return Err(format!(
                    "{label}: HSV bounds use H=0..179, S/V=0..255; lower <= upper"
                ));
            }
        }
        let ranges: [_; 3] = std::array::from_fn(|i| lo[i] as u8..=hi[i] as u8);
        return Ok(Some(
            img.pixels()
                .par_iter()
                .map(|p| {
                    u8::from(
                        p[3] > 127
                            && raster::hsv(*p)
                                .iter()
                                .zip(&ranges)
                                .all(|(v, r)| r.contains(v)),
                    )
                })
                .collect::<Vec<_>>()
                .into(),
        ));
    }
    if obj.get("alpha").is_some_and(|v| v != true) {
        return Err(format!("{label}.alpha must be true"));
    }
    // An inferred mask covering the whole frame would score the canvas edges.
    if obj.is_empty() && img.pixels().par_iter().all(|p| p[3] > 127) {
        return Ok(None);
    }
    Ok(Some(
        img.pixels()
            .par_iter()
            .map(|p| u8::from(p[3] > 127))
            .collect::<Vec<_>>()
            .into(),
    ))
}

fn bbox(raw: &Value) -> Option<Matrix> {
    let [a, b, c, d] = numbers::<4>(&raw["reference"]["bbox_xyxy"], "bbox").ok()?;
    let [x, y, z, t] = numbers::<4>(&raw["candidate"]["bbox_xyxy"], "bbox").ok()?;
    let scale = ((c - a) / (z - x)).min((d - b) / (t - y));
    Some([
        [scale, 0., ((a + c - 1.) - scale * (x + z - 1.)) / 2.],
        [0., scale, ((b + d - 1.) - scale * (y + t - 1.)) / 2.],
    ])
}

fn landmarks(
    spec: &Value,
    source: [Size; 2],
    size: Size,
    resize: bool,
    matrix: Option<Matrix>,
) -> Result<Vec<Value>> {
    let mut result = Vec::new();
    for (idx, entry) in entries(spec, "landmarks")?.iter().enumerate() {
        check_keys(entry, &["name", "reference", "candidate"], "landmark")?;
        let default = format!("landmark-{}", idx + 1);
        let name = match entry.get("name") {
            Some(n) => {
                let s = n.as_str().ok_or("landmark.name must be a string")?;
                if s.is_empty() {
                    return Err("landmark.name must be non-empty".into());
                }
                s
            }
            None => &default,
        };
        let mut points = [[0.; 2]; 2];
        for (i, side) in SIDES.iter().enumerate() {
            let point = &mut points[i];
            *point = numbers(&entry[*side], &format!("landmark.{side}"))?;
            for axis in 0..2 {
                let n = source[i][axis] as f64;
                if point[axis] < 0. || point[axis] >= n {
                    return Err(format!(
                        "landmark {name}: {side} point is outside its source image"
                    ));
                }
                if resize {
                    point[axis] = (point[axis] + 0.5) * (size[axis] as f64 / n) - 0.5;
                }
                if let (1, Some(m)) = (i, matrix) {
                    point[axis] = m[axis][axis] * point[axis] + m[axis][2];
                }
            }
        }
        let [a, b] = points;
        let [x, y] = [b[0] - a[0], b[1] - a[1]];
        result.push(json!({"name":name,"reference_xy":a,"candidate_xy":b,"delta_xy":[x,y],"distance_px":x.hypot(y)}));
    }
    Ok(result)
}

fn measure(masks: &Pair, size: Size, min: usize) -> Value {
    metrics::compare(masks[0].as_deref(), masks[1].as_deref(), size, min)
}

fn compare(mut args: Options) -> Result<String> {
    fn resolve(p: &Path) -> Result<PathBuf> {
        let raw = p.to_string_lossy();
        if raw.is_empty()
            || raw.ends_with('/')
            || raw.ends_with("/.")
            || raw.ends_with("/..")
            || matches!(raw.as_ref(), "." | "..")
        {
            return Err(format!("Not a regular file: {}", p.display()));
        }
        crate::delivery_version::canonicalize_strict(p).map_err(|e| format!("{}: {e}", p.display()))
    }
    let mut inputs = Vec::new();
    let spec = if let Some(p) = &mut args.spec {
        *p = resolve(p)?;
        inputs.push(p.clone());
        let crate::delivery_version::UniqueJson(val) =
            serde_json::from_slice(&read_file(p)?).map_err(|e| e.to_string())?;
        val
    } else {
        json!({})
    };
    check_keys(
        &spec,
        &["reference", "candidate", "regions", "landmarks"],
        "spec",
    )?;
    let base = args
        .spec
        .as_deref()
        .and_then(Path::parent)
        .unwrap_or(Path::new("."));
    for p in &mut args.paths {
        *p = resolve(p)?;
        inputs.push(p.clone());
    }
    let (a, b) = rayon::join(
        || raster::Source::open(&args.paths[0]),
        || raster::Source::open(&args.paths[1]),
    );
    let (a, b) = (a?, b?);
    let dimensions = [a.size, b.size];
    let resize = args.fit == "reference";
    if dimensions[0] != dimensions[1] && args.fit.is_empty() {
        return Err(format!("Image dimensions differ ({:?} vs {:?}); explicitly choose --fit pad or --fit reference",dimensions[0],dimensions[1]));
    }
    let size = if resize {
        dimensions[0]
    } else {
        std::array::from_fn(|i| dimensions[0][i].max(dimensions[1][i]))
    };
    // Validate both final canvases before decoding either pixel buffer.
    raster::output_sizes(size)?;
    let (a, b) = rayon::join(|| a.decode(), || b.decode());
    let source = [a?, b?];
    let mut original: Pair = [None, None];
    for (i, side) in SIDES.iter().enumerate() {
        original[i] = extract(
            &source[i],
            spec.get(*side).unwrap_or(&json!({})),
            base,
            side,
            &mut inputs,
        )?;
    }
    let mut masks: Pair = std::array::from_fn(|i| {
        raster::fit_mask(&original[i], dimensions[i], size, resize, [0., 0., 1., 1.])
    });
    let points = landmarks(&spec, dimensions, size, resize, None)?;
    let raw = measure(&masks, size, 4);
    let matrix = if args.align { bbox(&raw) } else { None };
    let mut report = json!({
        "schema_version":1,"status":if masks.iter().any(Option::is_none){"visual_only"}else{"diagnostic"},
        "reference":args.paths[0],"candidate":args.paths[1],"spec":args.spec,
        "source_dimensions_wh":{"reference":dimensions[0],"candidate":dimensions[1]},
        "comparison_dimensions_wh":size,"fit":if args.fit.is_empty(){"none"}else{&args.fit},
        "measurement_notes":[
            "Distances use comparison-canvas pixels and rasterized contour samples.",
            "Bboxes are half-open [x0,y0,x1,y1]. Centroid deltas are candidate minus reference.",
            "Counts describe segmented 2D components/holes, not verified mesh features.",
            "Segmentation, camera, lighting and occlusion can affect measurements.",
            "Without an explicit selector, images with alpha above 127 everywhere are visual-only."
        ],
        "raw":raw,"regions":[],"landmarks":points,
        "alignment":{"requested":if args.align{"bbox"}else{"none"},"applied":matrix.is_some(),"candidate_affine_2x3":matrix,
        "note":"Uniform bbox fit removes translation/scale only; it is not camera calibration."}
    });
    if let Some(m) = matrix {
        masks[1] = raster::warp_mask(&masks[1], size, m);
        report["aligned"] = measure(&masks, size, 4);
        report["aligned_landmarks"] = json!(landmarks(&spec, dimensions, size, resize, matrix)?);
    }
    let mut drawings = raster::Drawings::new(size, &masks);
    let mut rows = Vec::new();
    for (idx, entry) in entries(&spec, "regions")?.iter().enumerate() {
        check_keys(
            entry,
            &[
                "name",
                "rect",
                "reference",
                "candidate",
                "min_component_area",
            ],
            "region",
        )?;
        let name = entry["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Each region requires a nonempty name")?;
        let minimum = entry
            .get("min_component_area")
            .map_or(Some(4), Value::as_u64)
            .filter(|v| *v > 0)
            .ok_or("min_component_area must be a positive integer")? as usize;
        let default = json!([0, 0, 1, 1]);
        let rect = entry.get("rect").unwrap_or(&default);
        let bounds = numbers::<4>(rect, "region.rect")?;
        let [x, y, z, t] = bounds;
        if !(x >= 0. && x < z && z <= 1. && y >= 0. && y < t && t <= 1.) {
            return Err(
                "region.rect must be normalized [x0,y0,x1,y1] with increasing coordinates in 0..1"
                    .into(),
            );
        }
        let mut pair: Pair = [None, None];
        for (i, side) in SIDES.iter().enumerate() {
            let input = if let Some(s) = entry.get(*side) {
                extract(
                    &source[i],
                    s,
                    base,
                    &format!("region {name}.{side}"),
                    &mut inputs,
                )?
            } else {
                original[i].clone()
            };
            pair[i] = raster::fit_mask(&input, dimensions[i], size, resize, bounds);
        }
        let mut row = json!({"name":name,"rect":rect,"raw":measure(&pair,size,minimum)});
        if let Some(m) = matrix {
            pair[1] = raster::warp_mask(&pair[1], size, m);
            row["aligned"] = measure(&pair, size, minimum);
        }
        drawings.region(idx, &pair);
        rows.push(row);
    }
    report["regions"] = Value::Array(rows);
    let out = Outputs::new(&args.out, &NAMES, &inputs, args.overwrite)?;
    report["artifacts"] = json!({"report":out.dir().join(NAMES[0]),"overlay":out.dir().join(NAMES[1]),"side_by_side":out.dir().join(NAMES[2])});
    let annotations = report
        .get("aligned_landmarks")
        .unwrap_or(&report["landmarks"]);
    drawings.save(out.stage(), source, resize, matrix, annotations)?;
    let encoded = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    fs::write(out.stage().join(NAMES[0]), format!("{encoded}\n")).map_err(|e| e.to_string())?;
    out.commit()?;
    Ok(encoded)
}

pub fn run(args: &[String]) -> u8 {
    match parse(args).and_then(|options| options.map(compare).transpose()) {
        Ok(None) => {
            println!("{HELP}");
            0
        }
        Ok(Some(report)) => {
            println!("{report}");
            0
        }
        Err(error) => {
            eprintln!("{}", json!({"status":"error","error":error}));
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_is_an_option_only_outside_values() {
        let args = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert!(parse(&args("--help")).unwrap().is_none());
        assert!(parse(&args("--reference -h --candidate b --out out")).is_err());
        assert!(parse(&args("--reference a --candidate b --out --help")).is_err());
        let options = parse(&args("--reference=--help --candidate=-h --out=--val"))
            .unwrap()
            .unwrap();
        assert_eq!(
            options.paths,
            [PathBuf::from("--help"), PathBuf::from("-h")]
        );
        assert_eq!(options.out, PathBuf::from("--val"));
    }
}
