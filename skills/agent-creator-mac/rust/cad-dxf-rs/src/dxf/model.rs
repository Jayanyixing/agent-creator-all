//! Native Rust DXF document data model.

use std::collections::HashMap;
use std::fmt;

use serde_json::{json, Value};

use crate::dxf::geom::{Point2, Point3};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseErrorItem {
    pub handle: Option<String>,
    pub group_code: Option<i32>,
    pub line: usize,
    pub value: String,
    pub message: String,
}

impl ParseErrorItem {
    pub fn to_json(&self) -> Value {
        json!({
            "handle": self.handle,
            "group_code": self.group_code,
            "line": self.line,
            "value": self.value,
            "message": self.message,
        })
    }
}

#[derive(Debug, Clone)]
pub struct DxfLoadError {
    pub message: String,
    pub parse_errors: Vec<ParseErrorItem>,
}

impl DxfLoadError {
    pub fn simple(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            parse_errors: Vec::new(),
        }
    }

    pub fn from_parse_errors(source_label: &str, parse_errors: Vec<ParseErrorItem>) -> Self {
        let count = parse_errors.len();
        let message = if let Some(first) = parse_errors.first() {
            if count == 1 {
                format!("{source_label}: {}", first.message)
            } else {
                format!(
                    "{source_label}: {} (and {} more DXF parse error{})",
                    first.message,
                    count - 1,
                    if count - 1 == 1 { "" } else { "s" }
                )
            }
        } else {
            format!("{source_label}: invalid DXF")
        };
        Self {
            message,
            parse_errors,
        }
    }

    pub fn to_error_json(&self) -> Value {
        if self.parse_errors.is_empty() {
            json!({ "ok": false, "error": self.message })
        } else {
            let errs: Vec<Value> = self.parse_errors.iter().map(|e| e.to_json()).collect();
            json!({
                "ok": false,
                "error": self.message,
                "parse_errors": errs,
            })
        }
    }
}

impl fmt::Display for DxfLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DxfLoadError {}

impl From<String> for DxfLoadError {
    fn from(message: String) -> Self {
        Self::simple(message)
    }
}

pub const DEFAULT_DXF_VERSION: &str = "R2010";
pub const DXF_VERSIONS: &[&str] = &["R12", "R2000", "R2004", "R2007", "R2010", "R2013", "R2018"];

/// Map DXF `$INSUNITS` integer to human-readable name (matches `drawings.UNIT_NAMES`).
pub fn unit_name(units: i64) -> String {
    match units {
        0 => "Unitless".to_string(),
        1 => "Inches".to_string(),
        2 => "Feet".to_string(),
        3 => "Miles".to_string(),
        4 => "Millimeters".to_string(),
        5 => "Centimeters".to_string(),
        6 => "Meters".to_string(),
        7 => "Kilometers".to_string(),
        8 => "Microinches".to_string(),
        9 => "Mils".to_string(),
        10 => "Yards".to_string(),
        11 => "Angstroms".to_string(),
        12 => "Nanometers".to_string(),
        13 => "Microns".to_string(),
        14 => "Decimeters".to_string(),
        15 => "Decameters".to_string(),
        16 => "Hectometers".to_string(),
        17 => "Gigameters".to_string(),
        18 => "Astronomical units".to_string(),
        19 => "Light years".to_string(),
        20 => "Parsecs".to_string(),
        other => format!("Unknown({other})"),
    }
}

/// Minimal valid ASCII R2010 DXF bytes (used for blank AcCoreConsole inputs & bootstrap without Python).
pub fn blank_dxf_bytes() -> Vec<u8> {
    concat!(
        "  0\nSECTION\n  2\nHEADER\n",
        "  9\n$ACADVER\n  1\nAC1024\n",
        "  9\n$DWGCODEPAGE\n  3\nANSI_1252\n",
        "  9\n$INSUNITS\n 70\n4\n",
        "  9\n$MEASUREMENT\n 70\n1\n",
        "  0\nENDSEC\n",
        "  0\nSECTION\n  2\nTABLES\n",
        "  0\nTABLE\n  2\nLAYER\n 70\n1\n",
        "  0\nLAYER\n  2\n0\n 70\n0\n 62\n7\n  6\nContinuous\n",
        "  0\nENDTAB\n",
        "  0\nENDSEC\n",
        "  0\nSECTION\n  2\nENTITIES\n",
        "  0\nENDSEC\n",
        "  0\nEOF\n"
    )
    .as_bytes()
    .to_vec()
}

#[derive(Debug, Clone)]
pub struct Header {
    pub acadver: String,
    pub insunits: i64,
    pub dwgcodepage: String,
    pub extmin: Option<Point3>,
    pub extmax: Option<Point3>,
}

impl Default for Header {
    fn default() -> Self {
        Self {
            acadver: "AC1024".to_string(),
            insunits: 0,
            dwgcodepage: "ANSI_1252".to_string(),
            extmin: None,
            extmax: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub handle: String,
    pub name: String,
    /// Raw group 62 color (negative means layer is OFF).
    pub raw_color: i64,
    pub true_color: Option<u32>,
    pub linetype: String,
    /// Group 370 lineweight in 1/100 mm (-3 = default, -2 = ByBlock, -1 = ByLayer).
    pub lineweight: i32,
    /// Group 70 flags: bit 1 = frozen, bit 4 = locked.
    pub flags: i32,
    /// Group 290 plot flag (default true).
    pub plot: bool,
}

impl Layer {
    pub fn color_abs(&self) -> i32 {
        self.raw_color.unsigned_abs().min(i32::MAX as u64) as i32
    }

    pub fn color_u64(&self) -> u64 {
        self.raw_color.unsigned_abs()
    }

    pub fn is_on(&self) -> bool {
        self.raw_color >= 0
    }

    pub fn is_frozen(&self) -> bool {
        (self.flags & 1) != 0
    }

    pub fn is_locked(&self) -> bool {
        (self.flags & 4) != 0
    }

    pub fn is_visible(&self) -> bool {
        self.is_on() && !self.is_frozen()
    }

    pub fn lineweight_mm(&self) -> Option<f64> {
        if self.lineweight >= 0 {
            Some(((self.lineweight as f64) / 100.0 * 100.0).round() / 100.0)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone)]
pub struct BlockRecord {
    pub handle: String,
    pub name: String,
    pub layout_handle: String,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub name: String,
    pub handle: String,
    pub owner_handle: String,
    pub flags: i32,
    pub xref_path: String,
    pub base_point: Point3,
    pub entities: Vec<Entity>,
}

impl Block {
    pub fn is_xref(&self) -> bool {
        (self.flags & 4) != 0
    }

    pub fn is_overlay(&self) -> bool {
        (self.flags & 8) != 0
    }
}

#[derive(Debug, Clone)]
pub struct LayoutObject {
    pub handle: String,
    pub name: String,
    pub block_record_handle: String,
    pub paper_width: f64,
    pub paper_height: f64,
    pub taborder: i32,
}

#[derive(Debug, Clone)]
pub struct CommonEntity {
    pub dxftype: String,
    pub handle: String,
    pub owner_handle: String,
    pub layer: String,
    /// Group 62 color (default 256 = ByLayer, 0 = ByBlock).
    pub color: i32,
    pub true_color: Option<u32>,
    pub linetype: Option<String>,
    pub lineweight: Option<i32>,
    /// Group 67: 1 = PaperSpace, 0 = ModelSpace.
    pub paperspace: bool,
    /// Group 60: 1 = invisible.
    pub invisible: bool,
    /// Group 210/220/230 extrusion vector (default (0,0,1)).
    pub extrusion: Point3,
}

impl CommonEntity {
    pub fn new(dxftype: String) -> Self {
        Self {
            dxftype,
            handle: String::new(),
            owner_handle: String::new(),
            layer: "0".to_string(),
            color: 256,
            true_color: None,
            linetype: None,
            lineweight: None,
            paperspace: false,
            invisible: false,
            extrusion: Point3::new(0.0, 0.0, 1.0),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LwVertex {
    pub x: f64,
    pub y: f64,
    pub bulge: f64,
}

#[derive(Debug, Clone)]
pub enum HatchEdge {
    Line {
        start: Point2,
        end: Point2,
    },
    Arc {
        center: Point2,
        radius: f64,
        start_deg: f64,
        end_deg: f64,
        ccw: bool,
    },
    Ellipse {
        center: Point2,
        major: Point2,
        ratio: f64,
        start_deg: f64,
        end_deg: f64,
        ccw: bool,
    },
    Spline {
        degree: usize,
        knots: Vec<f64>,
        control_points: Vec<Point2>,
        weights: Vec<f64>,
        fit_points: Vec<Point2>,
    },
}

#[derive(Debug, Clone)]
pub enum HatchBoundary {
    Polyline {
        vertices: Vec<LwVertex>,
        closed: bool,
    },
    Edges(Vec<HatchEdge>),
}

#[derive(Debug, Clone)]
pub struct TextData {
    pub text: String,
    pub insert: Point3,
    pub align: Option<Point3>,
    pub height: f64,
    pub rotation_deg: f64,
    pub width_factor: f64,
    /// AcDbText group 71: backwards (2) and upside down (4).
    pub generation_flags: i32,
    pub halign: i32,
    pub valign: i32,
}

#[derive(Debug, Clone)]
pub struct ViewportData {
    /// Group 10, 20, 30: viewport center in PaperSpace.
    pub center: Point3,
    /// Group 40, 41: viewport width & height in PaperSpace.
    pub width: f64,
    pub height: f64,
    /// Group 69: viewport ID (1 = overall PaperSpace view; >= 2 = ModelSpace viewport).
    pub id: i32,
    /// Group 68: viewport status (> 0 = active/on; 0 = off; -1 = offscreen/exceeds MAXACTVP).
    pub status: i32,
    /// Group 90: viewport status flags (0x1 = perspective, 0x10000 = non-rect clip, 0x20000 = off).
    pub flags: i32,
    /// Group 12, 22: view center point in DCS.
    pub view_center: Point2,
    /// Group 17, 27, 37: view target point in WCS.
    pub view_target: Point3,
    /// Group 16, 26, 36: view direction vector in WCS (default (0, 0, 1)).
    pub view_direction: Point3,
    /// Group 45: view height in ModelSpace units.
    pub view_height: f64,
    /// Group 51: view twist angle in degrees.
    pub view_twist_deg: f64,
    /// Group 331 / 341: per-viewport frozen layer handles or names.
    pub frozen_layers: Vec<String>,
    /// Group 340: clipping boundary entity handle (when non-rectangular clip is active).
    pub clip_entity_handle: Option<String>,
}

#[derive(Debug, Clone)]
pub enum MeshTopology {
    /// M-major vertex order; POLYLINE flag 1 supplies closure along M.
    Grid { m: usize, n: usize, closed_n: bool },
    /// Signed 1-based indices. A negative index hides the following edge.
    Polyface(Vec<[i32; 4]>),
}

impl MeshTopology {
    pub(crate) fn valid(&self, count: usize) -> bool {
        match self {
            Self::Grid { m, n, .. } => *m >= 2 && *n >= 2 && m.checked_mul(*n) == Some(count),
            Self::Polyface(faces) => {
                !faces.is_empty()
                    && faces.iter().all(|face| {
                        face[..3].iter().all(|id| *id != 0)
                            && face.iter().all(|id| id.unsigned_abs() as usize <= count)
                    })
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum EntityKind {
    Line {
        start: Point3,
        end: Point3,
    },
    Point {
        location: Point3,
    },
    Circle {
        center: Point3,
        radius: f64,
    },
    Arc {
        center: Point3,
        radius: f64,
        start_deg: f64,
        end_deg: f64,
    },
    LwPolyline {
        vertices: Vec<LwVertex>,
        closed: bool,
        elevation: f64,
    },
    Polyline {
        vertices: Vec<(Point3, f64)>,
        closed: bool,
        is_3d: bool,
        elevation: Option<f64>,
        mesh: Option<MeshTopology>,
    },
    Ellipse {
        center: Point3,
        major: Point3,
        ratio: f64,
        start_param: f64,
        end_param: f64,
    },
    Spline {
        degree: usize,
        flags: i32,
        knots: Vec<f64>,
        control_points: Vec<Point3>,
        weights: Vec<f64>,
        fit_points: Vec<Point3>,
    },
    Solid {
        /// Stored in DXF order (p0, p1, p2, p3); SOLID/TRACE perimeter is (0, 1, 3, 2).
        points: Vec<Point3>,
        /// True for 3DFACE (sequential perimeter 0,1,2,3), false for SOLID/TRACE (bow-tie 0,1,3,2).
        is_3dface: bool,
    },
    Hatch {
        elevation: f64,
        pattern_name: String,
        solid_fill: bool,
        pattern_angle: f64,
        pattern_scale: f64,
        boundaries: Vec<HatchBoundary>,
    },
    Insert {
        block_name: String,
        insert: Point3,
        xscale: f64,
        yscale: f64,
        zscale: f64,
        rotation_deg: f64,
        col_count: i32,
        row_count: i32,
        col_spacing: f64,
        row_spacing: f64,
        attribs: Vec<Entity>,
    },
    Dimension {
        block_name: String,
        /// Group 12: OCS offset of the graphics block for cloned dimensions.
        insert: Point3,
        defpoint: Point3,
        text_midpoint: Point3,
        defpoint2: Option<Point3>,
        defpoint3: Option<Point3>,
        text_override: String,
        measurement: Option<f64>,
    },
    Text(TextData),
    AttDef {
        constant: bool,
        content: Box<EntityKind>,
    },
    MText {
        text: String,
        insert: Point3,
        x_dir: Option<Point3>,
        height: f64,
        ref_width: f64,
        rotation_deg: f64,
        attachment: i32,
        width_factor: f64,
        warning: Option<&'static str>,
    },
    Leader {
        vertices: Vec<Point3>,
    },
    MultiLeader {
        lines: Vec<Vec<Point3>>,
        text: String,
        anchor: Option<Point3>,
        height: f64,
    },
    Viewport(ViewportData),
    Other,
}

#[derive(Debug, Clone)]
pub struct Entity {
    pub common: CommonEntity,
    pub kind: EntityKind,
}

#[derive(Debug, Clone)]
pub struct DxfDocument {
    pub header: Header,
    pub layers: HashMap<String, Layer>,
    pub block_records: Vec<BlockRecord>,
    pub blocks: HashMap<String, Block>,
    pub entities: Vec<Entity>,
    pub layouts: Vec<LayoutObject>,
    /// Structural warnings encountered during parsing (for `include_audit=true`).
    pub parse_warnings: Vec<String>,
}

fn paperspace_block_rank(name: &str) -> Option<(u8, u64)> {
    const PREFIX: &[u8] = b"*Paper_Space";
    let bytes = name.as_bytes();
    if bytes.len() < PREFIX.len() || !bytes[..PREFIX.len()].eq_ignore_ascii_case(PREFIX) {
        return None;
    }
    let suffix = &bytes[PREFIX.len()..];
    if suffix.is_empty() {
        Some((0, 0))
    } else if suffix.iter().all(u8::is_ascii_digit) {
        std::str::from_utf8(suffix)
            .ok()?
            .parse::<u64>()
            .ok()
            .map(|n| (1, n))
    } else {
        None
    }
}

impl DxfDocument {
    /// Look up a layer case-insensitively (DXF layer names are case-insensitive).
    pub fn find_layer(&self, name: &str) -> Option<&Layer> {
        if let Some(l) = self.layers.get(name) {
            return Some(l);
        }
        self.layers
            .values()
            .find(|l| l.name.eq_ignore_ascii_case(name))
    }

    /// Look up a block case-insensitively.
    pub fn find_block(&self, name: &str) -> Option<&Block> {
        if let Some(b) = self.blocks.get(name) {
            return Some(b);
        }
        self.blocks
            .values()
            .find(|b| b.name.eq_ignore_ascii_case(name))
    }

    // A handleless namesake must not hide the first usable owner handle.
    fn named_block_record_handle(&self, name: &str) -> Option<String> {
        self.block_records
            .iter()
            .find(|br| !br.handle.is_empty() && br.name.eq_ignore_ascii_case(name))
            .map(|br| br.handle.clone())
    }

    // An explicit ordinary BLOCK_RECORD owner overrides the group 67 fallback.
    // Keep these records in ENTITIES for audit, but never draw them as loose
    // geometry. Missing and unknown owners retain the legacy layout fallback.
    fn layout_candidates(&self) -> impl Iterator<Item = &Entity> {
        let mut ordinary: std::collections::HashSet<String> = self
            .block_records
            .iter()
            .filter(|br| {
                !br.handle.is_empty()
                    && br.handle != "0"
                    && !br.name.is_empty()
                    && !br.name.eq_ignore_ascii_case("*Model_Space")
                    && paperspace_block_rank(&br.name).is_none()
                    && (br.layout_handle.is_empty() || br.layout_handle == "0")
            })
            .map(|br| br.handle.to_ascii_uppercase())
            .collect();
        // A LAYOUT may directly reference a nonstandard block name.
        for layout in &self.layouts {
            ordinary.remove(&layout.block_record_handle.to_ascii_uppercase());
        }
        self.entities.iter().filter(move |e| {
            ordinary.is_empty()
                || e.common.owner_handle.is_empty()
                || !ordinary.contains(&e.common.owner_handle.to_ascii_uppercase())
        })
    }

    fn layout_block(&self, block_name: &str, br_handle: &str) -> Option<&Block> {
        (!block_name.is_empty())
            .then(|| self.find_block(block_name))
            .flatten()
            .or_else(|| {
                (!br_handle.is_empty())
                    .then(|| {
                        self.blocks
                            .values()
                            .find(|b| b.owner_handle.eq_ignore_ascii_case(br_handle))
                    })
                    .flatten()
            })
    }

    /// Resolve all layouts in the document: returns `(layout_name, block_record_handle, block_name, paper_size)`.
    pub fn resolved_layouts(&self) -> Vec<(String, String, String, Option<[f64; 2]>)> {
        let mut br_by_handle: HashMap<String, &BlockRecord> = HashMap::new();
        for br in &self.block_records {
            if !br.handle.is_empty() {
                br_by_handle.insert(br.handle.to_ascii_uppercase(), br);
            }
        }

        let mut sorted: Vec<&LayoutObject> = self.layouts.iter().collect();
        sorted.sort_by_key(|l| l.taborder);

        // First pass: resolve every layout whose 330 handle exists in BLOCK_RECORD,
        // or whose handle is referenced by a BLOCK_RECORD's 340 layout_handle, or Model -> *Model_Space.
        let mut resolved_handles: Vec<String> = Vec::with_capacity(sorted.len());
        let mut claimed: std::collections::HashSet<String> = std::collections::HashSet::new();
        for ly in &sorted {
            let direct = (!ly.block_record_handle.is_empty() && ly.block_record_handle != "0")
                .then(|| ly.block_record_handle.to_ascii_uppercase())
                .filter(|k| br_by_handle.contains_key(k))
                .map(|_| ly.block_record_handle.clone());
            let resolved = direct
                .or_else(|| {
                    (!ly.handle.is_empty() && ly.handle != "0")
                        .then(|| {
                            self.block_records
                                .iter()
                                .find(|br| {
                                    !br.handle.is_empty()
                                        && br.layout_handle.eq_ignore_ascii_case(&ly.handle)
                                })
                                .map(|br| br.handle.clone())
                        })
                        .flatten()
                })
                .or_else(|| {
                    if ly.name.eq_ignore_ascii_case("Model") {
                        self.named_block_record_handle("*Model_Space")
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            if !resolved.is_empty() {
                claimed.insert(resolved.to_ascii_uppercase());
            }
            resolved_handles.push(resolved);
        }

        // Second pass: pair remaining unresolved PaperSpace layouts with unclaimed `*Paper_Space*`
        // BLOCK_RECORDs or BLOCKS in canonical order (`*Paper_Space`, then `*Paper_Space0`, ...).
        let mut seen_ps_names: std::collections::HashSet<String> = claimed
            .iter()
            .filter_map(|h| br_by_handle.get(h))
            .filter(|br| paperspace_block_rank(&br.name).is_some())
            .map(|br| br.name.to_ascii_uppercase())
            .collect();

        let mut unclaimed_ps: Vec<(String, String)> = Vec::new();
        for require_handle in [true, false] {
            for br in &self.block_records {
                if br.handle.is_empty() == require_handle {
                    continue;
                }
                if paperspace_block_rank(&br.name).is_none() {
                    continue;
                }
                if !br.handle.is_empty() && claimed.contains(&br.handle.to_ascii_uppercase()) {
                    continue;
                }
                let upper = br.name.to_ascii_uppercase();
                if seen_ps_names.insert(upper) {
                    unclaimed_ps.push((br.handle.clone(), br.name.clone()));
                }
            }
        }
        for blk in self.blocks.values() {
            if paperspace_block_rank(&blk.name).is_none() {
                continue;
            }
            let upper = blk.name.to_ascii_uppercase();
            if seen_ps_names.insert(upper) {
                unclaimed_ps.push((String::new(), blk.name.clone()));
            }
        }
        if seen_ps_names.is_empty()
            || (self.layouts.is_empty() && !seen_ps_names.contains("*PAPER_SPACE"))
        {
            unclaimed_ps.push((String::new(), "*Paper_Space".to_string()));
        }
        unclaimed_ps.sort_by_key(|(_, name)| paperspace_block_rank(name).unwrap_or((2, u64::MAX)));

        let mut unclaimed_ps_iter = unclaimed_ps.into_iter();

        let mut out = Vec::with_capacity(sorted.len());
        for (ly, mut resolved_br_handle) in sorted.into_iter().zip(resolved_handles) {
            let mut fallback_block_name: Option<String> = None;
            if resolved_br_handle.is_empty() && !ly.name.eq_ignore_ascii_case("Model") {
                if let Some((br_h, bname)) = unclaimed_ps_iter.next() {
                    resolved_br_handle = br_h;
                    fallback_block_name = Some(bname);
                }
            }
            let br_key = resolved_br_handle.to_ascii_uppercase();
            let block_name = br_by_handle
                .get(&br_key)
                .map(|br| br.name.clone())
                .or(fallback_block_name)
                .unwrap_or_else(|| {
                    if ly.name.eq_ignore_ascii_case("Model") {
                        "*Model_Space".to_string()
                    } else {
                        String::new()
                    }
                });
            let paper = if ly.paper_width > 0.0
                && ly.paper_height > 0.0
                && ly.paper_width.is_finite()
                && ly.paper_height.is_finite()
            {
                let round1 = |v: f64| {
                    let s = v * 10.0;
                    if s.is_finite() {
                        s.round() / 10.0
                    } else {
                        v
                    }
                };
                Some([round1(ly.paper_width), round1(ly.paper_height)])
            } else {
                None
            };
            out.push((ly.name.clone(), resolved_br_handle, block_name, paper));
        }

        // A partial OBJECTS section can omit just one sheet. Recover populated
        // spaces only after the named layouts have taken their fallback blocks.
        if self.layouts.is_empty() {
            let model = self
                .named_block_record_handle("*Model_Space")
                .unwrap_or_default();
            out.push(("Model".to_string(), model, "*Model_Space".to_string(), None));
        }
        if unclaimed_ps_iter.len() > 0 {
            let model = self.modelspace_block_record_handle(&out);
            let mut used = std::collections::HashSet::new();
            for e in self.layout_candidates() {
                let owner = &e.common.owner_handle;
                if (!model.is_empty() && owner.eq_ignore_ascii_case(&model))
                    || claimed.contains(&owner.to_ascii_uppercase())
                {
                    continue;
                }
                if let Some(br) = br_by_handle
                    .get(&owner.to_ascii_uppercase())
                    .filter(|br| paperspace_block_rank(&br.name).is_some())
                {
                    used.insert(br.name.to_ascii_uppercase());
                } else if e.common.paperspace {
                    used.insert("*PAPER_SPACE".to_string());
                }
            }
            for (handle, name) in unclaimed_ps_iter {
                if used.contains(&name.to_ascii_uppercase())
                    || self
                        .layout_block(&name, &handle)
                        .is_some_and(|b| !b.entities.is_empty())
                {
                    // Use the block name when Layout1 belongs to another sheet.
                    let label = if name.eq_ignore_ascii_case("*Paper_Space")
                        && !out.iter().any(|(n, ..)| n.eq_ignore_ascii_case("Layout1"))
                    {
                        "Layout1".to_string()
                    } else {
                        name.clone()
                    };
                    out.push((label, handle, name, None));
                }
            }
        }
        out
    }

    fn modelspace_block_record_handle(
        &self,
        layouts: &[(String, String, String, Option<[f64; 2]>)],
    ) -> String {
        layouts
            .iter()
            .find(|(n, _, _, _)| n.eq_ignore_ascii_case("Model"))
            .map(|(_, br, _, _)| br.clone())
            .filter(|h| !h.is_empty())
            .or_else(|| self.named_block_record_handle("*Model_Space"))
            .unwrap_or_default()
    }

    /// Return references to all entities belonging to ModelSpace.
    pub fn modelspace_entities(&self) -> Vec<&Entity> {
        let layouts = self.resolved_layouts();
        let model_br = self.modelspace_block_record_handle(&layouts);
        let paperspace_brs: std::collections::HashSet<String> = layouts
            .iter()
            .filter(|(n, br, _, _)| !n.eq_ignore_ascii_case("Model") && !br.is_empty())
            .map(|(_, br, _, _)| br.to_ascii_uppercase())
            .collect();

        let mut out = Vec::new();
        let mut seen_handles: HashMap<String, ()> = HashMap::new();

        // 1. Entities stored inside `BLOCK *Model_Space` in the BLOCKS section.
        let model_block = self.layout_block("*Model_Space", &model_br);
        if let Some(blk) = model_block {
            for e in &blk.entities {
                if !e.common.handle.is_empty() {
                    seen_handles.insert(e.common.handle.to_ascii_uppercase(), ());
                }
                out.push(e);
            }
        }

        // 2. Entities in the ENTITIES section belonging to ModelSpace.
        for e in self.layout_candidates() {
            let belongs =
                if !model_br.is_empty() && e.common.owner_handle.eq_ignore_ascii_case(&model_br) {
                    true
                } else if !e.common.owner_handle.is_empty()
                    && paperspace_brs.contains(&e.common.owner_handle.to_ascii_uppercase())
                {
                    false
                } else {
                    !e.common.paperspace
                };
            if belongs {
                if !e.common.handle.is_empty()
                    && seen_handles.contains_key(&e.common.handle.to_ascii_uppercase())
                {
                    continue;
                }
                out.push(e);
            }
        }
        out
    }

    /// Return references to all entities belonging to a named layout (Model or PaperSpace).
    pub fn layout_entities(&self, layout_name: &str) -> Result<(String, Vec<&Entity>), String> {
        if layout_name.is_empty() || layout_name.eq_ignore_ascii_case("Model") {
            return Ok(("Model".to_string(), self.modelspace_entities()));
        }

        let layouts = self.resolved_layouts();
        let found = layouts
            .iter()
            .find(|(n, _, _, _)| n.eq_ignore_ascii_case(layout_name));

        let Some((resolved_name, br_handle, block_name, _)) = found else {
            let avail: Vec<&str> = layouts.iter().map(|(n, _, _, _)| n.as_str()).collect();
            return Err(format!(
                "Layout '{layout_name}' not found. Available layouts: {avail:?}"
            ));
        };

        let mut out: Vec<&Entity> = Vec::new();
        let mut seen_handles: HashMap<String, ()> = HashMap::new();

        // 1. Entities in BLOCKS section belonging to this layout's block (*Paper_Space0, etc.)
        let block_match = self.layout_block(block_name, br_handle);
        if let Some(blk) = block_match {
            for e in &blk.entities {
                if !e.common.handle.is_empty() {
                    seen_handles.insert(e.common.handle.to_ascii_uppercase(), ());
                }
                out.push(e);
            }
        }

        // 2. Entities in ENTITIES section matching this layout's block_record handle (or active *Paper_Space)
        let is_active_ps = block_name.eq_ignore_ascii_case("*Paper_Space");
        // Collect other layout block_record handles (including *Model_Space even when OBJECTS omits Model LAYOUT!)
        let model_br = self.modelspace_block_record_handle(&layouts);
        let mut other_handles: Vec<&str> = layouts
            .iter()
            .filter(|(n, _, _, _)| n != resolved_name)
            .map(|(_, h, _, _)| h.as_str())
            .filter(|h| !h.is_empty())
            .collect();
        if !model_br.is_empty()
            && !other_handles
                .iter()
                .any(|h| h.eq_ignore_ascii_case(&model_br))
        {
            other_handles.push(model_br.as_str());
        }

        for e in self.layout_candidates() {
            let matches_br = !br_handle.is_empty()
                && !e.common.owner_handle.is_empty()
                && e.common.owner_handle.eq_ignore_ascii_case(br_handle);
            let matches_active_ps = is_active_ps
                && e.common.paperspace
                && !other_handles
                    .iter()
                    .any(|oh| e.common.owner_handle.eq_ignore_ascii_case(oh));

            if matches_br || matches_active_ps {
                if !e.common.handle.is_empty()
                    && seen_handles.contains_key(&e.common.handle.to_ascii_uppercase())
                {
                    continue;
                }
                out.push(e);
            }
        }

        Ok((resolved_name.clone(), out))
    }
}

#[cfg(test)]
mod tests {
    use crate::dxf::parser::parse_bytes;

    #[test]
    fn block_owned_entities_do_not_fall_back_to_a_layout() {
        let drawing = concat!(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n",
            "0\nBLOCK_RECORD\n5\nAF\n2\n*Model_Space\n",
            "0\nBLOCK_RECORD\n5\nBF\n2\n*Paper_Space\n",
            "0\nBLOCK_RECORD\n5\nCF\n2\nDoor\n",
            "0\nBLOCK_RECORD\n5\nDF\n2\n*U27\n",
            "0\nBLOCK_RECORD\n5\nEF\n2\n*D35\n",
            "0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n",
            "0\nLINE\n5\nA1\n330\n cf \n10\n0\n20\n0\n11\n100\n21\n0\n",
            "0\nLINE\n5\nA2\n330\nCF\n67\n1\n10\n0\n20\n0\n11\n200\n21\n0\n",
            "0\nLINE\n5\nA3\n10\n0\n20\n0\n11\n3\n21\n0\n",
            "0\nLINE\n5\nA4\n330\nFF\n67\n1\n10\n0\n20\n0\n11\n4\n21\n0\n",
            "0\nLINE\n5\nA5\n330\nDF\n10\n0\n20\n0\n11\n100\n21\n0\n",
            "0\nLINE\n5\nA6\n330\nEF\n67\n1\n10\n0\n20\n0\n11\n200\n21\n0\n",
            "0\nENDSEC\n0\nEOF\n",
        );
        let doc = parse_bytes(drawing.as_bytes(), "block-owner.dxf").unwrap();
        for (name, handle, max_x) in [("Model", "A3", 3.), ("Layout1", "A4", 4.)] {
            let (_, entities) = doc.layout_entities(name).unwrap();
            assert_eq!(entities.len(), 1);
            assert_eq!(entities[0].common.handle, handle);
            let scene = crate::render::scene::build_scene(&doc, name, false).unwrap();
            assert_eq!(scene.bbox.max_x, max_x);
        }
    }

    #[test]
    fn duplicate_block_records_use_first_available_handle() {
        let drawing = concat!(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n",
            "0\nBLOCK_RECORD\n2\n*model_space\n",
            "0\nBLOCK_RECORD\n5\nAF\n2\n*Model_Space\n",
            "0\nBLOCK_RECORD\n5\nA1\n2\n*Model_Space\n",
            "0\nBLOCK_RECORD\n2\n*paper_space\n",
            "0\nBLOCK_RECORD\n5\nBF\n2\n*Paper_Space\n",
            "0\nBLOCK_RECORD\n5\nB1\n2\n*Paper_Space\n",
            "0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n",
            "0\nLINE\n5\nAA\n330\naf\n67\n1\n10\n0\n20\n0\n11\n10\n21\n0\n",
            "0\nLINE\n5\nBB\n330\nbf\n10\n0\n20\n0\n11\n20\n21\n0\n",
            "0\nENDSEC\n0\nEOF\n",
        );
        let doc = parse_bytes(drawing.as_bytes(), "duplicate.dxf").unwrap();
        let layouts = doc.resolved_layouts();
        assert_eq!(layouts[0].1, "AF");
        assert_eq!(layouts[1].1, "BF");
        let model = doc.modelspace_entities();
        let (_, paper) = doc.layout_entities("Layout1").unwrap();
        assert_eq!(model.len(), 1);
        assert_eq!(model[0].common.handle, "AA");
        assert_eq!(paper.len(), 1);
        assert_eq!(paper[0].common.handle, "BB");
    }
}
