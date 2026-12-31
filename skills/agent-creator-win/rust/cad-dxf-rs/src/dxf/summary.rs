//! LRU read cache, `drawing_summary`, 2D/3D extents computation, and structural DXF audit.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Map, Value};

use crate::win_fs::{self, FileStat};

use crate::dxf::expansion::{Expansion, Grid, EXTENTS_WORK};
use crate::dxf::geom::{
    hatch_parameter, tessellate_arc, tessellate_bulge_segment, tessellate_ellipse,
    tessellate_spline, Point2, Transform2D,
};
use crate::dxf::model::{
    unit_name, DxfDocument, DxfLoadError, Entity, EntityKind, HatchBoundary, HatchEdge,
};
use crate::dxf::parser::parse_bytes;

const CACHE_CAPACITY: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FileMetaSig {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, u32),
    ctime: (i64, u32),
}

impl FileMetaSig {
    fn from_stat(st: FileStat) -> Self {
        Self {
            dev: st.id.0,
            ino: st.id.1,
            size: st.size,
            mtime: st.mtime,
            ctime: st.ctime,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    canonical_path: PathBuf,
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, u32),
    ctime: (i64, u32),
}

impl CacheKey {
    fn new(canonical_path: PathBuf, meta: FileMetaSig) -> Self {
        Self {
            canonical_path,
            dev: meta.dev,
            ino: meta.ino,
            size: meta.size,
            mtime: meta.mtime,
            ctime: meta.ctime,
        }
    }
}

struct LruCache {
    order: VecDeque<CacheKey>,
    entries: HashMap<CacheKey, Arc<DxfDocument>>,
    hits: u64,
    misses: u64,
}

impl LruCache {
    fn new() -> Self {
        Self {
            order: VecDeque::with_capacity(CACHE_CAPACITY),
            entries: HashMap::with_capacity(CACHE_CAPACITY),
            hits: 0,
            misses: 0,
        }
    }

    fn get(&mut self, key: &CacheKey) -> Option<Arc<DxfDocument>> {
        if let Some(doc) = self.entries.get(key).cloned() {
            if let Some(pos) = self.order.iter().position(|k| k == key) {
                self.order.remove(pos);
            }
            self.order.push_back(key.clone());
            self.hits += 1;
            Some(doc)
        } else {
            self.misses += 1;
            None
        }
    }

    fn insert(&mut self, key: CacheKey, doc: Arc<DxfDocument>) {
        // Evict any stale entry for the same canonical path first so replacements don't leak slots
        self.invalidate_path(&key.canonical_path);
        if self.entries.len() >= CACHE_CAPACITY {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, doc);
    }

    fn invalidate_path(&mut self, canonical_path: &Path) {
        let keys_to_remove: Vec<CacheKey> = self
            .entries
            .keys()
            .filter(|k| k.canonical_path == canonical_path)
            .cloned()
            .collect();
        for k in keys_to_remove {
            self.entries.remove(&k);
            if let Some(pos) = self.order.iter().position(|x| x == &k) {
                self.order.remove(pos);
            }
        }
    }
}

fn cache() -> &'static Mutex<LruCache> {
    static CACHE: OnceLock<Mutex<LruCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(LruCache::new()))
}

fn file_signature(path: &Path) -> Result<CacheKey, DxfLoadError> {
    let raw = path.to_string_lossy();
    if win_fs::is_dir_like_path(&raw) {
        return Err(DxfLoadError::simple(format!(
            "Expected a regular DXF file: {}",
            path.display()
        )));
    }
    let canonical = crate::accore::canonicalize_strict(path)
        .map_err(|e| DxfLoadError::simple(format!("cannot read {}: {e}", path.display())))?;
    let meta = fs::metadata(&canonical)
        .map_err(|e| DxfLoadError::simple(format!("cannot stat {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(DxfLoadError::simple(format!(
            "Expected a regular DXF file: {}",
            path.display()
        )));
    }
    let st = win_fs::stat_path(&canonical)
        .map_err(|e| DxfLoadError::simple(format!("cannot stat {}: {e}", path.display())))?;
    Ok(CacheKey::new(canonical, FileMetaSig::from_stat(st)))
}

/// Open `path`, capture `fstat` BEFORE reading all bytes, then verify `fstat` + path `stat`
/// AFTER reading (`dev`, `ino`, `size`, `mtime`, `ctime` must match).
/// Retries once on concurrent mid-read mutation; returns an error if still changing.
fn read_verified_bytes_with_hook<F>(
    path: &Path,
    mut after_read_hook: F,
) -> Result<(CacheKey, Vec<u8>), DxfLoadError>
where
    F: FnMut(&Path, usize),
{
    for attempt in 0..2 {
        let raw = path.to_string_lossy();
        if win_fs::is_dir_like_path(&raw) {
            return Err(DxfLoadError::simple(format!(
                "Expected a regular DXF file: {}",
                path.display()
            )));
        }
        let canonical = crate::accore::canonicalize_strict(path)
            .map_err(|e| DxfLoadError::simple(format!("cannot read {}: {e}", path.display())))?;
        let mut file = win_fs::open_read_nonblock(&canonical)
            .map_err(|e| DxfLoadError::simple(format!("cannot read {}: {e}", path.display())))?;
        let pre_meta = file
            .metadata()
            .map_err(|e| DxfLoadError::simple(format!("cannot fstat {}: {e}", path.display())))?;
        if !pre_meta.is_file() {
            return Err(DxfLoadError::simple("Expected a regular DXF file"));
        }
        let pre_sig =
            FileMetaSig::from_stat(win_fs::stat_file(&file).map_err(|e| {
                DxfLoadError::simple(format!("cannot fstat {}: {e}", path.display()))
            })?);

        let mut bytes = Vec::with_capacity(pre_sig.size.min(64 * 1024 * 1024) as usize);
        file.read_to_end(&mut bytes)
            .map_err(|e| DxfLoadError::simple(format!("cannot read {}: {e}", path.display())))?;

        after_read_hook(&canonical, attempt);

        let fd_post_sig = win_fs::stat_file(&file)
            .map(FileMetaSig::from_stat)
            .map_err(|e| DxfLoadError::simple(format!("cannot fstat {}: {e}", path.display())))?;
        let path_post_sig = win_fs::stat_path(&canonical)
            .map(FileMetaSig::from_stat)
            .map_err(|e| DxfLoadError::simple(format!("cannot stat {}: {e}", path.display())))?;

        if (bytes.len() as u64) == pre_sig.size
            && fd_post_sig == pre_sig
            && path_post_sig == pre_sig
        {
            return Ok((CacheKey::new(canonical, pre_sig), bytes));
        }

        if attempt == 1 {
            return Err(DxfLoadError::simple(format!(
                "DXF file {} changed concurrently during read (pre={pre_sig:?}, fd_post={fd_post_sig:?}, path_post={path_post_sig:?}); refusing to accept or cache inconsistent read",
                canonical.display()
            )));
        }
    }

    unreachable!("retry loop returns on attempt 0 or 1")
}

/// Load a DXF document using the in-memory LRU cache keyed by
/// `(canonical_path, dev, ino, size, mtime, ctime)` with post-read verification.
pub fn load_cached(path: &Path) -> Result<Arc<DxfDocument>, DxfLoadError> {
    let expanded = path
        .to_str()
        .filter(|s| *s == "~" || s.starts_with("~/") || s.starts_with("~\\"))
        .map(win_fs::expand_home);
    let path = expanded.as_deref().unwrap_or(path);
    if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dwg"))
    {
        return Err(DxfLoadError::simple(
            "ezdxf/cad-dxf-rs cannot read DWG directly. Use `autocad_convert` (DWG -> DXF) \
             or `autocad_run_lisp` / `autocad_live_*` to work directly with DWG.",
        ));
    }

    let sig = file_signature(path)?;
    if let Ok(mut guard) = cache().lock() {
        if let Some(doc) = guard.get(&sig) {
            return Ok(doc);
        }
    }

    let (verified_key, bytes) = read_verified_bytes_with_hook(path, |_, _| {})?;
    let parsed = Arc::new(parse_bytes(
        &bytes,
        &verified_key.canonical_path.display().to_string(),
    )?);
    if let Ok(mut guard) = cache().lock() {
        guard.insert(verified_key, Arc::clone(&parsed));
    }
    Ok(parsed)
}

/// Explicitly invalidate any cached document for `path` (e.g., after `drawing_run` saves).
pub fn invalidate_cache(path: &Path) {
    let expanded = path
        .to_str()
        .filter(|s| *s == "~" || s.starts_with("~/") || s.starts_with("~\\"))
        .map(win_fs::expand_home);
    let path = expanded.as_deref().unwrap_or(path);
    if let Ok(canonical) = crate::accore::canonicalize_strict(path) {
        if let Ok(mut guard) = cache().lock() {
            guard.invalidate_path(&canonical);
        }
    }
}

/// Return `(hits, misses)` for cache verification tests.
pub fn cache_stats() -> (u64, u64) {
    cache().lock().map(|g| (g.hits, g.misses)).unwrap_or((0, 0))
}

#[derive(Debug, Clone, Copy)]
pub struct BBox2D {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
    pub has_data: bool,
    pub overflowed: bool,
}

impl Default for BBox2D {
    fn default() -> Self {
        Self {
            min_x: f64::INFINITY,
            min_y: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            max_y: f64::NEG_INFINITY,
            has_data: false,
            overflowed: false,
        }
    }
}

impl BBox2D {
    pub fn expand(&mut self, p: Point2) {
        if p.is_finite() {
            self.min_x = self.min_x.min(p.x);
            self.min_y = self.min_y.min(p.y);
            self.max_x = self.max_x.max(p.x);
            self.max_y = self.max_y.max(p.y);
            self.has_data = true;
        } else {
            self.overflowed = true;
        }
    }

    pub fn expand_iter(&mut self, pts: impl IntoIterator<Item = Point2>) {
        for p in pts {
            self.expand(p);
        }
    }
}

/// Legacy bounds-only API. Use `compute_entities_extents_checked` for diagnostics.
pub fn compute_entities_extents(doc: &DxfDocument, entities: &[&Entity]) -> BBox2D {
    compute_entities_extents_checked(doc, entities).0
}

/// Return partial bounds with warnings if block traversal could not finish.
pub fn compute_entities_extents_checked(
    doc: &DxfDocument,
    entities: &[&Entity],
) -> (BBox2D, Vec<String>) {
    let mut bbox = BBox2D::default();
    let mut expansion = Expansion::new(EXTENTS_WORK);
    for e in entities {
        accumulate_entity_bbox(
            doc,
            e,
            Transform2D::IDENTITY,
            Point2::new(0.0, 0.0),
            &mut bbox,
            &mut expansion,
        );
    }
    (bbox, expansion.warnings.into_iter().collect())
}

fn accumulate_entity_bbox(
    doc: &DxfDocument,
    ent: &Entity,
    xform: Transform2D,
    z_vec: Point2,
    bbox: &mut BBox2D,
    expansion: &mut Expansion,
) {
    if ent.common.invisible {
        return;
    }
    let prev_overflow = bbox.overflowed;
    bbox.overflowed = false;
    accumulate_entity_bbox_inner(doc, ent, xform, z_vec, bbox, expansion);
    if bbox.overflowed {
        expansion.partial(ent, "coordinates overflowed f64 bounds");
    }
    bbox.overflowed = prev_overflow || bbox.overflowed;
}

fn accumulate_entity_bbox_inner(
    doc: &DxfDocument,
    ent: &Entity,
    xform: Transform2D,
    z_vec: Point2,
    bbox: &mut BBox2D,
    expansion: &mut Expansion,
) {
    let ext = ent.common.extrusion;
    let (ocs_tf, ocs_z) = xform.project_ocs(z_vec, ext);

    match &ent.kind {
        EntityKind::Line { start, end } => {
            bbox.expand(xform.project_point(z_vec, *start));
            bbox.expand(xform.project_point(z_vec, *end));
        }
        EntityKind::Point { location } => {
            bbox.expand(xform.project_point(z_vec, *location));
        }
        EntityKind::Circle { center, radius } => {
            if *radius > 0.0 && radius.is_finite() {
                // A rotated, nonuniformly scaled circle has axis extrema
                // between tessellation samples. Use the affine row norms.
                let c = ocs_tf.project_point(ocs_z, *center);
                let rx = radius * ocs_tf.a.hypot(ocs_tf.b);
                let ry = radius * ocs_tf.c.hypot(ocs_tf.d);
                let p_min = Point2::new(c.x - rx, c.y - ry);
                let p_max = Point2::new(c.x + rx, c.y + ry);
                if p_min.is_finite() && p_max.is_finite() {
                    bbox.expand(p_min);
                    bbox.expand(p_max);
                } else {
                    expansion.partial(ent, "circle extents overflowed f64 bounds");
                }
            }
        }
        EntityKind::Arc {
            center,
            radius,
            start_deg,
            end_deg,
        } => {
            if *radius > 0.0 && radius.is_finite() {
                let ocs_tf = ocs_tf.at_height(ocs_z, center.z);
                let pts = tessellate_arc(center.xy(), *radius, *start_deg, *end_deg, true);
                for p in pts {
                    bbox.expand(ocs_tf.apply(p));
                }
            }
        }
        EntityKind::LwPolyline {
            vertices,
            closed,
            elevation,
        } => {
            let ocs_tf = ocs_tf.at_height(ocs_z, *elevation);
            if vertices.is_empty() {
                return;
            }
            let n = vertices.len();
            let seg_count = if *closed && n > 1 {
                n
            } else {
                n.saturating_sub(1)
            };
            let mut pts = Vec::with_capacity(n * 2);
            pts.push(Point2::new(vertices[0].x, vertices[0].y));
            for i in 0..seg_count {
                let v1 = vertices[i];
                let v2 = vertices[(i + 1) % n];
                if tessellate_bulge_segment(
                    Point2::new(v1.x, v1.y),
                    Point2::new(v2.x, v2.y),
                    v1.bulge,
                    &mut pts,
                ) {
                    bbox.overflowed = true;
                }
            }
            for p in pts {
                bbox.expand(ocs_tf.apply(p));
            }
        }
        EntityKind::Polyline {
            vertices,
            closed,
            is_3d,
            elevation,
            mesh,
        } => {
            if mesh.as_ref().is_some_and(|m| !m.valid(vertices.len())) {
                expansion.partial(ent, "mesh vertex bounds only, invalid topology");
            }
            if vertices.is_empty() {
                return;
            }
            if *is_3d {
                bbox.expand_iter(vertices.iter().map(|(v, _)| xform.project_point(z_vec, *v)));
                return;
            }
            let tf = ocs_tf.at_height(ocs_z, elevation.unwrap_or(vertices[0].0.z));
            let n = vertices.len();
            let seg_count = if *closed && n > 1 {
                n
            } else {
                n.saturating_sub(1)
            };
            let mut pts = Vec::with_capacity(n * 2);
            pts.push(vertices[0].0.xy());
            for i in 0..seg_count {
                let (p1, b1) = vertices[i];
                let (p2, _) = vertices[(i + 1) % n];
                if tessellate_bulge_segment(p1.xy(), p2.xy(), b1, &mut pts) {
                    bbox.overflowed = true;
                }
            }
            for p in pts {
                bbox.expand(tf.apply(p));
            }
        }
        EntityKind::Ellipse {
            center,
            major,
            ratio,
            start_param,
            end_param,
        } => {
            let mut plane = xform.project_plane(z_vec, *major, ext);
            let c = xform.project_point(z_vec, *center);
            plane.tx = c.x;
            plane.ty = c.y;
            let major_len = major.x.hypot(major.y).hypot(major.z);
            if !c.is_finite() || !major_len.is_finite() || !(major_len * ratio.abs()).is_finite() {
                bbox.overflowed = true;
                return;
            }
            let pts = tessellate_ellipse(
                Point2::new(0.0, 0.0),
                Point2::new(major_len, 0.0),
                *ratio,
                *start_param,
                *end_param,
                true,
            );
            for p in pts {
                bbox.expand(plane.apply(p));
            }
        }
        EntityKind::Spline {
            degree,
            flags,
            knots,
            control_points,
            weights,
            fit_points,
        } => {
            if crate::dxf::geom::spline_exceeds_limit(*degree, control_points.len()) {
                expansion.partial(ent, "high-degree spline exceeds evaluation limit");
                return;
            }
            let c2: Vec<Point2> = control_points
                .iter()
                .map(|p| xform.project_point(z_vec, *p))
                .collect();
            let f2: Vec<Point2> = fit_points
                .iter()
                .map(|p| xform.project_point(z_vec, *p))
                .collect();
            let pts = tessellate_spline(*degree, knots, &c2, weights, &f2, (flags & 1) != 0);
            let had_input = control_points.len() >= 2 || fit_points.len() >= 2;
            if had_input && (pts.len() < 2 || pts.iter().any(|p| !p.is_finite())) {
                expansion.partial(
                    ent,
                    "spline could not be evaluated (zero weights or overflow)",
                );
            }
            for p in pts {
                bbox.expand(p);
            }
        }
        EntityKind::Solid { points, is_3dface } => {
            let (tf, z) = if *is_3dface {
                (xform, z_vec)
            } else {
                (ocs_tf, ocs_z)
            };
            for p in points {
                bbox.expand(tf.project_point(z, *p));
            }
        }
        EntityKind::Hatch {
            boundaries,
            elevation,
            ..
        } => {
            let ocs_tf = ocs_tf.at_height(ocs_z, *elevation);
            if boundaries.is_empty() {
                expansion.partial(ent, "no renderable boundary");
            }
            for b in boundaries {
                match b {
                    HatchBoundary::Polyline { vertices, closed } => {
                        if vertices.is_empty() {
                            continue;
                        }
                        let n = vertices.len();
                        let seg_count = if *closed && n > 1 {
                            n
                        } else {
                            n.saturating_sub(1)
                        };
                        let mut pts = vec![Point2::new(vertices[0].x, vertices[0].y)];
                        for i in 0..seg_count {
                            let v1 = vertices[i];
                            let v2 = vertices[(i + 1) % n];
                            if tessellate_bulge_segment(
                                Point2::new(v1.x, v1.y),
                                Point2::new(v2.x, v2.y),
                                v1.bulge,
                                &mut pts,
                            ) {
                                bbox.overflowed = true;
                            }
                        }
                        for p in pts {
                            bbox.expand(ocs_tf.apply(p));
                        }
                    }
                    HatchBoundary::Edges(edges) => {
                        for edge in edges {
                            match edge {
                                HatchEdge::Line { start, end } => {
                                    bbox.expand(ocs_tf.apply(*start));
                                    bbox.expand(ocs_tf.apply(*end));
                                }
                                HatchEdge::Arc {
                                    center,
                                    radius,
                                    start_deg,
                                    end_deg,
                                    ccw,
                                } => {
                                    for p in
                                        tessellate_arc(*center, *radius, *start_deg, *end_deg, *ccw)
                                    {
                                        bbox.expand(ocs_tf.apply(p));
                                    }
                                }
                                HatchEdge::Ellipse {
                                    center,
                                    major,
                                    ratio,
                                    start_deg,
                                    end_deg,
                                    ccw,
                                } => {
                                    let a = major.x.hypot(major.y);
                                    let b = a * ratio.abs();
                                    if !center.is_finite()
                                        || !major.is_finite()
                                        || !a.is_finite()
                                        || !b.is_finite()
                                        || !ratio.is_finite()
                                    {
                                        bbox.overflowed = true;
                                    } else {
                                        let pts = tessellate_ellipse(
                                            *center,
                                            *major,
                                            *ratio,
                                            hatch_parameter(*start_deg, *ratio),
                                            hatch_parameter(*end_deg, *ratio),
                                            *ccw,
                                        );
                                        if a >= 1e-12 && pts.is_empty() {
                                            bbox.overflowed = true;
                                        }
                                        for p in pts {
                                            bbox.expand(ocs_tf.apply(p));
                                        }
                                    }
                                }
                                HatchEdge::Spline {
                                    degree,
                                    knots,
                                    control_points,
                                    weights,
                                    fit_points,
                                } => {
                                    if crate::dxf::geom::spline_exceeds_limit(
                                        *degree,
                                        control_points.len(),
                                    ) {
                                        expansion.partial(
                                            ent,
                                            "high-degree hatch spline exceeds evaluation limit",
                                        );
                                    } else {
                                        let pts = tessellate_spline(
                                            *degree,
                                            knots,
                                            control_points,
                                            weights,
                                            fit_points,
                                            false,
                                        );
                                        let had_input =
                                            control_points.len() >= 2 || fit_points.len() >= 2;
                                        if had_input
                                            && (pts.len() < 2 || pts.iter().any(|p| !p.is_finite()))
                                        {
                                            expansion.partial(
                                                ent,
                                                "hatch spline could not be evaluated (zero weights or overflow)",
                                            );
                                        }
                                        for p in pts {
                                            bbox.expand(ocs_tf.apply(p));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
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
            attribs,
            ..
        } => {
            let blk = doc.find_block(block_name);
            if blk.is_none_or(|b| b.is_xref()) {
                expansion.partial(ent, &format!("unresolved or external block '{block_name}'"));
            }
            let children = blk.map_or(&[][..], |b| b.entities.as_slice());
            if (children.is_empty() && attribs.is_empty()) || !expansion.enter(block_name) {
                return;
            }
            let frame = ocs_tf
                .compose(Transform2D::translate(insert.x, insert.y))
                .compose(Transform2D::rotate_deg(*rotation_deg));
            let child_tf = blk.map_or(frame, |b| {
                frame
                    .at_height(ocs_z, insert.z - b.base_point.z * zscale)
                    .compose(Transform2D::scale(*xscale, *yscale))
                    .compose(Transform2D::translate(-b.base_point.x, -b.base_point.y))
            });

            // Bound actual geometry in world axes once. All other instances
            // differ only by translation, even for nested, skewed arrays.
            let mut cell = BBox2D::default();
            let child_z = Point2::new(ocs_z.x * zscale, ocs_z.y * zscale);
            let tf_finite = child_tf.a.is_finite()
                && child_tf.b.is_finite()
                && child_tf.c.is_finite()
                && child_tf.d.is_finite()
                && child_tf.tx.is_finite()
                && child_tf.ty.is_finite()
                && child_z.is_finite();
            if !tf_finite {
                expansion.partial(ent, "insert transform overflowed f64 bounds");
            }
            for (child, tf, z) in children
                .iter()
                .map(|e| (e, child_tf, child_z))
                .chain(attribs.iter().map(|e| (e, xform, z_vec)))
            {
                if !expansion.take(child) {
                    break;
                }
                accumulate_entity_bbox(doc, child, tf, z, &mut cell, expansion);
            }
            expansion.leave();
            if cell.has_data {
                let grid = Grid::new(frame, *col_spacing, *row_spacing);
                let mut overflowed = false;
                for c in [0, (*col_count).max(1) - 1] {
                    for r in [0, (*row_count).max(1) - 1] {
                        let d = grid.offset(c, r);
                        let p_min = Point2::new(cell.min_x + d.x, cell.min_y + d.y);
                        let p_max = Point2::new(cell.max_x + d.x, cell.max_y + d.y);
                        if p_min.is_finite() && p_max.is_finite() {
                            bbox.expand(p_min);
                            bbox.expand(p_max);
                        } else {
                            overflowed = true;
                        }
                    }
                }
                if overflowed {
                    expansion.partial(ent, "array extents overflowed f64 bounds");
                }
            }
        }
        EntityKind::Dimension {
            block_name,
            insert,
            defpoint,
            text_midpoint,
            defpoint2,
            defpoint3,
            ..
        } => {
            if !block_name.is_empty() {
                if let Some(blk) = doc
                    .find_block(block_name)
                    .filter(|b| !b.entities.is_empty())
                {
                    let frame = ocs_tf.dimension_block(ocs_z, *text_midpoint, *insert);
                    if expansion.enter(&blk.name) {
                        for child in &blk.entities {
                            if !expansion.take(child) {
                                break;
                            }
                            accumulate_entity_bbox(doc, child, frame, ocs_z, bbox, expansion);
                        }
                        expansion.leave();
                    }
                    return;
                }
            }
            expansion.partial(
                ent,
                "missing dimension graphics block, definition points only",
            );
            bbox.expand(xform.project_point(z_vec, *defpoint));
            bbox.expand(ocs_tf.project_point(ocs_z, *text_midpoint));
            if let Some(p2) = defpoint2 {
                bbox.expand(xform.project_point(z_vec, *p2));
            }
            if let Some(p3) = defpoint3 {
                bbox.expand(xform.project_point(z_vec, *p3));
            }
        }
        EntityKind::Text(_) | EntityKind::MText { .. } => {
            use crate::render::scene::{project_mtext, project_text, text_bbox_corners};
            let label = if matches!(ent.kind, EntityKind::Text(_)) {
                project_text(ent, ocs_tf, ocs_z, [0; 3], expansion)
            } else {
                project_mtext(ent, xform, z_vec, [0; 3], expansion)
            };
            if let Some(label) = label {
                bbox.expand_iter(text_bbox_corners(&label));
            }
        }
        EntityKind::AttDef { constant, content } => {
            if !expansion.in_block() || *constant {
                use crate::render::scene::{project_mtext, project_text, text_bbox_corners};
                let inner_ent = Entity {
                    common: ent.common.clone(),
                    kind: (**content).clone(),
                };
                let label = if matches!(inner_ent.kind, EntityKind::Text(_)) {
                    project_text(&inner_ent, ocs_tf, ocs_z, [0; 3], expansion)
                } else {
                    project_mtext(&inner_ent, xform, z_vec, [0; 3], expansion)
                };
                if let Some(label) = label {
                    bbox.expand_iter(text_bbox_corners(&label));
                }
            }
        }
        EntityKind::MultiLeader {
            lines,
            anchor,
            height,
            text,
        } => {
            expansion.partial(
                ent,
                "approximate leader paths and text only, arrowheads and styles omitted",
            );
            bbox.expand_iter(
                lines
                    .iter()
                    .flatten()
                    .map(|v| xform.project_point(z_vec, *v)),
            );
            if let Some(p) = anchor {
                bbox.expand(xform.project_point(z_vec, *p));
                let lines = super::geom::clean_mtext(text);
                let w = lines.iter().map(|s| s.chars().count()).max().unwrap_or(0) as f64
                    * height.abs()
                    * 0.75;
                let h = height.abs() * lines.len() as f64 * 1.35;
                bbox.expand(
                    xform
                        .at_height(z_vec, p.z)
                        .apply(Point2::new(p.x + w, p.y - h)),
                );
            }
        }
        EntityKind::Leader { vertices } => {
            if ent.common.dxftype == "MLINE" {
                expansion.partial(ent, "centerline bounds only, style offsets omitted");
            }
            for v in vertices {
                bbox.expand(xform.project_point(z_vec, *v));
            }
        }
        EntityKind::Viewport(vp) => {
            if vp.id != 1 && vp.width > 0.0 && vp.height > 0.0 {
                let hw = 0.5 * vp.width;
                let hh = 0.5 * vp.height;
                bbox.expand(xform.apply(Point2::new(vp.center.x - hw, vp.center.y - hh)));
                bbox.expand(xform.apply(Point2::new(vp.center.x + hw, vp.center.y + hh)));
            }
        }
        EntityKind::Other => expansion.partial(ent, "unsupported entity skipped"),
    }
}

/// Run structural audit checks on a parsed DXF document (read-only, never mutates the doc).
pub fn audit_document(doc: &DxfDocument) -> Value {
    let mut errors: Vec<String> = Vec::new();
    let fixes: Vec<String> = Vec::new();

    for w in &doc.parse_warnings {
        errors.push(w.clone());
    }

    let is_r12 = doc.header.acadver.eq_ignore_ascii_case("AC1009");
    let known_layers: HashSet<String> = doc.layers.keys().map(|k| k.to_ascii_uppercase()).collect();
    let known_blocks: HashSet<String> = doc.blocks.keys().map(|k| k.to_ascii_uppercase()).collect();

    let mut seen_handles: HashSet<String> = HashSet::new();

    let mut check_entity = |e: &Entity| {
        if !is_r12 && e.common.handle.is_empty() {
            errors.push(format!(
                "Entity {} is missing a DXF handle (code 5)",
                e.common.dxftype
            ));
        } else if !e.common.handle.is_empty() {
            let h = e.common.handle.to_ascii_uppercase();
            if !seen_handles.insert(h.clone()) {
                errors.push(format!(
                    "Duplicate entity handle '{h}' on {}",
                    e.common.dxftype
                ));
            }
        }

        let layer_upper = e.common.layer.to_ascii_uppercase();
        if layer_upper != "0" && layer_upper != "DEFPOINTS" && !known_layers.contains(&layer_upper)
        {
            errors.push(format!(
                "Entity {} (#{}) references undefined layer '{}'",
                e.common.dxftype, e.common.handle, e.common.layer
            ));
        }

        match &e.kind {
            EntityKind::Circle { center, radius } | EntityKind::Arc { center, radius, .. } => {
                if !center.is_finite() || !radius.is_finite() || *radius < 0.0 {
                    errors.push(format!(
                        "Degenerate {} (#{}): invalid center/radius ({radius})",
                        e.common.dxftype, e.common.handle
                    ));
                }
            }
            EntityKind::Line { start, end } => {
                if !start.is_finite() || !end.is_finite() {
                    errors.push(format!(
                        "Degenerate LINE (#{}): non-finite coordinates",
                        e.common.handle
                    ));
                }
            }
            EntityKind::LwPolyline { vertices, .. } => {
                if vertices.is_empty() {
                    errors.push(format!(
                        "Degenerate LWPOLYLINE (#{}): zero vertices",
                        e.common.handle
                    ));
                } else if vertices
                    .iter()
                    .any(|v| !v.x.is_finite() || !v.y.is_finite() || !v.bulge.is_finite())
                {
                    errors.push(format!(
                        "Degenerate LWPOLYLINE (#{}): non-finite vertex",
                        e.common.handle
                    ));
                }
            }
            EntityKind::Insert { block_name, .. } => {
                let bkey = block_name.to_ascii_uppercase();
                if !bkey.is_empty() && !known_blocks.contains(&bkey) {
                    errors.push(format!(
                        "INSERT (#{}) references undefined block '{block_name}'",
                        e.common.handle
                    ));
                }
            }
            _ => {}
        }
    };

    for e in &doc.entities {
        check_entity(e);
    }
    for blk in doc.blocks.values() {
        for e in &blk.entities {
            check_entity(e);
        }
    }

    let error_samples: Vec<String> = errors.iter().take(10).cloned().collect();
    let fix_samples: Vec<String> = fixes.iter().take(10).cloned().collect();

    json!({
        "has_errors": !errors.is_empty(),
        "error_count": errors.len(),
        "fix_count": fixes.len(),
        "error_samples": error_samples,
        "fix_samples": fix_samples,
    })
}

fn sorted_counts_map(counts: HashMap<String, usize>) -> Value {
    let mut pairs: Vec<(String, usize)> = counts.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut map = Map::new();
    for (k, v) in pairs {
        map.insert(k, json!(v));
    }
    Value::Object(map)
}

fn round3(v: f64) -> f64 {
    let scaled = v * 1000.0;
    if scaled.is_finite() {
        scaled.round() / 1000.0
    } else {
        v
    }
}

/// Produce the complete `drawing_summary` JSON response matching `drawings.py`.
pub fn summary(
    path: &str,
    include_layouts: bool,
    include_layers_detail: bool,
    include_audit: bool,
    compute_extents: bool,
) -> Value {
    let p = Path::new(path);
    let doc = match load_cached(p) {
        Ok(d) => d,
        Err(e) => return e.to_error_json(),
    };

    let msp = doc.modelspace_entities();
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut proxy_count: usize = 0;

    for e in &msp {
        *counts.entry(e.common.dxftype.clone()).or_insert(0) += 1;
        if e.common.dxftype == "ACAD_PROXY_ENTITY" {
            proxy_count += 1;
        }
    }

    let mut layer_names: Vec<String> = doc.layers.keys().cloned().collect();
    layer_names.sort();

    let mut blocks: Vec<String> = Vec::new();
    let mut xrefs: Vec<Value> = Vec::new();
    let mut block_list: Vec<_> = doc.blocks.values().collect();
    block_list.sort_by(|a, b| a.name.cmp(&b.name));
    for b in block_list {
        if b.name.starts_with('*') {
            continue;
        }
        if b.is_xref() {
            xrefs.push(json!({
                "name": b.name,
                "path": b.xref_path,
                "is_overlay": b.is_overlay(),
            }));
        } else {
            blocks.push(b.name.clone());
        }
    }

    let total_entities: usize = counts.values().sum();

    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("file".into(), json!(path));
    out.insert("dxfversion".into(), json!(doc.header.acadver));
    out.insert("units".into(), json!(doc.header.insunits));
    out.insert("units_name".into(), json!(unit_name(doc.header.insunits)));
    out.insert("layers".into(), json!(layer_names));
    out.insert("entity_counts".into(), sorted_counts_map(counts));
    out.insert("total_entities".into(), json!(total_entities));
    out.insert("blocks".into(), json!(blocks));
    out.insert("xrefs".into(), json!(xrefs));

    if include_layers_detail {
        let mut sorted_layers: Vec<_> = doc.layers.values().collect();
        sorted_layers.sort_by(|a, b| a.name.cmp(&b.name));
        let details: Vec<Value> = sorted_layers
            .into_iter()
            .map(|l| {
                json!({
                    "name": l.name,
                    "color": l.color_u64(),
                    "linetype": l.linetype,
                    "lineweight_mm": l.lineweight_mm(),
                    "on": l.is_on(),
                    "frozen": l.is_frozen(),
                    "locked": l.is_locked(),
                    "plot": l.plot,
                })
            })
            .collect();
        out.insert("layers_detail".into(), json!(details));
    }

    if include_layouts {
        let mut layouts_info = Vec::new();
        for (lname, _, _, paper_size) in doc.resolved_layouts() {
            if lname.eq_ignore_ascii_case("Model") {
                continue;
            }
            let ents = doc
                .layout_entities(&lname)
                .map(|(_, v)| v)
                .unwrap_or_default();
            let mut l_counts: HashMap<String, usize> = HashMap::new();
            let mut vp_count: usize = 0;
            for e in ents {
                *l_counts.entry(e.common.dxftype.clone()).or_insert(0) += 1;
                if matches!(&e.kind, EntityKind::Viewport(vp) if vp.id!=1) {
                    vp_count += 1;
                }
                if e.common.dxftype == "ACAD_PROXY_ENTITY" {
                    proxy_count += 1;
                }
            }
            let ent_count: usize = l_counts.values().sum();
            layouts_info.push(json!({
                "name": lname,
                "entity_count": ent_count,
                "viewport_count": vp_count,
                "entity_counts": sorted_counts_map(l_counts),
                "paper_size": paper_size,
            }));
        }
        out.insert("layouts".into(), json!(layouts_info));
    }

    out.insert("proxy_entity_count".into(), json!(proxy_count));
    if proxy_count > 0 {
        out.insert(
            "proxy_warning".into(),
            json!(format!(
                "Found {proxy_count} ACAD_PROXY_ENTITY objects (e.g. Tianzheng/custom objects). \
                 DXF parser cannot explode or read their semantic geometry; inspect via AutoCAD."
            )),
        );
    }

    if compute_extents {
        let (bbox, warnings) = compute_entities_extents_checked(&doc, &msp);
        if !warnings.is_empty() {
            out.insert("incomplete".into(), json!(true));
            out.insert("warnings".into(), json!(warnings));
        }
        if bbox.has_data
            && bbox.min_x.is_finite()
            && bbox.min_y.is_finite()
            && bbox.max_x.is_finite()
            && bbox.max_y.is_finite()
        {
            let min_x = round3(bbox.min_x);
            let min_y = round3(bbox.min_y);
            let max_x = round3(bbox.max_x);
            let max_y = round3(bbox.max_y);
            let size_x = max_x - min_x;
            let size_y = max_y - min_y;
            if min_x.is_finite()
                && min_y.is_finite()
                && max_x.is_finite()
                && max_y.is_finite()
                && size_x.is_finite()
                && size_y.is_finite()
            {
                out.insert(
                    "extents".into(),
                    json!({
                        "min": [min_x, min_y],
                        "max": [max_x, max_y],
                        "size": [round3(size_x), round3(size_y)],
                    }),
                );
            } else {
                out.insert("incomplete".into(), json!(true));
                let mut warns = out
                    .get("warnings")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                warns.push(json!("ModelSpace coordinate span overflows finite bounds"));
                out.insert("warnings".into(), Value::Array(warns));
                out.insert("extents".into(), Value::Null);
            }
        } else {
            out.insert("extents".into(), Value::Null);
        }
    } else {
        out.insert("extents".into(), Value::Null);
    }

    if include_audit {
        out.insert("audit".into(), audit_document(&doc));
    }

    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_distinct_version(p: &Path, data: &[u8]) {
        #[cfg(windows)]
        {
            // NTFS LastWriteTime updates on the system clock tick (~1-15.6 ms), so
            // back-to-back same-size writes within microseconds can share an identical
            // timestamp. Advance across a tick so same-size concurrent edits are observable.
            let prev = fs::metadata(p).and_then(|m| m.modified()).ok();
            for _ in 0..20 {
                fs::write(p, data).unwrap();
                if prev.is_none() || fs::metadata(p).and_then(|m| m.modified()).ok() != prev {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        fs::write(p, data).unwrap();
    }

    #[test]
    fn post_read_verification_retries_once_and_errors_on_persistent_mutation() {
        let td = TempDir::new().unwrap();
        let path = td.path().join("mutating.dxf");
        fs::write(&path, b"first-version-12345").unwrap();

        // Single mid-read mutation: attempt 0 sees mismatch, attempt 1 reads updated snapshot cleanly
        let (key, bytes) = read_verified_bytes_with_hook(&path, |p, attempt| {
            if attempt == 0 {
                write_distinct_version(p, b"second-version-9999");
            }
        })
        .expect("single mid-read mutation should recover on retry");
        assert_eq!(bytes, b"second-version-9999");
        assert_eq!(key.size, 19);

        // Persistent mid-read mutation on both attempts: must error, never accept torn snapshot
        let err = read_verified_bytes_with_hook(&path, |p, attempt| {
            let payload = format!("changing-attempt-{attempt}-xx");
            write_distinct_version(p, payload.as_bytes());
        })
        .expect_err("persistent mid-read mutation must return error");
        assert!(err.message.contains("changed concurrently during read"));
    }
}
