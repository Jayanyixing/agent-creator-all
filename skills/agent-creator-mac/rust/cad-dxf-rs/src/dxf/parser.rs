//! Fast native Rust ASCII DXF parser supporting HEADER, TABLES, BLOCKS, ENTITIES, and OBJECTS.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::dxf::geom::{Point2, Point3};
use crate::dxf::model::{
    Block, BlockRecord, CommonEntity, DxfDocument, Entity, EntityKind, HatchBoundary, HatchEdge,
    Header, Layer, LayoutObject, LwVertex, TextData,
};

const BINARY_DXF_SENTINEL: &[u8] = b"AutoCAD Binary DXF";

/// Parse an ASCII DXF file from disk.
pub fn parse_file(path: &Path) -> Result<DxfDocument, String> {
    if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dwg"))
    {
        return Err(
            "ezdxf/cad-dxf-rs cannot read DWG directly. Use `autocad_convert` (DWG -> DXF) \
             or `autocad_run_lisp` / `autocad_live_*` to work directly with DWG."
                .to_string(),
        );
    }
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    parse_bytes(&bytes, &path.display().to_string())
}

/// Decode raw DXF bytes to UTF-8 string, respecting legacy `$DWGCODEPAGE` if non-UTF-8.
fn decode_dxf_bytes(bytes: &[u8]) -> Result<std::borrow::Cow<'_, str>, String> {
    if bytes.starts_with(BINARY_DXF_SENTINEL) {
        return Err(
            "Binary DXF is not supported directly; convert to ASCII DXF via autocad_convert."
                .to_string(),
        );
    }
    if bytes.starts_with(b"AC10") && bytes.len() >= 6 && bytes[6..bytes.len().min(32)].contains(&0)
    {
        return Err(
            "Input appears to be a binary DWG file, not an ASCII DXF. Convert first with autocad_convert."
                .to_string(),
        );
    }

    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(slice) {
        return Ok(std::borrow::Cow::Borrowed(s));
    }

    // Detect legacy codepage in the first 32 KiB
    let head = String::from_utf8_lossy(&slice[..slice.len().min(32768)]);
    let enc = if head.contains("ANSI_936") || head.contains("GB2312") || head.contains("GBK") {
        encoding_rs::GB18030
    } else if head.contains("ANSI_950") {
        encoding_rs::BIG5
    } else if head.contains("ANSI_932") {
        encoding_rs::SHIFT_JIS
    } else if head.contains("ANSI_949") {
        encoding_rs::EUC_KR
    } else {
        encoding_rs::WINDOWS_1252
    };
    let (decoded, _, _) = enc.decode(slice);
    Ok(decoded)
}

struct PairStream<'a> {
    pairs: Vec<(i32, &'a str)>,
    pos: usize,
}

impl<'a> PairStream<'a> {
    fn from_str(text: &'a str, source_label: &str) -> Result<(Self, Vec<String>), String> {
        let mut pairs = Vec::with_capacity(text.len() / 16);
        let mut warnings = Vec::new();
        let mut lines = text.lines();
        let mut line_no = 0usize;

        while let Some(code_line) = lines.next() {
            line_no += 1;
            let trimmed_code = code_line.trim();
            if trimmed_code.is_empty() {
                // Skip trailing blank lines at EOF
                if lines.clone().all(|l| l.trim().is_empty()) {
                    break;
                }
                return Err(format!(
                    "{source_label} is not a valid DXF: empty group code at line {line_no}"
                ));
            }
            let code: i32 = trimmed_code.parse().map_err(|_| {
                format!(
                    "{source_label} is not a valid DXF: invalid group code {trimmed_code:?} at line {line_no}"
                )
            })?;
            let Some(val_line) = lines.next() else {
                warnings.push(format!(
                    "Truncated DXF pair after group code {code} at line {line_no}"
                ));
                break;
            };
            line_no += 1;
            let val = val_line.strip_suffix('\r').unwrap_or(val_line);
            pairs.push((code, val));
            if code == 0 && val.trim() == "EOF" {
                break;
            }
        }

        if pairs.is_empty() {
            return Err(format!("{source_label} is not a valid DXF: empty file"));
        }
        let has_structure = pairs
            .iter()
            .any(|(c, v)| *c == 0 && matches!(v.trim(), "SECTION" | "EOF"));
        if !has_structure {
            return Err(format!(
                "{source_label} is not a valid DXF: missing SECTION/EOF markers"
            ));
        }
        if !pairs.iter().any(|(c, v)| *c == 0 && v.trim() == "EOF") {
            warnings.push("Missing EOF marker at end of DXF".to_string());
        }

        Ok((Self { pairs, pos: 0 }, warnings))
    }

    fn peek(&self) -> Option<(i32, &'a str)> {
        self.pairs.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<(i32, &'a str)> {
        let p = self.pairs.get(self.pos).copied()?;
        self.pos += 1;
        Some(p)
    }

    /// Collect all pairs belonging to the current record (after its `(0, TYPE)` header),
    /// stopping right before the next `(0, ...)` pair.
    fn collect_record(&mut self) -> Vec<(i32, &'a str)> {
        let mut out = Vec::new();
        while let Some((c, v)) = self.peek() {
            if c == 0 {
                break;
            }
            self.pos += 1;
            out.push((c, v));
        }
        out
    }
}

fn parse_f64(s: &str) -> f64 {
    s.trim().parse::<f64>().unwrap_or(0.0)
}

fn parse_i32(s: &str) -> i32 {
    s.trim().parse::<i32>().unwrap_or(0)
}

fn parse_u32(s: &str) -> Option<u32> {
    s.trim().parse::<u32>().ok()
}

/// Parse an ASCII DXF from raw bytes.
pub fn parse_bytes(bytes: &[u8], source_label: &str) -> Result<DxfDocument, String> {
    let text = decode_dxf_bytes(bytes)?;
    let (mut stream, mut warnings) = PairStream::from_str(&text, source_label)?;

    let mut header = Header::default();
    let mut layers: HashMap<String, Layer> = HashMap::new();
    let mut block_records: Vec<BlockRecord> = Vec::new();
    let mut blocks: HashMap<String, Block> = HashMap::new();
    let mut entities: Vec<Entity> = Vec::new();
    let mut layouts: Vec<LayoutObject> = Vec::new();

    while let Some((code, val)) = stream.next() {
        let vtrim = val.trim();
        if code == 0 && vtrim == "EOF" {
            break;
        }
        if code == 0 && vtrim == "SECTION" {
            let Some((nc, nval)) = stream.next() else {
                warnings.push("Truncated SECTION header".to_string());
                break;
            };
            if nc != 2 {
                warnings.push(format!("Expected section name (code 2), got code {nc}"));
                continue;
            }
            let sec_name = nval.trim().to_ascii_uppercase();
            match sec_name.as_str() {
                "HEADER" => parse_header(&mut stream, &mut header, &mut warnings),
                "TABLES" => {
                    parse_tables(&mut stream, &mut layers, &mut block_records, &mut warnings)
                }
                "BLOCKS" => parse_blocks(&mut stream, &mut blocks, &mut warnings),
                "ENTITIES" => parse_entities_section(&mut stream, &mut entities, &mut warnings),
                "OBJECTS" => parse_objects(&mut stream, &mut layouts, &mut warnings),
                _ => skip_section(&mut stream, &mut warnings),
            }
        }
    }

    // Ensure layer "0" always exists implicitly if DXF omitted TABLES
    if !layers.values().any(|l| l.name == "0") {
        layers.insert(
            "0".to_string(),
            Layer {
                name: "0".to_string(),
                raw_color: 7,
                true_color: None,
                linetype: "Continuous".to_string(),
                lineweight: -3,
                flags: 0,
                plot: true,
            },
        );
    }

    Ok(DxfDocument {
        header,
        layers,
        block_records,
        blocks,
        entities,
        layouts,
        parse_warnings: warnings,
    })
}

fn skip_section(stream: &mut PairStream<'_>, warnings: &mut Vec<String>) {
    while let Some((c, v)) = stream.next() {
        if c == 0 && v.trim() == "ENDSEC" {
            return;
        }
        if c == 0 && v.trim() == "EOF" {
            warnings.push("Section terminated prematurely by EOF".to_string());
            return;
        }
    }
    warnings.push("Unterminated SECTION at end of file".to_string());
}

fn parse_header(stream: &mut PairStream<'_>, header: &mut Header, warnings: &mut Vec<String>) {
    let mut current_var = String::new();
    let mut extmin = [0.0f64; 3];
    let mut extmax = [0.0f64; 3];
    let mut has_extmin = false;
    let mut has_extmax = false;

    while let Some((c, v)) = stream.next() {
        let vt = v.trim();
        if c == 0 && vt == "ENDSEC" {
            break;
        }
        if c == 0 && vt == "EOF" {
            warnings.push("HEADER section missing ENDSEC".to_string());
            break;
        }
        if c == 9 {
            current_var = vt.to_ascii_uppercase();
            continue;
        }
        match current_var.as_str() {
            "$ACADVER" if c == 1 => header.acadver = vt.to_string(),
            "$INSUNITS" if c == 70 => header.insunits = parse_i32(vt),
            "$DWGCODEPAGE" if c == 3 => header.dwgcodepage = vt.to_string(),
            "$EXTMIN" => match c {
                10 => {
                    extmin[0] = parse_f64(vt);
                    has_extmin = true;
                }
                20 => extmin[1] = parse_f64(vt),
                30 => extmin[2] = parse_f64(vt),
                _ => {}
            },
            "$EXTMAX" => match c {
                10 => {
                    extmax[0] = parse_f64(vt);
                    has_extmax = true;
                }
                20 => extmax[1] = parse_f64(vt),
                30 => extmax[2] = parse_f64(vt),
                _ => {}
            },
            _ => {}
        }
    }
    if has_extmin {
        header.extmin = Some(Point3::new(extmin[0], extmin[1], extmin[2]));
    }
    if has_extmax {
        header.extmax = Some(Point3::new(extmax[0], extmax[1], extmax[2]));
    }
}

fn parse_tables(
    stream: &mut PairStream<'_>,
    layers: &mut HashMap<String, Layer>,
    block_records: &mut Vec<BlockRecord>,
    warnings: &mut Vec<String>,
) {
    let mut in_table = String::new();
    while let Some((c, v)) = stream.next() {
        let vt = v.trim();
        if c == 0 && vt == "ENDSEC" {
            return;
        }
        if c == 0 && vt == "EOF" {
            warnings.push("TABLES section missing ENDSEC".to_string());
            return;
        }
        if c == 0 && vt == "TABLE" {
            let rec = stream.collect_record();
            in_table = rec
                .iter()
                .find(|(rc, _)| *rc == 2)
                .map(|(_, rv)| rv.trim().to_ascii_uppercase())
                .unwrap_or_default();
            continue;
        }
        if c == 0 && vt == "ENDTAB" {
            in_table.clear();
            continue;
        }
        if c == 0 {
            let rec = stream.collect_record();
            if in_table == "LAYER" && vt.eq_ignore_ascii_case("LAYER") {
                if let Some(layer) = build_layer(&rec) {
                    layers.insert(layer.name.clone(), layer);
                }
            } else if in_table == "BLOCK_RECORD" && vt.eq_ignore_ascii_case("BLOCK_RECORD") {
                if let Some(br) = build_block_record(&rec) {
                    block_records.push(br);
                }
            }
        }
    }
    warnings.push("Unterminated TABLES section".to_string());
}

fn build_layer(rec: &[(i32, &str)]) -> Option<Layer> {
    let mut name = String::new();
    let mut raw_color = 7;
    let mut true_color = None;
    let mut linetype = "Continuous".to_string();
    let mut lineweight = -3;
    let mut flags = 0;
    let mut plot = true;

    for &(c, v) in rec {
        let vt = v.trim();
        match c {
            2 => name = vt.to_string(),
            6 => {
                if !vt.is_empty() {
                    linetype = vt.to_string();
                }
            }
            62 => raw_color = parse_i32(vt),
            420 => true_color = parse_u32(vt),
            70 => flags = parse_i32(vt),
            290 => plot = parse_i32(vt) != 0,
            370 => lineweight = parse_i32(vt),
            _ => {}
        }
    }
    if name.is_empty() {
        return None;
    }
    Some(Layer {
        name,
        raw_color,
        true_color,
        linetype,
        lineweight,
        flags,
        plot,
    })
}

fn build_block_record(rec: &[(i32, &str)]) -> Option<BlockRecord> {
    let mut handle = String::new();
    let mut name = String::new();
    let mut layout_handle = String::new();
    for &(c, v) in rec {
        let vt = v.trim();
        match c {
            5 => handle = vt.to_string(),
            2 => name = vt.to_string(),
            340 => layout_handle = vt.to_string(),
            _ => {}
        }
    }
    if name.is_empty() {
        return None;
    }
    Some(BlockRecord {
        handle,
        name,
        layout_handle,
    })
}

fn parse_blocks(
    stream: &mut PairStream<'_>,
    blocks: &mut HashMap<String, Block>,
    warnings: &mut Vec<String>,
) {
    while let Some((c, v)) = stream.next() {
        let vt = v.trim();
        if c == 0 && vt == "ENDSEC" {
            return;
        }
        if c == 0 && vt == "EOF" {
            warnings.push("BLOCKS section missing ENDSEC".to_string());
            return;
        }
        if c == 0 && vt.eq_ignore_ascii_case("BLOCK") {
            let rec = stream.collect_record();
            let mut block = build_block_header(&rec);
            parse_entity_sequence(stream, &mut block.entities, "ENDBLK", warnings);
            if !block.name.is_empty() {
                blocks.insert(block.name.clone(), block);
            }
        }
    }
    warnings.push("Unterminated BLOCKS section".to_string());
}

fn build_block_header(rec: &[(i32, &str)]) -> Block {
    let mut name = String::new();
    let mut handle = String::new();
    let mut owner_handle = String::new();
    let mut flags = 0;
    let mut xref_path = String::new();
    let mut base = Point3::ZERO;

    for &(c, v) in rec {
        let vt = v.trim();
        match c {
            1 => xref_path = vt.to_string(),
            2 => name = vt.to_string(),
            3 if name.is_empty() => name = vt.to_string(),
            5 => handle = vt.to_string(),
            330 => owner_handle = vt.to_string(),
            70 => flags = parse_i32(vt),
            10 => base.x = parse_f64(vt),
            20 => base.y = parse_f64(vt),
            30 => base.z = parse_f64(vt),
            _ => {}
        }
    }
    Block {
        name,
        handle,
        owner_handle,
        flags,
        xref_path,
        base_point: base,
        entities: Vec::new(),
    }
}

fn parse_entities_section(
    stream: &mut PairStream<'_>,
    entities: &mut Vec<Entity>,
    warnings: &mut Vec<String>,
) {
    parse_entity_sequence(stream, entities, "ENDSEC", warnings);
}

fn parse_entity_sequence(
    stream: &mut PairStream<'_>,
    out: &mut Vec<Entity>,
    terminator: &str,
    warnings: &mut Vec<String>,
) {
    while let Some((c, v)) = stream.next() {
        let vt = v.trim();
        if c == 0 && vt.eq_ignore_ascii_case(terminator) {
            if terminator.eq_ignore_ascii_case("ENDBLK") {
                // Consume ENDBLK record attributes
                let _ = stream.collect_record();
            }
            return;
        }
        if c == 0 && (vt == "ENDSEC" || vt == "EOF") {
            if !vt.eq_ignore_ascii_case(terminator) {
                warnings.push(format!(
                    "Expected {terminator} while parsing entities, encountered {vt}"
                ));
            }
            return;
        }
        if c != 0 {
            continue;
        }

        let etype = vt.to_ascii_uppercase();
        let rec = stream.collect_record();

        match etype.as_str() {
            "POLYLINE" => {
                let mut ent = build_entity(&etype, &rec);
                let mut verts: Vec<(Point3, f64)> = Vec::new();
                while let Some((sc, sv)) = stream.peek() {
                    if sc != 0 {
                        stream.next();
                        continue;
                    }
                    let svt = sv.trim().to_ascii_uppercase();
                    if svt == "VERTEX" {
                        stream.next();
                        let vrec = stream.collect_record();
                        let mut pt = Point3::ZERO;
                        let mut bulge = 0.0;
                        let mut vflags = 0;
                        for &(vc, vv) in &vrec {
                            match vc {
                                10 => pt.x = parse_f64(vv),
                                20 => pt.y = parse_f64(vv),
                                30 => pt.z = parse_f64(vv),
                                42 => bulge = parse_f64(vv),
                                70 => vflags = parse_i32(vv),
                                _ => {}
                            }
                        }
                        // Skip polyface mesh face-index pseudo-vertices (128 without 64)
                        if (vflags & 128) == 0 || (vflags & 64) != 0 {
                            verts.push((pt, bulge));
                        }
                    } else if svt == "SEQEND" {
                        stream.next();
                        let _ = stream.collect_record();
                        break;
                    } else {
                        break;
                    }
                }
                if let EntityKind::Polyline {
                    ref mut vertices, ..
                } = ent.kind
                {
                    *vertices = verts;
                }
                out.push(ent);
            }
            "INSERT" => {
                let has_attribs = rec.iter().any(|(rc, rv)| *rc == 66 && parse_i32(rv) != 0);
                let mut ent = build_entity(&etype, &rec);
                if has_attribs {
                    let mut attribs = Vec::new();
                    while let Some((sc, sv)) = stream.peek() {
                        if sc != 0 {
                            stream.next();
                            continue;
                        }
                        let svt = sv.trim().to_ascii_uppercase();
                        if svt == "ATTRIB" {
                            stream.next();
                            let arec = stream.collect_record();
                            attribs.push(build_entity("ATTRIB", &arec));
                        } else if svt == "SEQEND" {
                            stream.next();
                            let _ = stream.collect_record();
                            break;
                        } else {
                            break;
                        }
                    }
                    if let EntityKind::Insert {
                        attribs: ref mut a, ..
                    } = ent.kind
                    {
                        *a = attribs;
                    }
                }
                out.push(ent);
            }
            "SEQEND" | "VERTEX" => {
                // Orphaned sub-entity; skip quietly
            }
            _ => {
                out.push(build_entity(&etype, &rec));
            }
        }
    }
}

fn parse_common(etype: &str, rec: &[(i32, &str)]) -> CommonEntity {
    let mut common = CommonEntity::new(etype.to_string());
    let mut in_entity_subclass = true;
    for &(c, v) in rec {
        let vt = v.trim();
        if c == 100 {
            // Stop parsing generic entity codes once inside a specialized subclass only where codes collide
            in_entity_subclass = vt == "AcDbEntity";
        }
        match c {
            5 => common.handle = vt.to_string(),
            330 if common.owner_handle.is_empty() => common.owner_handle = vt.to_string(),
            8 => {
                if !vt.is_empty() {
                    common.layer = vt.to_string();
                }
            }
            6 if in_entity_subclass || common.linetype.is_none() => {
                common.linetype = Some(vt.to_string());
            }
            60 => common.invisible = parse_i32(vt) != 0,
            62 => common.color = parse_i32(vt),
            420 => common.true_color = parse_u32(vt),
            67 => common.paperspace = parse_i32(vt) != 0,
            370 => common.lineweight = Some(parse_i32(vt)),
            210 => common.extrusion.x = parse_f64(vt),
            220 => common.extrusion.y = parse_f64(vt),
            230 => common.extrusion.z = parse_f64(vt),
            _ => {}
        }
    }
    common
}

fn build_entity(etype: &str, rec: &[(i32, &str)]) -> Entity {
    let common = parse_common(etype, rec);
    let kind = match etype {
        "LINE" => {
            let mut s = Point3::ZERO;
            let mut e = Point3::ZERO;
            for &(c, v) in rec {
                match c {
                    10 => s.x = parse_f64(v),
                    20 => s.y = parse_f64(v),
                    30 => s.z = parse_f64(v),
                    11 => e.x = parse_f64(v),
                    21 => e.y = parse_f64(v),
                    31 => e.z = parse_f64(v),
                    _ => {}
                }
            }
            EntityKind::Line { start: s, end: e }
        }
        "POINT" => {
            let mut p = Point3::ZERO;
            for &(c, v) in rec {
                match c {
                    10 => p.x = parse_f64(v),
                    20 => p.y = parse_f64(v),
                    30 => p.z = parse_f64(v),
                    _ => {}
                }
            }
            EntityKind::Point { location: p }
        }
        "CIRCLE" => {
            let mut center = Point3::ZERO;
            let mut radius = 0.0;
            for &(c, v) in rec {
                match c {
                    10 => center.x = parse_f64(v),
                    20 => center.y = parse_f64(v),
                    30 => center.z = parse_f64(v),
                    40 => radius = parse_f64(v),
                    _ => {}
                }
            }
            EntityKind::Circle { center, radius }
        }
        "ARC" => {
            let mut center = Point3::ZERO;
            let mut radius = 0.0;
            let mut start_deg = 0.0;
            let mut end_deg = 360.0;
            for &(c, v) in rec {
                match c {
                    10 => center.x = parse_f64(v),
                    20 => center.y = parse_f64(v),
                    30 => center.z = parse_f64(v),
                    40 => radius = parse_f64(v),
                    50 => start_deg = parse_f64(v),
                    51 => end_deg = parse_f64(v),
                    _ => {}
                }
            }
            EntityKind::Arc {
                center,
                radius,
                start_deg,
                end_deg,
            }
        }
        "LWPOLYLINE" => {
            let mut vertices: Vec<LwVertex> = Vec::new();
            let mut closed = false;
            let mut elevation = 0.0;
            for &(c, v) in rec {
                match c {
                    70 => closed = (parse_i32(v) & 1) != 0,
                    38 => elevation = parse_f64(v),
                    10 => vertices.push(LwVertex {
                        x: parse_f64(v),
                        y: 0.0,
                        bulge: 0.0,
                    }),
                    20 => {
                        if let Some(last) = vertices.last_mut() {
                            last.y = parse_f64(v);
                        }
                    }
                    42 => {
                        if let Some(last) = vertices.last_mut() {
                            last.bulge = parse_f64(v);
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::LwPolyline {
                vertices,
                closed,
                elevation,
            }
        }
        "POLYLINE" => {
            let mut flags = 0;
            for &(c, v) in rec {
                if c == 70 {
                    flags = parse_i32(v);
                }
            }
            EntityKind::Polyline {
                vertices: Vec::new(),
                closed: (flags & 1) != 0,
                is_3d: (flags & 8) != 0,
            }
        }
        "ELLIPSE" => {
            let mut center = Point3::ZERO;
            let mut major = Point3::new(1.0, 0.0, 0.0);
            let mut ratio = 1.0;
            let mut start_param = 0.0;
            let mut end_param = std::f64::consts::TAU;
            for &(c, v) in rec {
                match c {
                    10 => center.x = parse_f64(v),
                    20 => center.y = parse_f64(v),
                    30 => center.z = parse_f64(v),
                    11 => major.x = parse_f64(v),
                    21 => major.y = parse_f64(v),
                    31 => major.z = parse_f64(v),
                    40 => ratio = parse_f64(v),
                    41 => start_param = parse_f64(v),
                    42 => end_param = parse_f64(v),
                    _ => {}
                }
            }
            EntityKind::Ellipse {
                center,
                major,
                ratio,
                start_param,
                end_param,
            }
        }
        "SPLINE" => {
            let mut degree = 3usize;
            let mut flags = 0;
            let mut knots = Vec::new();
            let mut weights = Vec::new();
            let mut control_points: Vec<Point3> = Vec::new();
            let mut fit_points: Vec<Point3> = Vec::new();
            for &(c, v) in rec {
                match c {
                    70 => flags = parse_i32(v),
                    71 => degree = parse_i32(v).max(1) as usize,
                    40 => knots.push(parse_f64(v)),
                    41 => weights.push(parse_f64(v)),
                    10 => control_points.push(Point3::new(parse_f64(v), 0.0, 0.0)),
                    20 => {
                        if let Some(p) = control_points.last_mut() {
                            p.y = parse_f64(v);
                        }
                    }
                    30 => {
                        if let Some(p) = control_points.last_mut() {
                            p.z = parse_f64(v);
                        }
                    }
                    11 => fit_points.push(Point3::new(parse_f64(v), 0.0, 0.0)),
                    21 => {
                        if let Some(p) = fit_points.last_mut() {
                            p.y = parse_f64(v);
                        }
                    }
                    31 => {
                        if let Some(p) = fit_points.last_mut() {
                            p.z = parse_f64(v);
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Spline {
                degree,
                flags,
                knots,
                control_points,
                weights,
                fit_points,
            }
        }
        "SOLID" | "TRACE" | "3DFACE" => {
            let mut p = [Point3::ZERO; 4];
            let mut has3 = false;
            for &(c, v) in rec {
                match c {
                    10 => p[0].x = parse_f64(v),
                    20 => p[0].y = parse_f64(v),
                    30 => p[0].z = parse_f64(v),
                    11 => p[1].x = parse_f64(v),
                    21 => p[1].y = parse_f64(v),
                    31 => p[1].z = parse_f64(v),
                    12 => p[2].x = parse_f64(v),
                    22 => p[2].y = parse_f64(v),
                    32 => p[2].z = parse_f64(v),
                    13 => {
                        p[3].x = parse_f64(v);
                        has3 = true;
                    }
                    23 => {
                        p[3].y = parse_f64(v);
                        has3 = true;
                    }
                    33 => p[3].z = parse_f64(v),
                    _ => {}
                }
            }
            let points = if has3 {
                vec![p[0], p[1], p[2], p[3]]
            } else {
                vec![p[0], p[1], p[2]]
            };
            EntityKind::Solid {
                points,
                is_3dface: etype == "3DFACE",
            }
        }
        "HATCH" => parse_hatch(rec),
        "INSERT" => {
            let mut block_name = String::new();
            let mut insert = Point3::ZERO;
            let mut xscale = 1.0;
            let mut yscale = 1.0;
            let mut zscale = 1.0;
            let mut rotation_deg = 0.0;
            let mut col_count = 1;
            let mut row_count = 1;
            let mut col_spacing = 0.0;
            let mut row_spacing = 0.0;
            for &(c, v) in rec {
                match c {
                    2 => block_name = v.trim().to_string(),
                    10 => insert.x = parse_f64(v),
                    20 => insert.y = parse_f64(v),
                    30 => insert.z = parse_f64(v),
                    41 => xscale = parse_f64(v),
                    42 => yscale = parse_f64(v),
                    43 => zscale = parse_f64(v),
                    50 => rotation_deg = parse_f64(v),
                    70 => col_count = parse_i32(v).max(1),
                    71 => row_count = parse_i32(v).max(1),
                    44 => col_spacing = parse_f64(v),
                    45 => row_spacing = parse_f64(v),
                    _ => {}
                }
            }
            EntityKind::Insert {
                block_name,
                insert,
                xscale,
                yscale,
                zscale,
                rotation_deg,
                col_count,
                row_count,
                col_spacing,
                row_spacing,
                attribs: Vec::new(),
            }
        }
        "DIMENSION" => {
            let mut block_name = String::new();
            let mut defpoint = Point3::ZERO;
            let mut text_midpoint = Point3::ZERO;
            let mut defpoint2 = None;
            let mut defpoint3 = None;
            let mut text_override = String::new();
            let mut measurement = None;
            for &(c, v) in rec {
                match c {
                    2 => block_name = v.trim().to_string(),
                    1 => text_override = v.to_string(),
                    42 => measurement = Some(parse_f64(v)),
                    10 => defpoint.x = parse_f64(v),
                    20 => defpoint.y = parse_f64(v),
                    30 => defpoint.z = parse_f64(v),
                    11 => text_midpoint.x = parse_f64(v),
                    21 => text_midpoint.y = parse_f64(v),
                    31 => text_midpoint.z = parse_f64(v),
                    13 => {
                        defpoint2.get_or_insert(Point3::ZERO).x = parse_f64(v);
                    }
                    23 => {
                        defpoint2.get_or_insert(Point3::ZERO).y = parse_f64(v);
                    }
                    33 => {
                        defpoint2.get_or_insert(Point3::ZERO).z = parse_f64(v);
                    }
                    14 => {
                        defpoint3.get_or_insert(Point3::ZERO).x = parse_f64(v);
                    }
                    24 => {
                        defpoint3.get_or_insert(Point3::ZERO).y = parse_f64(v);
                    }
                    34 => {
                        defpoint3.get_or_insert(Point3::ZERO).z = parse_f64(v);
                    }
                    _ => {}
                }
            }
            EntityKind::Dimension {
                block_name,
                defpoint,
                text_midpoint,
                defpoint2,
                defpoint3,
                text_override,
                measurement,
            }
        }
        "TEXT" | "ATTRIB" => {
            let mut text = String::new();
            let mut insert = Point3::ZERO;
            let mut align: Option<Point3> = None;
            let mut height = 2.5;
            let mut rotation_deg = 0.0;
            let mut width_factor = 1.0;
            let mut halign = 0;
            let mut valign = 0;
            let mut in_second_subclass = false;
            let mut attrib_tag_hidden = false;

            for &(c, v) in rec {
                if c == 100 && (v.trim() == "AcDbText" || v.trim() == "AcDbAttribute") {
                    if in_second_subclass {
                        // Second AcDbText subclass carries 73 valign
                    }
                    in_second_subclass = true;
                }
                match c {
                    1 => text = v.to_string(),
                    10 => insert.x = parse_f64(v),
                    20 => insert.y = parse_f64(v),
                    30 => insert.z = parse_f64(v),
                    11 => align.get_or_insert(Point3::ZERO).x = parse_f64(v),
                    21 => align.get_or_insert(Point3::ZERO).y = parse_f64(v),
                    31 => align.get_or_insert(Point3::ZERO).z = parse_f64(v),
                    40 => height = parse_f64(v),
                    41 => width_factor = parse_f64(v),
                    50 => rotation_deg = parse_f64(v),
                    70 if etype == "ATTRIB" => {
                        attrib_tag_hidden = (parse_i32(v) & 1) != 0;
                    }
                    72 => halign = parse_i32(v),
                    73 | 74 => {
                        // TEXT uses 73 for valign, ATTRIB uses 74 for valign
                        if etype == "TEXT" && c == 73 || etype == "ATTRIB" && c == 74 {
                            valign = parse_i32(v);
                        }
                    }
                    _ => {}
                }
            }
            if attrib_tag_hidden {
                EntityKind::Other
            } else {
                EntityKind::Text(TextData {
                    text,
                    insert,
                    align,
                    height,
                    rotation_deg,
                    width_factor,
                    halign,
                    valign,
                })
            }
        }
        "MTEXT" => {
            let mut text_chunks = String::new();
            let mut tail_text = String::new();
            let mut insert = Point3::ZERO;
            let mut x_dir: Option<Point3> = None;
            let mut height = 2.5;
            let mut ref_width = 0.0;
            let mut rotation_deg = 0.0;
            let mut attachment = 1;
            for &(c, v) in rec {
                match c {
                    3 => text_chunks.push_str(v),
                    1 => tail_text.push_str(v),
                    10 => insert.x = parse_f64(v),
                    20 => insert.y = parse_f64(v),
                    30 => insert.z = parse_f64(v),
                    11 => x_dir.get_or_insert(Point3::ZERO).x = parse_f64(v),
                    21 => x_dir.get_or_insert(Point3::ZERO).y = parse_f64(v),
                    31 => x_dir.get_or_insert(Point3::ZERO).z = parse_f64(v),
                    40 => height = parse_f64(v),
                    41 => ref_width = parse_f64(v),
                    50 => rotation_deg = parse_f64(v),
                    71 => attachment = parse_i32(v),
                    _ => {}
                }
            }
            text_chunks.push_str(&tail_text);
            EntityKind::MText {
                text: text_chunks,
                insert,
                x_dir,
                height,
                ref_width,
                rotation_deg,
                attachment,
            }
        }
        "LEADER" => {
            let mut vertices: Vec<Point3> = Vec::new();
            for &(c, v) in rec {
                match c {
                    10 => vertices.push(Point3::new(parse_f64(v), 0.0, 0.0)),
                    20 => {
                        if let Some(p) = vertices.last_mut() {
                            p.y = parse_f64(v);
                        }
                    }
                    30 => {
                        if let Some(p) = vertices.last_mut() {
                            p.z = parse_f64(v);
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Leader { vertices }
        }
        "MLINE" => {
            let mut vertices: Vec<Point3> = Vec::new();
            for &(c, v) in rec {
                match c {
                    11 => vertices.push(Point3::new(parse_f64(v), 0.0, 0.0)),
                    21 => {
                        if let Some(p) = vertices.last_mut() {
                            p.y = parse_f64(v);
                        }
                    }
                    31 => {
                        if let Some(p) = vertices.last_mut() {
                            p.z = parse_f64(v);
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Leader { vertices }
        }
        "VIEWPORT" => {
            let mut center = Point3::ZERO;
            let mut width = 0.0;
            let mut height = 0.0;
            let mut id = 0;
            for &(c, v) in rec {
                match c {
                    10 => center.x = parse_f64(v),
                    20 => center.y = parse_f64(v),
                    30 => center.z = parse_f64(v),
                    40 => width = parse_f64(v),
                    41 => height = parse_f64(v),
                    69 => id = parse_i32(v),
                    _ => {}
                }
            }
            EntityKind::Viewport {
                center,
                width,
                height,
                id,
            }
        }
        _ => EntityKind::Other,
    };

    Entity { common, kind }
}

fn parse_hatch(rec: &[(i32, &str)]) -> EntityKind {
    let mut pattern_name = String::new();
    let mut solid_fill = false;
    let mut pattern_angle = 0.0;
    let mut pattern_scale = 1.0;
    let mut boundaries = Vec::new();

    let mut i = 0usize;
    let n = rec.len();

    while i < n {
        let (c, v) = rec[i];
        match c {
            2 if pattern_name.is_empty() => pattern_name = v.trim().to_string(),
            70 => solid_fill = parse_i32(v) != 0,
            52 => pattern_angle = parse_f64(v),
            41 => pattern_scale = parse_f64(v),
            91 => {
                let num_paths = parse_i32(v).max(0) as usize;
                i += 1;
                for _ in 0..num_paths {
                    if i >= n {
                        break;
                    }
                    // Advance to group 92 (boundary path type flag)
                    while i < n && rec[i].0 != 92 {
                        if rec[i].0 == 75 || rec[i].0 == 98 {
                            break;
                        }
                        i += 1;
                    }
                    if i >= n || rec[i].0 != 92 {
                        break;
                    }
                    let path_flags = parse_i32(rec[i].1);
                    i += 1;

                    if (path_flags & 2) != 0 {
                        // Polyline boundary
                        let mut closed = true;
                        let mut expected_verts = 0usize;
                        let mut verts: Vec<LwVertex> = Vec::new();
                        while i < n {
                            let (pc, pv) = rec[i];
                            match pc {
                                72 => {
                                    i += 1; // has_bulge
                                }
                                73 => {
                                    closed = parse_i32(pv) != 0;
                                    i += 1;
                                }
                                93 => {
                                    expected_verts = parse_i32(pv).max(0) as usize;
                                    i += 1;
                                }
                                10 => {
                                    verts.push(LwVertex {
                                        x: parse_f64(pv),
                                        y: 0.0,
                                        bulge: 0.0,
                                    });
                                    i += 1;
                                }
                                20 => {
                                    if let Some(last) = verts.last_mut() {
                                        last.y = parse_f64(pv);
                                    }
                                    i += 1;
                                }
                                42 => {
                                    if let Some(last) = verts.last_mut() {
                                        last.bulge = parse_f64(pv);
                                    }
                                    i += 1;
                                }
                                97 => {
                                    // Source boundary objects count; skip count + handles (330)
                                    let skip_objs = parse_i32(pv).max(0) as usize;
                                    i += 1;
                                    for _ in 0..skip_objs {
                                        if i < n && rec[i].0 == 330 {
                                            i += 1;
                                        }
                                    }
                                    break;
                                }
                                92 | 75 | 76 | 98 => break,
                                _ => {
                                    if expected_verts > 0 && verts.len() >= expected_verts {
                                        break;
                                    }
                                    i += 1;
                                }
                            }
                        }
                        if !verts.is_empty() {
                            boundaries.push(HatchBoundary::Polyline {
                                vertices: verts,
                                closed,
                            });
                        }
                    } else {
                        // Edge boundary
                        let mut num_edges = 0usize;
                        if i < n && rec[i].0 == 93 {
                            num_edges = parse_i32(rec[i].1).max(0) as usize;
                            i += 1;
                        }
                        let mut edges = Vec::with_capacity(num_edges);
                        for _ in 0..num_edges {
                            if i >= n || rec[i].0 != 72 {
                                break;
                            }
                            let et = parse_i32(rec[i].1);
                            i += 1;
                            match et {
                                1 => {
                                    // Line edge
                                    let mut sx = 0.0;
                                    let mut sy = 0.0;
                                    let mut ex = 0.0;
                                    let mut ey = 0.0;
                                    while i < n {
                                        match rec[i].0 {
                                            10 => sx = parse_f64(rec[i].1),
                                            20 => sy = parse_f64(rec[i].1),
                                            11 => ex = parse_f64(rec[i].1),
                                            21 => ey = parse_f64(rec[i].1),
                                            _ => break,
                                        }
                                        i += 1;
                                    }
                                    edges.push(HatchEdge::Line {
                                        start: Point2::new(sx, sy),
                                        end: Point2::new(ex, ey),
                                    });
                                }
                                2 => {
                                    // Circular arc edge
                                    let mut cx = 0.0;
                                    let mut cy = 0.0;
                                    let mut r = 0.0;
                                    let mut sa = 0.0;
                                    let mut ea = 360.0;
                                    let mut ccw = true;
                                    while i < n {
                                        match rec[i].0 {
                                            10 => cx = parse_f64(rec[i].1),
                                            20 => cy = parse_f64(rec[i].1),
                                            40 => r = parse_f64(rec[i].1),
                                            50 => sa = parse_f64(rec[i].1),
                                            51 => ea = parse_f64(rec[i].1),
                                            73 => ccw = parse_i32(rec[i].1) != 0,
                                            _ => break,
                                        }
                                        i += 1;
                                    }
                                    edges.push(HatchEdge::Arc {
                                        center: Point2::new(cx, cy),
                                        radius: r,
                                        start_deg: sa,
                                        end_deg: ea,
                                        ccw,
                                    });
                                }
                                3 => {
                                    // Elliptic arc edge
                                    let mut cx = 0.0;
                                    let mut cy = 0.0;
                                    let mut mx = 1.0;
                                    let mut my = 0.0;
                                    let mut ratio = 1.0;
                                    let mut sa = 0.0;
                                    let mut ea = 360.0;
                                    let mut ccw = true;
                                    while i < n {
                                        match rec[i].0 {
                                            10 => cx = parse_f64(rec[i].1),
                                            20 => cy = parse_f64(rec[i].1),
                                            11 => mx = parse_f64(rec[i].1),
                                            21 => my = parse_f64(rec[i].1),
                                            40 => ratio = parse_f64(rec[i].1),
                                            50 => sa = parse_f64(rec[i].1),
                                            51 => ea = parse_f64(rec[i].1),
                                            73 => ccw = parse_i32(rec[i].1) != 0,
                                            _ => break,
                                        }
                                        i += 1;
                                    }
                                    edges.push(HatchEdge::Ellipse {
                                        center: Point2::new(cx, cy),
                                        major: Point2::new(mx, my),
                                        ratio,
                                        start_deg: sa,
                                        end_deg: ea,
                                        ccw,
                                    });
                                }
                                4 => {
                                    // Spline edge
                                    let mut degree = 3usize;
                                    let mut knots = Vec::new();
                                    let mut ctrl: Vec<Point2> = Vec::new();
                                    let mut weights = Vec::new();
                                    let mut fits: Vec<Point2> = Vec::new();
                                    while i < n {
                                        match rec[i].0 {
                                            94 => degree = parse_i32(rec[i].1).max(1) as usize,
                                            73 | 74 | 95 | 96 | 97 => {}
                                            40 => knots.push(parse_f64(rec[i].1)),
                                            10 => ctrl.push(Point2::new(parse_f64(rec[i].1), 0.0)),
                                            20 => {
                                                if let Some(p) = ctrl.last_mut() {
                                                    p.y = parse_f64(rec[i].1);
                                                }
                                            }
                                            42 => weights.push(parse_f64(rec[i].1)),
                                            11 => fits.push(Point2::new(parse_f64(rec[i].1), 0.0)),
                                            21 => {
                                                if let Some(p) = fits.last_mut() {
                                                    p.y = parse_f64(rec[i].1);
                                                }
                                            }
                                            12 | 22 | 13 | 23 => {}
                                            _ => break,
                                        }
                                        i += 1;
                                    }
                                    edges.push(HatchEdge::Spline {
                                        degree,
                                        knots,
                                        control_points: ctrl,
                                        weights,
                                        fit_points: fits,
                                    });
                                }
                                _ => break,
                            }
                        }
                        if i < n && rec[i].0 == 97 {
                            let skip_objs = parse_i32(rec[i].1).max(0) as usize;
                            i += 1;
                            for _ in 0..skip_objs {
                                if i < n && rec[i].0 == 330 {
                                    i += 1;
                                }
                            }
                        }
                        if !edges.is_empty() {
                            boundaries.push(HatchBoundary::Edges(edges));
                        }
                    }
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }

    EntityKind::Hatch {
        pattern_name,
        solid_fill,
        pattern_angle,
        pattern_scale,
        boundaries,
    }
}

fn parse_objects(
    stream: &mut PairStream<'_>,
    layouts: &mut Vec<LayoutObject>,
    warnings: &mut Vec<String>,
) {
    while let Some((c, v)) = stream.next() {
        let vt = v.trim();
        if c == 0 && vt == "ENDSEC" {
            return;
        }
        if c == 0 && vt == "EOF" {
            warnings.push("OBJECTS section missing ENDSEC".to_string());
            return;
        }
        if c == 0 && vt.eq_ignore_ascii_case("LAYOUT") {
            let rec = stream.collect_record();
            if let Some(ly) = build_layout_object(&rec) {
                layouts.push(ly);
            }
        } else if c == 0 {
            let _ = stream.collect_record();
        }
    }
    warnings.push("Unterminated OBJECTS section".to_string());
}

fn build_layout_object(rec: &[(i32, &str)]) -> Option<LayoutObject> {
    let mut handle = String::new();
    let mut name = String::new();
    let mut block_record_handle = String::new();
    let mut paper_width = 0.0;
    let mut paper_height = 0.0;
    let mut taborder = 0;
    let mut subclass = "";

    for &(c, v) in rec {
        let vt = v.trim();
        if c == 100 {
            subclass = vt;
            continue;
        }
        match c {
            5 => handle = vt.to_string(),
            44 if subclass == "AcDbPlotSettings" => paper_width = parse_f64(vt),
            45 if subclass == "AcDbPlotSettings" => paper_height = parse_f64(vt),
            1 if subclass == "AcDbLayout" => name = vt.to_string(),
            71 if subclass == "AcDbLayout" => taborder = parse_i32(vt),
            330 if subclass == "AcDbLayout" => block_record_handle = vt.to_string(),
            _ => {}
        }
    }
    if name.is_empty() {
        return None;
    }
    Some(LayoutObject {
        handle,
        name,
        block_record_handle,
        paper_width,
        paper_height,
        taborder,
    })
}
