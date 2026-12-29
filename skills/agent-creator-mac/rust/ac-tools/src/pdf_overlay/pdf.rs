//! Interpret painted vector paths only. Unverified content is never treated
//! as a clean comparison. Path coordinates are transformed when constructed.
use super::content::{inflate, Content};
use super::geometry::{distance, side, Clip, Edge, Matrix, Paint, Point, Rect};
use super::Result;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const MAX_OPS: usize = 2_000_000;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_POINTS: usize = 1_000_000;

pub(super) struct Page {
    pub size: Point,
    pub info: Value,
    pub edges: Vec<Edge>,
    pub warnings: BTreeSet<String>,
}
fn err(e: lopdf::Error) -> String {
    format!("PDF: {e}")
}
fn field<'a>(doc: &'a Document, d: &'a Dictionary, name: &[u8]) -> Result<Option<&'a Object>> {
    if !d.has(name) {
        return Ok(None);
    }
    let obj = d.get_deref(name, doc).map_err(err)?;
    Ok((!matches!(obj, Object::Null)).then_some(obj))
}
fn inherited<'a>(
    doc: &'a Document,
    mut d: &'a Dictionary,
    key: &[u8],
) -> Result<Option<&'a Object>> {
    for _ in 0..64 {
        if let Some(v) = field(doc, d, key)? {
            return Ok(Some(v));
        }
        let Some(parent) = field(doc, d, b"Parent")? else {
            return Ok(None);
        };
        d = parent.as_dict().map_err(err)?;
    }
    Err("Invalid PDF page tree or parent cycle".into())
}
fn number(o: &Object) -> Result<f64> {
    let n = match o {
        // lopdf stores real operands as f32. Widen the shortest round-trip
        // decimal, so 1.1 w stays on an exact 0.1 pt tolerance boundary.
        Object::Real(v) => v
            .to_string()
            .parse::<f64>()
            .map_err(|_| "Invalid PDF real")?,
        Object::Integer(v) => *v as f64,
        _ => return Err("Expected numeric PDF operand".into()),
    };
    if !n.is_finite() || n.abs() > 1e12 {
        return Err("Invalid PDF coordinate".into());
    }
    Ok(n)
}
fn nums<const N: usize>(a: &[Object]) -> Result<[f64; N]> {
    if a.len() != N {
        return Err(format!("Expected {N} PDF operands, got {}", a.len()));
    }
    let mut out = [0.; N];
    for (v, o) in out.iter_mut().zip(a) {
        *v = number(o)?;
    }
    Ok(out)
}
fn numbers<const N: usize>(doc: &Document, o: &Object) -> Result<[f64; N]> {
    let items = o.as_array().map_err(err)?;
    if items.len() != N {
        return Err(format!("Expected {N} PDF numbers"));
    }
    let mut result = [0.; N];
    for (element, raw) in result.iter_mut().zip(items) {
        *element = number(doc.dereference(raw).map_err(err)?.1)?;
    }
    Ok(result)
}

fn rect(doc: &Document, o: &Object) -> Result<Rect> {
    let [a, b, c, d] = numbers(doc, o)?;
    if a == c || b == d {
        return Err("Empty PDF box".into());
    }
    Ok([a.min(c), b.min(d), a.max(c), b.max(d)])
}

fn page_matrix([l, b, r, t]: Rect, rot: i64, unit: f64) -> Result<(Matrix, Point)> {
    if r <= l || t <= b || !(unit > 0. && unit <= 75000.) {
        return Err("Invalid PDF page bounds or UserUnit".into());
    }
    let scale = Matrix([unit, 0., 0., unit, 0., 0.]);
    let m = match rot {
        0 => Matrix([1., 0., 0., 1., -l, -b]),
        90 => Matrix([0., -1., 1., 0., -b, r]),
        180 => Matrix([-1., 0., 0., -1., r, t]),
        270 => Matrix([0., 1., -1., 0., t, -l]),
        _ => return Err("PDF Rotate must be a multiple of 90".into()),
    };
    let (w, h) = ((r - l) * unit, (t - b) * unit);
    let size = if rot % 180 == 0 { [w, h] } else { [h, w] };
    if !size.iter().all(|s| *s >= 1e-6 && *s <= 1e9) {
        return Err("Unusable PDF page dimensions".into());
    }
    Ok((scale.compose(m), size))
}

// Explicit Flate end-of-stream validation avoids accepting truncated data
// that just happens to contain a complete first drawing operation.
fn stream_bytes(doc: &Document, s: &Stream, budget: &mut usize, out: &mut Vec<u8>) -> Result<()> {
    let mut append = |bytes: &[u8]| -> Result<()> {
        *budget = budget
            .checked_sub(bytes.len())
            .ok_or("PDF decoded stream limit exceeded")?;
        out.extend_from_slice(bytes);
        Ok(())
    };
    if super::loader::flate(doc, &s.dict)? {
        if let Some(params) = super::loader::parameter(doc, &s.dict, b"DecodeParms")? {
            let predictor = field(doc, params.as_dict().map_err(err)?, b"Predictor")?;
            if predictor.is_some_and(|p| p.as_i64().ok() != Some(1)) {
                return Err("Unsupported PDF stream predictor".into());
            }
        }
        inflate(&s.content, append)?;
    } else {
        append(&s.content)?;
    }
    out.push(b'\n');
    Ok(())
}

pub(super) fn extract(data: &[u8], page: u32, align: Matrix, tolerance: f64) -> Result<Page> {
    if !data.starts_with(b"%PDF-") || !data.trim_ascii_end().ends_with(b"%%EOF") {
        return Err("Invalid or incomplete PDF".into());
    }
    let mut budget = MAX_BYTES;
    let doc = super::loader::load(data, &mut budget)?;
    if doc.is_encrypted() {
        return Err("Encrypted PDF requires manual review".into());
    }
    let pages = doc.get_pages();
    let id = *pages
        .get(&page)
        .ok_or_else(|| format!("PDF page {page} not found ({} pages)", pages.len()))?;
    let d = doc.get_dictionary(id).map_err(err)?;
    let media = rect(
        &doc,
        inherited(&doc, d, b"MediaBox")?.ok_or("PDF page has no MediaBox")?,
    )?;
    let mut crop = media;
    if let Some(v) = inherited(&doc, d, b"CropBox")? {
        let b = rect(&doc, v)?;
        crop = [
            media[0].max(b[0]),
            media[1].max(b[1]),
            media[2].min(b[2]),
            media[3].min(b[3]),
        ];
    }
    let rot = inherited(&doc, d, b"Rotate")?
        .map(Object::as_i64)
        .transpose()
        .map_err(err)?
        .unwrap_or(0)
        .rem_euclid(360);
    let unit = field(&doc, d, b"UserUnit")?
        .map(number)
        .transpose()?
        .unwrap_or(1.);
    let (page_matrix, size) = page_matrix(crop, rot, unit)?;
    let ctm = align.compose(page_matrix);
    let res = inherited(&doc, d, b"Resources")?
        .map(Object::as_dict)
        .transpose()
        .map_err(err)?;
    let mut reader = Reader {
        doc: &doc,
        edges: vec![],
        warnings: BTreeSet::new(),
        stack: vec![],
        ops: MAX_OPS,
        bytes: budget,
        points: MAX_POINTS,
        flatness: (tolerance / 8.).clamp(1e-6, 0.1),
    };
    if field(&doc, d, b"Annots")?
        .is_some_and(|a| !matches!(a,Object::Array(list) if list.is_empty()))
    {
        reader.warn("PDF annotations require visual review");
    }
    let mut data = vec![];
    match field(&doc, d, b"Contents")? {
        None => {}
        Some(Object::Array(contents)) => {
            for item in contents {
                let s = doc
                    .dereference(item)
                    .map_err(err)?
                    .1
                    .as_stream()
                    .map_err(err)?;
                stream_bytes(&doc, s, &mut reader.bytes, &mut data)?;
            }
        }
        Some(o) => stream_bytes(
            &doc,
            o.as_stream().map_err(err)?,
            &mut reader.bytes,
            &mut data,
        )?,
    }
    let state = State {
        ctm,
        width: 1.,
        clips: vec![Clip::rect(crop, ctm)],
    };
    reader.walk(data, state, res)?;
    if reader.edges.is_empty() {
        reader.warn("No comparable visible vector paths on the selected page");
    }
    Ok(Page {
        size,
        info: json!({"page":page,"page_count":pages.len(),"width_pt":size[0],"height_pt":size[1],
        "rotation":rot,"user_unit":unit,"crop_box":crop,"segments":reader.edges.len()}),
        edges: reader.edges,
        warnings: reader.warnings,
    })
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    width: f64,
    clips: Vec<Clip>,
}
struct Reader<'a> {
    doc: &'a Document,
    edges: Vec<Edge>,
    warnings: BTreeSet<String>,
    stack: Vec<ObjectId>,
    ops: usize,
    bytes: usize,
    points: usize,
    flatness: f64,
}

fn midpoint(a: Point, b: Point) -> Point {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}
fn push(path: &mut Vec<Point>, p: Point, remaining: &mut usize) -> Result<()> {
    *remaining = remaining
        .checked_sub(1)
        .ok_or("PDF vertex limit exceeded")?;
    if !p.iter().all(|x| x.is_finite() && x.abs() <= 1e12) {
        return Err("Unusable transformed PDF coordinate".into());
    }
    path.push(p);
    Ok(())
}
fn close_path(paths: &mut [Vec<Point>], budget: &mut usize) -> Result<()> {
    if let Some(p) = paths.last_mut() {
        if p.first() != p.last() {
            push(p, p[0], budget)?;
        }
    }
    Ok(())
}

fn cubic(
    path: &mut Vec<Point>,
    [a, b, c, d]: [Point; 4],
    eps: f64,
    depth: u32,
    budget: &mut usize,
) -> Result<()> {
    let chord = distance(a, d);
    if side(a, d, b).abs().max(side(a, d, c).abs()) <= eps * chord
        && distance(a, b) + distance(b, c) + distance(c, d) <= chord + eps
    {
        return push(path, d, budget);
    }
    if depth >= 20 {
        return Err("Bezier subdivision limit exceeded".into());
    }
    let (ab, bc, cd) = (midpoint(a, b), midpoint(b, c), midpoint(c, d));
    let (left, right) = (midpoint(ab, bc), midpoint(bc, cd));
    let mid = midpoint(left, right);
    cubic(path, [a, ab, left, mid], eps, depth + 1, budget)?;
    cubic(path, [mid, right, cd, d], eps, depth + 1, budget)
}

impl<'a> Reader<'a> {
    fn warn(&mut self, reason: &str) {
        self.warnings.insert(reason.to_owned());
    }
    fn form(
        &mut self,
        name: &[u8],
        state: &State,
        resources: Option<&'a Dictionary>,
    ) -> Result<()> {
        let res = resources.ok_or("PDF XObject resources missing")?;
        let objects = res
            .get_deref(b"XObject", self.doc)
            .and_then(Object::as_dict)
            .map_err(err)?;
        let (id, obj) = self
            .doc
            .dereference(objects.get(name).map_err(err)?)
            .map_err(err)?;
        let s = obj.as_stream().map_err(err)?;
        let d = &s.dict;
        if d.get_deref(b"Subtype", self.doc)
            .and_then(Object::as_name)
            .map_err(err)?
            != b"Form"
        {
            self.warn("Image or unsupported PDF XObject requires visual review");
            return Ok(());
        }
        if self.stack.len() >= 32 || id.is_some_and(|id| self.stack.contains(&id)) {
            return Err("Recursive Form XObject or depth limit exceeded".into());
        }
        let mut state = state.clone();
        if let Some(m) = field(self.doc, d, b"Matrix")? {
            state.ctm = state.ctm.compose(Matrix(numbers(self.doc, m)?));
            if !state.ctm.valid() {
                return Err("Invalid PDF Form matrix".into());
            }
        }
        if let Some(b) = field(self.doc, d, b"BBox")? {
            state.clips.push(Clip::rect(rect(self.doc, b)?, state.ctm));
        } else {
            self.warn("Form XObject has no bounding box")
        }
        if d.has(b"Group") || d.has(b"OC") {
            self.warn("Form transparency or optional visibility requires review")
        }
        let local = field(self.doc, d, b"Resources")?
            .map(Object::as_dict)
            .transpose()
            .map_err(err)?
            .or(resources);
        let mut data = vec![];
        stream_bytes(self.doc, s, &mut self.bytes, &mut data)?;
        self.stack.push(id.unwrap_or((0, 0)));
        self.walk(data, state, local)?;
        self.stack.pop();
        Ok(())
    }
    fn stroke(&mut self, start: Point, end: Point, state: &State) -> Result<()> {
        if distance(start, end) <= 1e-10 {
            return Ok(());
        }
        let (mut a, mut b) = (start, end);
        let visible =
            state.clips.iter().all(|clip| clip.trim(&mut a, &mut b)) && distance(a, b) > 1e-10;
        let width = state.ctm.width(start, end, state.width);
        if state.width > 0. {
            let offset = state.ctm.stroke_offset(start, end, state.width);
            let partial = if visible {
                // An ordinary cut perpendicular to the stroke keeps the full width.
                state
                    .clips
                    .iter()
                    .enumerate()
                    .any(|(i, clip)| clip.cuts_width(a, b, offset, i == 0))
            } else {
                // A thick line can still be visible when its entire centerline
                // misses a page, clipping rectangle, or nested Form BBox.
                let at = |p: Point, k: f64| [p[0] + k * offset[0], p[1] + k * offset[1]];
                let mut strip = vec![at(start, 1.), at(start, -1.), at(end, -1.), at(end, 1.)];
                for clip in &state.clips {
                    clip.polygon(&mut strip, &mut false)?;
                }
                strip.len() >= 3
                    && strip[1..]
                        .windows(2)
                        .any(|v| side(strip[0], v[0], v[1]).abs() > 1e-10)
            };
            if partial {
                self.warn("Clipping intersects a stroke width; check the visible outline");
            }
        }
        if visible {
            self.edge(a, b, Paint::Stroke, width)?;
        }
        Ok(())
    }

    fn fill(&mut self, path: &[Point], paint: Paint, state: &State) -> Result<()> {
        let mut polygon = path.to_vec();
        let mut complex = false;
        for clip in &state.clips {
            clip.polygon(&mut polygon, &mut complex)?;
        }
        if complex {
            self.warn("Complex clipped fill requires visual review");
        }
        if let Some(&last) = polygon.last() {
            let mut prev = last;
            for &p in &polygon {
                self.edge(prev, p, paint, 0.)?;
                prev = p;
            }
        }
        Ok(())
    }

    fn edge(&mut self, a: Point, b: Point, paint: Paint, width: f64) -> Result<()> {
        if distance(a, b) <= 1e-10 {
            return Ok(());
        }
        if !width.is_finite() || width > 1e12 {
            return Err("Unusable transformed PDF stroke width".into());
        }
        if self.edges.len() >= MAX_POINTS {
            return Err("PDF painted edge limit exceeded".into());
        }
        self.edges.push(Edge {
            start: a,
            end: b,
            paint,
            width_pt: width,
        });
        Ok(())
    }
    fn walk(&mut self, data: Vec<u8>, mut state: State, res: Option<&'a Dictionary>) -> Result<()> {
        let mut input = Content::new(&data);
        let mut operands = Vec::new();
        let mut stack = Vec::new();
        let mut paths: Vec<Vec<Point>> = Vec::new();
        let mut pending_clip = false;
        while let Some(cmd) = input.operation(&mut operands, &mut self.bytes)? {
            self.ops = self
                .ops
                .checked_sub(1)
                .ok_or("PDF operation limit exceeded")?;
            let args = &operands;
            let ctm = state.ctm;
            let active = || "PDF path operation without current point".to_owned();
            match cmd {
                "q" => {
                    nums::<0>(args)?;
                    if stack.len() >= 128 {
                        return Err("PDF graphics stack limit exceeded".into());
                    }
                    stack.push(state.clone());
                }
                "Q" => {
                    nums::<0>(args)?;
                    state = stack.pop().ok_or("Unbalanced PDF Q")?;
                }
                "cm" => {
                    state.ctm = ctm.compose(Matrix(nums(args)?));
                    if !state.ctm.valid() {
                        return Err("Singular or non-finite PDF matrix".into());
                    }
                }
                "w" => {
                    let [v] = nums(args)?;
                    if v < 0. {
                        return Err("Negative PDF line width".into());
                    }
                    state.width = v;
                }
                "m" => {
                    let mut p = vec![];
                    push(&mut p, ctm.at(nums(args)?), &mut self.points)?;
                    paths.push(p);
                }
                "l" => {
                    push(
                        paths.last_mut().ok_or_else(active)?,
                        ctm.at(nums(args)?),
                        &mut self.points,
                    )?;
                }
                "c" | "v" | "y" => {
                    let path = paths.last_mut().ok_or_else(active)?;
                    let a = *path.last().ok_or_else(active)?;
                    let curve = if cmd == "c" {
                        let [x, y, u, v, r, t] = nums(args)?;
                        [a, ctm.at([x, y]), ctm.at([u, v]), ctm.at([r, t])]
                    } else {
                        let [x, y, r, t] = nums(args)?;
                        let (b, d) = (ctm.at([x, y]), ctm.at([r, t]));
                        if cmd == "v" {
                            [a, a, b, d]
                        } else {
                            [a, b, d, d]
                        }
                    };
                    cubic(path, curve, self.flatness, 0, &mut self.points)?;
                }
                "re" => {
                    let [x, y, w, h] = nums(args)?;
                    let mut p = vec![];
                    for pt in [[x, y], [x + w, y], [x + w, y + h], [x, y + h], [x, y]] {
                        push(&mut p, ctm.at(pt), &mut self.points)?;
                    }
                    paths.push(p);
                }
                "h" => {
                    nums::<0>(args)?;
                    close_path(&mut paths, &mut self.points)?;
                }
                "W" | "W*" => {
                    nums::<0>(args)?;
                    pending_clip = true;
                }
                "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "n" => {
                    nums::<0>(args)?;
                    if matches!(cmd, "s" | "b" | "b*") {
                        close_path(&mut paths, &mut self.points)?;
                    }
                    let fill = matches!(cmd, "f" | "F" | "f*" | "B" | "B*" | "b" | "b*");
                    let stroke = matches!(cmd, "S" | "s" | "B" | "B*" | "b" | "b*");
                    for p in &paths {
                        let kind = if cmd.ends_with('*') {
                            Paint::EvenOdd
                        } else {
                            Paint::Fill
                        };
                        if stroke {
                            for pair in p.windows(2) {
                                self.stroke(pair[0], pair[1], &state)?;
                            }
                        }
                        if fill {
                            self.fill(p, kind, &state)?;
                        }
                    }
                    if pending_clip {
                        let mut p = paths.first().map_or(&[][..], Vec::as_slice);
                        while p.len() > 1 && p.first() == p.last() {
                            p = &p[..p.len() - 1];
                        }
                        if paths.len() == 1
                            && p.len() == 4
                            && (0..4).all(|i| {
                                side(p[i], p[(i + 1) % 4], p[(i + 2) % 4]) * side(p[0], p[1], p[2])
                                    > 0.
                            })
                        {
                            if state.clips.len() >= 64 {
                                return Err("PDF clipping limit exceeded".into());
                            }
                            state.clips.push(Clip::new([p[0], p[1], p[2], p[3]]));
                        } else {
                            self.warn("Complex PDF clipping requires visual review")
                        }
                        pending_clip = false;
                    }
                    paths.clear();
                }
                "Do" => {
                    if args.len() != 1 {
                        return Err("Invalid PDF Do operands".into());
                    }
                    self.form(args[0].as_name().map_err(err)?, &state, res)?;
                }
                "Tj" | "TJ" | "'" | "\"" => self.warn("PDF text and fonts require visual review"),
                "BI" => self.warn("Inline image skipped; review image content visually"),
                "sh" => self.warn("PDF shading requires visual review"),
                "gs" | "BDC" => {
                    self.warn("External graphics state or optional content requires visual review")
                }
                "d" if !matches!(args.first(),Some(Object::Array(v)) if v.is_empty()) => {
                    self.warn("Dashed stroke requires visual review")
                }
                "BT" | "ET" | "Tc" | "Tw" | "Tz" | "TL" | "Tf" | "Tr" | "Ts" | "Td" | "TD"
                | "Tm" | "T*" | "G" | "g" | "RG" | "rg" | "K" | "k" | "CS" | "cs" | "SC" | "sc"
                | "SCN" | "scn" | "J" | "j" | "M" | "d" | "ri" | "i" | "BMC" | "EMC" | "MP"
                | "DP" | "BX" | "EX" => {}
                _ => self.warn("Unsupported PDF operators require visual review"),
            }
        }
        if !stack.is_empty() || pending_clip || !paths.is_empty() {
            return Err("Incomplete PDF graphics state or unpainted path".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_empty_or_closed_subpaths_is_idempotent() {
        let mut paths = vec![];
        let mut budget = 1;
        close_path(&mut paths, &mut budget).unwrap();
        paths.push(vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]]);
        close_path(&mut paths, &mut budget).unwrap();
        close_path(&mut paths, &mut budget).unwrap();
        assert_eq!(paths[0].len(), 5);
        assert_eq!(budget, 0);
    }
    #[test]
    fn box_and_transform_numbers_resolve_indirect_members() {
        let mut doc = Document::new();
        let n = Object::Reference(doc.add_object(Object::Integer(3)));
        let bbox = Object::Array(vec![0.into(), n.clone(), 10.into(), 11.into()]);
        let matrix = Object::Array(vec![1.into(), 0.into(), 0.into(), 1.into(), n, 0.into()]);
        assert_eq!(rect(&doc, &bbox).unwrap(), [0., 3., 10., 11.]);
        assert_eq!(numbers(&doc, &matrix).unwrap(), [1., 0., 0., 1., 3., 0.]);
    }
    #[test]
    fn page_rotations_use_visible_bottom_left() {
        for (deg, target) in [
            (0, [0., 0.]),
            (90, [0., 200.]),
            (180, [200., 100.]),
            (270, [100., 0.]),
        ] {
            let (m, _) = page_matrix([10., 20., 110., 70.], deg, 2.).unwrap();
            assert_eq!(m.at([10., 20.]), target)
        }
    }
    #[test]
    fn straight_reversing_curve_requires_subdivision() {
        let mut p = vec![[0., 0.]];
        let mut budget = 1000;
        cubic(
            &mut p,
            [[0., 0.], [20., 0.], [-20., 0.], [0., 0.]],
            0.01,
            0,
            &mut budget,
        )
        .unwrap();
        assert!(p.len() > 3);
    }
}
