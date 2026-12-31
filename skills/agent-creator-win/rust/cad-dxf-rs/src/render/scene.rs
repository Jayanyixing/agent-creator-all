//! Converts a DXF layout into flat, color-resolved 2D vector primitives ready for PNG or SVG output,
//! including full PaperSpace active `VIEWPORT` orthographic projection, per-viewport frozen layers,
//! and strict viewport clipping regions.

use std::collections::HashSet;

use crate::dxf::colors::{aci_to_rgb, paper_color, true_color_to_rgb};
use crate::dxf::expansion::{Expansion, Grid, PREVIEW_WORK};
use crate::dxf::geom::{
    clean_mtext, decode_dxf_text, hatch_parameter, tessellate_arc, tessellate_bulge_segment,
    tessellate_circle, tessellate_ellipse, tessellate_spline, Point2, Point3, Transform2D,
};
use crate::dxf::model::{
    DxfDocument, Entity, EntityKind, HatchBoundary, HatchEdge, Layer, MeshTopology, ViewportData,
};
use crate::dxf::summary::BBox2D;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextHAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextVAlign {
    Baseline,
    Bottom,
    Middle,
    Top,
}

#[derive(Debug, Clone, Copy)]
pub struct ClipRect {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl ClipRect {
    fn overlaps_bounds(&self, min_x: f64, min_y: f64, max_x: f64, max_y: f64, margin: f64) -> bool {
        max_x >= self.min_x - margin
            && min_x <= self.max_x + margin
            && max_y >= self.min_y - margin
            && min_y <= self.max_y + margin
    }

    // Overflow-safe sequential half-plane clipping in f64 before either backend
    // converts to pixel coordinates. Avoids (q - p) overflow on +/-1e308 inputs.
    fn trim_segment(self, p: Point2, q: Point2) -> Option<[Point2; 2]> {
        if !p.is_finite() || !q.is_finite() {
            return None;
        }
        let mut a = p;
        let mut b = q;
        let clip_pair = |a: &mut Point2,
                         b: &mut Point2,
                         inside: fn(Point2, ClipRect) -> bool,
                         intersect: fn(Point2, Point2, ClipRect) -> Point2|
         -> bool {
            let a_in = inside(*a, self);
            let b_in = inside(*b, self);
            if !a_in && !b_in {
                return false;
            }
            if a_in != b_in {
                let hit = intersect(*a, *b, self);
                if !hit.is_finite() {
                    return false;
                }
                if !a_in {
                    *a = hit;
                } else {
                    *b = hit;
                }
            }
            true
        };
        if !clip_pair(
            &mut a,
            &mut b,
            |pt, r| pt.x >= r.min_x,
            |u, v, r| intersect_vertical(u, v, r.min_x),
        ) {
            return None;
        }
        if !clip_pair(
            &mut a,
            &mut b,
            |pt, r| pt.x <= r.max_x,
            |u, v, r| intersect_vertical(u, v, r.max_x),
        ) {
            return None;
        }
        if !clip_pair(
            &mut a,
            &mut b,
            |pt, r| pt.y >= r.min_y,
            |u, v, r| intersect_horizontal(u, v, r.min_y),
        ) {
            return None;
        }
        if !clip_pair(
            &mut a,
            &mut b,
            |pt, r| pt.y <= r.max_y,
            |u, v, r| intersect_horizontal(u, v, r.max_y),
        ) {
            return None;
        }
        (a.is_finite() && b.is_finite()).then_some([a, b])
    }

    fn overlaps_points(&self, pts: &[Point2], margin: f64) -> bool {
        if pts.is_empty() {
            return false;
        }
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in pts {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        self.overlaps_bounds(min_x, min_y, max_x, max_y, margin)
    }
}

#[derive(Debug, Clone)]
pub struct PolylinePrim {
    pub points: Vec<Point2>,
    pub closed: bool,
    pub color: [u8; 3],
    pub lineweight_mm: f32,
}

#[derive(Debug, Clone)]
pub struct PolygonPrim {
    pub loops: Vec<Vec<Point2>>,
    pub color: [u8; 3],
    pub alpha: u8,
}

#[derive(Debug, Clone)]
pub struct PointPrim {
    pub pos: Point2,
    pub color: [u8; 3],
}

#[derive(Debug, Clone)]
pub struct TextPrim {
    pub lines: Vec<String>,
    pub pos: Point2,
    pub height: f64,
    pub rotation_rad: f64,
    pub width_factor: f64,
    /// Signed projected baseline length for a two-point FIT or ALIGNED label.
    pub fitted_width: Option<f64>,
    pub halign: TextHAlign,
    pub valign: TextVAlign,
    pub color: [u8; 3],
}

#[derive(Debug, Clone)]
pub struct ViewportLayer {
    pub id_label: String,
    pub clip_rect: ClipRect,
    pub polylines: Vec<PolylinePrim>,
    pub polygons: Vec<PolygonPrim>,
    pub points: Vec<PointPrim>,
    pub texts: Vec<TextPrim>,
}

#[derive(Debug, Clone)]
pub struct Scene {
    pub layout_name: String,
    pub polylines: Vec<PolylinePrim>,
    pub polygons: Vec<PolygonPrim>,
    pub points: Vec<PointPrim>,
    pub texts: Vec<TextPrim>,
    pub viewports: Vec<ViewportLayer>,
    pub bbox: BBox2D,
    pub incomplete: bool,
    pub warnings: Vec<String>,
}

const MAX_SCENE_POLYLINES: usize = 100_000;
const MAX_SCENE_POLYGONS: usize = 6_000;
const MAX_SCENE_POINTS: usize = 100_000;
const MAX_SCENE_TEXTS: usize = 6_000;
const MAX_SCENE_VERTICES: usize = 1_500_000;

#[derive(Default)]
struct SceneBudget {
    polylines: usize,
    polygons: usize,
    points: usize,
    texts: usize,
    vertices: usize,
    capped: bool,
}

struct PrimTarget<'a> {
    polylines: &'a mut Vec<PolylinePrim>,
    polygons: &'a mut Vec<PolygonPrim>,
    points: &'a mut Vec<PointPrim>,
    texts: &'a mut Vec<TextPrim>,
    bbox: Option<&'a mut BBox2D>,
    clip_cull: Option<ClipRect>,
    budget: &'a mut SceneBudget,
}

/// Midpoint-parameterized linear interpolation along segment `a..b` at `axis == bound`.
/// Uses `M = 0.5*a + 0.5*b`, `H = 0.5*b - 0.5*a`, `s = (bound - M_axis) / H_axis` in `[-1, 1]`
/// so extreme finite coordinates (e.g. `+/-1e308`) never overflow `(b - a)` or emit `NaN`.
fn interp_at_bound(a_axis: f64, b_axis: f64, a_other: f64, b_other: f64, bound: f64) -> f64 {
    let m_axis = 0.5 * a_axis + 0.5 * b_axis;
    let h_axis = 0.5 * b_axis - 0.5 * a_axis;
    let m_other = 0.5 * a_other + 0.5 * b_other;
    let h_other = 0.5 * b_other - 0.5 * a_other;
    if h_axis == 0.0 {
        return m_other;
    }
    let num = bound - m_axis;
    let s = if num.is_finite() {
        num / h_axis
    } else {
        (0.5 * bound - 0.5 * m_axis) / (0.5 * h_axis)
    };
    let s = if s.is_finite() {
        s.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let lo = a_other.min(b_other);
    let hi = a_other.max(b_other);
    let val = h_other.mul_add(s, m_other);
    if val.is_finite() {
        val.clamp(lo, hi)
    } else {
        m_other.clamp(lo, hi)
    }
}

fn intersect_vertical(a: Point2, b: Point2, bound_x: f64) -> Point2 {
    Point2::new(bound_x, interp_at_bound(a.x, b.x, a.y, b.y, bound_x))
}

fn intersect_horizontal(a: Point2, b: Point2, bound_y: f64) -> Point2 {
    Point2::new(interp_at_bound(a.y, b.y, a.x, b.x, bound_y), bound_y)
}

fn clip_polygon_half_plane(
    pts: &[Point2],
    inside: impl Fn(Point2) -> bool,
    intersect: impl Fn(Point2, Point2) -> Point2,
) -> Vec<Point2> {
    if pts.len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(pts.len() + 4);
    let mut prev = *pts.last().unwrap();
    let mut prev_in = inside(prev);
    for &cur in pts {
        let cur_in = inside(cur);
        if cur_in != prev_in {
            let hit = intersect(prev, cur);
            if hit.is_finite() {
                out.push(hit);
            }
        }
        if cur_in && cur.is_finite() {
            out.push(cur);
        }
        prev = cur;
        prev_in = cur_in;
    }
    out
}

fn clip_polygon_to_rect(pts: &[Point2], rect: &ClipRect) -> Vec<Point2> {
    let p = clip_polygon_half_plane(
        pts,
        |p| p.x >= rect.min_x,
        |a, b| intersect_vertical(a, b, rect.min_x),
    );
    let p = clip_polygon_half_plane(
        &p,
        |p| p.x <= rect.max_x,
        |a, b| intersect_vertical(a, b, rect.max_x),
    );
    let p = clip_polygon_half_plane(
        &p,
        |p| p.y >= rect.min_y,
        |a, b| intersect_horizontal(a, b, rect.min_y),
    );
    clip_polygon_half_plane(
        &p,
        |p| p.y <= rect.max_y,
        |a, b| intersect_horizontal(a, b, rect.max_y),
    )
}

fn safe_outer_clip(clip: ClipRect) -> ClipRect {
    let span = (clip.max_x - clip.min_x).max(clip.max_y - clip.min_y);
    if !span.is_finite() {
        return clip;
    }
    let pad = (span * 0.05).max(1e-6);
    let min_x = clip.min_x - pad;
    let max_x = clip.max_x + pad;
    let min_y = clip.min_y - pad;
    let max_y = clip.max_y + pad;
    if min_x.is_finite()
        && max_x.is_finite()
        && min_y.is_finite()
        && max_y.is_finite()
        && (max_x - min_x).is_finite()
        && (max_y - min_y).is_finite()
    {
        ClipRect {
            min_x,
            max_x,
            min_y,
            max_y,
        }
    } else {
        clip
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_polyline_with_prescale<F>(
    raw_len: usize,
    closed: bool,
    mapped: Vec<Point2>,
    all_raw_finite: bool,
    mag: f64,
    color: [u8; 3],
    lw_mm: f32,
    target: &mut PrimTarget<'_>,
    ent: &Entity,
    expansion: &mut Expansion,
    mut map_scaled: F,
) where
    F: FnMut(f64, usize) -> Point2,
{
    if raw_len < 2 {
        return;
    }
    if mapped.len() == raw_len && mapped.iter().all(|p| p.is_finite()) {
        target.push_polyline(PolylinePrim {
            points: mapped,
            closed,
            color,
            lineweight_mm: lw_mm,
        });
        return;
    }
    if all_raw_finite {
        if let Some(clip) = target.clip_cull {
            let inv = 1.0 / (mag.max(1.0) * 4.0);
            if inv.is_finite() && inv > 0.0 {
                let mut spts = Vec::with_capacity(raw_len);
                let mut ok = true;
                for idx in 0..raw_len {
                    let p = map_scaled(inv, idx);
                    if !p.is_finite() {
                        ok = false;
                        break;
                    }
                    spts.push(p);
                }
                if ok && spts.len() >= 2 {
                    let outer = safe_outer_clip(clip);
                    let s_outer = ClipRect {
                        min_x: outer.min_x * inv,
                        max_x: outer.max_x * inv,
                        min_y: outer.min_y * inv,
                        max_y: outer.max_y * inv,
                    };
                    let inv_back = 1.0 / inv;
                    let n = spts.len();
                    let mut unscale_ok = true;
                    for i in 0..(n - 1 + usize::from(closed)) {
                        if let Some([c0, c1]) = s_outer.trim_segment(spts[i], spts[(i + 1) % n]) {
                            let q0 = Point2::new(c0.x * inv_back, c0.y * inv_back);
                            let q1 = Point2::new(c1.x * inv_back, c1.y * inv_back);
                            if q0.is_finite() && q1.is_finite() {
                                target.push_polyline(PolylinePrim {
                                    points: vec![q0, q1],
                                    closed: false,
                                    color,
                                    lineweight_mm: lw_mm,
                                });
                            } else {
                                unscale_ok = false;
                            }
                        }
                    }
                    if !unscale_ok {
                        expansion.partial(ent, "coordinates overflowed f64 projection");
                    }
                    return;
                }
            }
        }
        expansion.partial(ent, "coordinates overflowed f64 projection");
        return;
    }
    let finite: Vec<Point2> = mapped.into_iter().filter(|p| p.is_finite()).collect();
    if finite.len() >= 2 {
        target.push_polyline(PolylinePrim {
            points: finite,
            closed,
            color,
            lineweight_mm: lw_mm,
        });
    }
}

fn prescale_and_clip_polygon<F>(
    raw_len: usize,
    clip: ClipRect,
    mag: f64,
    mut map_scaled: F,
) -> Result<Option<Vec<Point2>>, ()>
where
    F: FnMut(f64, usize) -> Point2,
{
    let inv = 1.0 / (mag.max(1.0) * 4.0);
    if !inv.is_finite() || inv <= 0.0 {
        return Err(());
    }
    let mut spts = Vec::with_capacity(raw_len);
    for idx in 0..raw_len {
        let p = map_scaled(inv, idx);
        if !p.is_finite() {
            return Err(());
        }
        spts.push(p);
    }
    let outer = safe_outer_clip(clip);
    let s_outer = ClipRect {
        min_x: outer.min_x * inv,
        max_x: outer.max_x * inv,
        min_y: outer.min_y * inv,
        max_y: outer.max_y * inv,
    };
    let clipped = clip_polygon_to_rect(&spts, &s_outer);
    if clipped.len() < 3 {
        return Ok(None);
    }
    let inv_back = 1.0 / inv;
    let mut unscaled = Vec::with_capacity(clipped.len());
    for p in clipped {
        let q = Point2::new(p.x * inv_back, p.y * inv_back);
        if !q.is_finite() {
            return Err(());
        }
        unscaled.push(q);
    }
    if unscaled.len() >= 3 {
        Ok(Some(unscaled))
    } else {
        Ok(None)
    }
}

impl PrimTarget<'_> {
    fn push_polyline(&mut self, mut pl: PolylinePrim) {
        if pl.points.len() < 2 {
            return;
        }
        if !pl.points.iter().all(|p| p.is_finite()) {
            pl.points.retain(|p| p.is_finite());
            if pl.points.len() < 2 {
                return;
            }
        }
        if let Some(clip) = self.clip_cull {
            if !clip.overlaps_points(&pl.points, 0.5) {
                return;
            }
            let outer = safe_outer_clip(clip);
            if pl
                .points
                .iter()
                .any(|p| !outer.overlaps_bounds(p.x, p.y, p.x, p.y, 0.0))
            {
                let n = pl.points.len();
                for i in 0..(n - 1 + usize::from(pl.closed)) {
                    if let Some(seg) = outer.trim_segment(pl.points[i], pl.points[(i + 1) % n]) {
                        if self.budget.polylines >= MAX_SCENE_POLYLINES
                            || self.budget.vertices.saturating_add(2) > MAX_SCENE_VERTICES
                        {
                            self.budget.capped = true;
                            return;
                        }
                        self.budget.polylines += 1;
                        self.budget.vertices += 2;
                        self.polylines.push(PolylinePrim {
                            points: seg.to_vec(),
                            closed: false,
                            color: pl.color,
                            lineweight_mm: pl.lineweight_mm,
                        });
                    }
                }
                return;
            }
        }
        if self.budget.polylines >= MAX_SCENE_POLYLINES
            || self.budget.vertices.saturating_add(pl.points.len()) > MAX_SCENE_VERTICES
        {
            self.budget.capped = true;
            return;
        }
        if let Some(ref mut bb) = self.bbox {
            bb.expand_iter(pl.points.iter().copied());
        }
        self.budget.polylines += 1;
        self.budget.vertices += pl.points.len();
        self.polylines.push(pl);
    }

    fn push_polygon(&mut self, mut poly: PolygonPrim) {
        poly.loops
            .retain(|lp| lp.len() >= 3 && lp.iter().all(|p| p.is_finite()));
        if poly.loops.is_empty() {
            return;
        }
        if let Some(clip) = self.clip_cull {
            let any_hit = poly.loops.iter().any(|lp| clip.overlaps_points(lp, 0.5));
            if !any_hit {
                return;
            }
            let outer = safe_outer_clip(clip);
            let needs_clip = poly.loops.iter().any(|lp| {
                lp.iter()
                    .any(|p| !outer.overlaps_bounds(p.x, p.y, p.x, p.y, 0.0))
            });
            if needs_clip {
                poly.loops = poly
                    .loops
                    .into_iter()
                    .map(|lp| clip_polygon_to_rect(&lp, &outer))
                    .filter(|lp| lp.len() >= 3)
                    .collect();
                if poly.loops.is_empty() {
                    return;
                }
            }
        }
        let vcount: usize = poly.loops.iter().map(Vec::len).sum();
        if self.budget.polygons >= MAX_SCENE_POLYGONS
            || self.budget.vertices.saturating_add(vcount) > MAX_SCENE_VERTICES
        {
            self.budget.capped = true;
            return;
        }
        if let Some(ref mut bb) = self.bbox {
            for lp in &poly.loops {
                bb.expand_iter(lp.iter().copied());
            }
        }
        self.budget.polygons += 1;
        self.budget.vertices += vcount;
        self.polygons.push(poly);
    }

    fn push_point(&mut self, pt: PointPrim) {
        if !pt.pos.is_finite() {
            return;
        }
        if let Some(clip) = self.clip_cull {
            let outer = safe_outer_clip(clip);
            if !outer.overlaps_bounds(pt.pos.x, pt.pos.y, pt.pos.x, pt.pos.y, 0.0) {
                return;
            }
        }
        if self.budget.points >= MAX_SCENE_POINTS {
            self.budget.capped = true;
            return;
        }
        if let Some(ref mut bb) = self.bbox {
            bb.expand(pt.pos);
        }
        self.budget.points += 1;
        self.points.push(pt);
    }

    /// Returns `false` if non-finite / overflowed text geometry was dropped.
    fn push_text(&mut self, txt: TextPrim) -> bool {
        let line_step = txt.height * 1.35;
        let block_span = line_step * txt.lines.len().max(1) as f64;
        if !txt.pos.is_finite()
            || !txt.height.is_finite()
            || txt.height <= 0.0
            || !line_step.is_finite()
            || !block_span.is_finite()
            || !txt.rotation_rad.is_finite()
            || !txt.width_factor.is_finite()
            || txt.fitted_width.is_some_and(|w| !w.is_finite())
        {
            return false;
        }
        let corners = text_bbox_corners(&txt);
        if !corners.iter().all(|c| c.is_finite()) {
            return false;
        }
        if let Some(clip) = self.clip_cull {
            if !(txt.pos.x - clip.min_x).is_finite() || !(clip.max_y - txt.pos.y).is_finite() {
                return false;
            }
            let margin = txt.height.abs().max(2.0);
            if !clip.overlaps_points(&corners, margin) {
                return true;
            }
        }
        if self.budget.texts >= MAX_SCENE_TEXTS {
            self.budget.capped = true;
            return true;
        }
        if let Some(ref mut bb) = self.bbox {
            bb.expand_iter(corners);
        }
        self.budget.texts += 1;
        self.texts.push(txt);
        true
    }
}

#[derive(Debug, Clone)]
struct InheritedProps {
    block_layer: String,
    block_rgb: [u8; 3],
    block_lw_mm: f32,
}

impl Default for InheritedProps {
    fn default() -> Self {
        Self {
            block_layer: "0".to_string(),
            block_rgb: [0, 0, 0],
            block_lw_mm: 0.18,
        }
    }
}

fn sanitize_svg_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        }
    }
    if out.is_empty() {
        "anon".to_string()
    } else {
        out
    }
}

/// Compute exact PaperSpace orthographic projection `(Transform2D, z_vec)` for a `VIEWPORT`.
/// Matches AutoCAD WCS->DCS->PaperSpace projection and `ezdxf.Viewport.get_transformation_matrix()`.
pub fn compute_viewport_projection(vp: &ViewportData) -> Result<(Transform2D, Point2), String> {
    if !vp.width.is_finite() || !vp.height.is_finite() || vp.width <= 0.0 || vp.height <= 0.0 {
        return Err(format!(
            "invalid viewport PaperSpace dimensions ({} x {})",
            vp.width, vp.height
        ));
    }
    if (vp.flags & 0x1) != 0 {
        return Err(
            "perspective mode (group 90 bit 0x1) is not supported in 2D orthographic preview"
                .to_string(),
        );
    }
    if !vp.view_height.is_finite() || vp.view_height <= 1e-12 {
        return Err(format!("invalid view_height ({})", vp.view_height));
    }
    let dx = vp.view_direction.x;
    let dy = vp.view_direction.y;
    let dz = vp.view_direction.z;
    let dm = dx.abs().max(dy.abs()).max(dz.abs());
    if !dm.is_finite() || dm == 0.0 {
        return Err("degenerate zero view_direction vector".to_string());
    }
    let sx = dx / dm;
    let sy = dy / dm;
    let sz = dz / dm;
    let dlen = (sx * sx + sy * sy + sz * sz).sqrt();
    if !dlen.is_finite() || dlen < 1e-12 {
        return Err("degenerate zero view_direction vector".to_string());
    }
    let z_axis = [sx / dlen, sy / dlen, sz / dlen];

    let (x0, y0) =
        if (z_axis[2] - 1.0).abs() < 1e-9 && z_axis[0].abs() < 1e-9 && z_axis[1].abs() < 1e-9 {
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
        } else if (z_axis[2] + 1.0).abs() < 1e-9 && z_axis[0].abs() < 1e-9 && z_axis[1].abs() < 1e-9
        {
            ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
        } else {
            let cx = -z_axis[1];
            let cy = z_axis[0];
            let clen = cx.hypot(cy);
            let x0 = if clen < 1e-12 {
                [1.0, 0.0, 0.0]
            } else {
                [cx / clen, cy / clen, 0.0]
            };
            let y0 = [
                z_axis[1] * x0[2] - z_axis[2] * x0[1],
                z_axis[2] * x0[0] - z_axis[0] * x0[2],
                z_axis[0] * x0[1] - z_axis[1] * x0[0],
            ];
            (x0, y0)
        };

    let (sin_t, cos_t) = vp.view_twist_deg.to_radians().sin_cos();
    let right = [
        cos_t * x0[0] - sin_t * y0[0],
        cos_t * x0[1] - sin_t * y0[1],
        cos_t * x0[2] - sin_t * y0[2],
    ];
    let up = [
        sin_t * x0[0] + cos_t * y0[0],
        sin_t * x0[1] + cos_t * y0[1],
        sin_t * x0[2] + cos_t * y0[2],
    ];

    let s = vp.height / vp.view_height;
    let dot_t_right =
        vp.view_target.x * right[0] + vp.view_target.y * right[1] + vp.view_target.z * right[2];
    let dot_t_up = vp.view_target.x * up[0] + vp.view_target.y * up[1] + vp.view_target.z * up[2];

    let xform = Transform2D {
        a: s * right[0],
        b: s * right[1],
        c: s * up[0],
        d: s * up[1],
        tx: vp.center.x - s * (vp.view_center.x + dot_t_right),
        ty: vp.center.y - s * (vp.view_center.y + dot_t_up),
    };
    let z_vec = Point2::new(s * right[2], s * up[2]);
    if !s.is_finite()
        || !xform.a.is_finite()
        || !xform.b.is_finite()
        || !xform.c.is_finite()
        || !xform.d.is_finite()
        || !xform.tx.is_finite()
        || !xform.ty.is_finite()
        || !z_vec.is_finite()
    {
        return Err("Viewport projection scale or transform overflowed".to_string());
    }
    Ok((xform, z_vec))
}

fn build_frozen_layer_set(doc: &DxfDocument, vp: &ViewportData) -> HashSet<String> {
    let mut frozen = HashSet::new();
    for entry in &vp.frozen_layers {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Match both direct layer names and soft-pointer layer table handles (331/341)
        let name = doc
            .layers
            .values()
            .find(|l| l.handle.eq_ignore_ascii_case(trimmed))
            .map_or(trimmed, |l| l.name.as_str());
        frozen.insert(name.to_ascii_uppercase());
    }
    frozen
}

/// Build a flattened 2D render scene for the requested layout (ModelSpace or PaperSpace).
pub fn build_scene(doc: &DxfDocument, layout_name: &str, mono: bool) -> Result<Scene, String> {
    let (resolved_name, entities) = doc.layout_entities(layout_name)?;
    let is_model = resolved_name.eq_ignore_ascii_case("Model");

    let mut scene = Scene {
        layout_name: resolved_name,
        polylines: Vec::with_capacity(entities.len()),
        polygons: Vec::new(),
        points: Vec::new(),
        texts: Vec::new(),
        viewports: Vec::new(),
        bbox: BBox2D::default(),
        incomplete: false,
        warnings: Vec::new(),
    };
    let mut expansion = Expansion::new(PREVIEW_WORK);
    let mut budget = SceneBudget::default();
    let inherited = InheritedProps::default();
    let mut ps_viewports: Vec<&Entity> = Vec::new();

    {
        let mut target = PrimTarget {
            polylines: &mut scene.polylines,
            polygons: &mut scene.polygons,
            points: &mut scene.points,
            texts: &mut scene.texts,
            bbox: Some(&mut scene.bbox),
            clip_cull: None,
            budget: &mut budget,
        };
        for ent in entities {
            if !is_model && matches!(ent.kind, EntityKind::Viewport(_)) {
                ps_viewports.push(ent);
                continue;
            }
            emit_entity(
                doc,
                ent,
                Transform2D::IDENTITY,
                Point2::new(0.0, 0.0),
                &inherited,
                mono,
                None,
                &mut expansion,
                &mut target,
            );
        }
    }

    if !ps_viewports.is_empty() {
        // Order viewports by ascending status (matches AutoCAD / ezdxf stacking order)
        ps_viewports.sort_by_key(|e| match &e.kind {
            EntityKind::Viewport(vp) => vp.status,
            _ => 0,
        });

        let msp_entities = doc.modelspace_entities();

        for (vp_idx, ent) in ps_viewports.into_iter().enumerate() {
            let EntityKind::Viewport(vp) = &ent.kind else {
                continue;
            };
            // Viewport ID 1 is the overall PaperSpace view -> never draw frame or project ModelSpace
            if vp.id == 1 {
                continue;
            }

            let (_, vp_layer) = resolve_effective_layer(doc, ent, &inherited);
            if vp_layer.is_some_and(|l| l.is_frozen()) {
                continue;
            }

            let has_valid_box = vp.width.is_finite()
                && vp.height.is_finite()
                && vp.width > 0.0
                && vp.height > 0.0
                && vp.center.is_finite();

            let is_active = vp.id >= 2 && vp.status > 0 && (vp.flags & 0x20000) == 0;

            let clip_rect = if has_valid_box {
                let hw = 0.5 * vp.width;
                let hh = 0.5 * vp.height;
                let rect = ClipRect {
                    min_x: vp.center.x - hw,
                    min_y: vp.center.y - hh,
                    max_x: vp.center.x + hw,
                    max_y: vp.center.y + hh,
                };
                if !rect.min_x.is_finite()
                    || !rect.min_y.is_finite()
                    || !rect.max_x.is_finite()
                    || !rect.max_y.is_finite()
                {
                    scene.incomplete = true;
                    scene.warnings.push(format!(
                        "VIEWPORT (id={}): PaperSpace bounds overflowed f64, skipped.",
                        vp.id
                    ));
                    continue;
                }
                let corners = vec![
                    Point2::new(rect.min_x, rect.min_y),
                    Point2::new(rect.max_x, rect.min_y),
                    Point2::new(rect.max_x, rect.max_y),
                    Point2::new(rect.min_x, rect.max_y),
                ];

                // Draw viewport border frame if viewport entity & its layer are ON and visible
                let draw_border = !ent.common.invisible && vp_layer.is_none_or(|l| l.is_on());
                if draw_border {
                    let raw_rgb = resolve_raw_rgb(ent, vp_layer, &inherited);
                    let border_color = paper_color(raw_rgb, mono);
                    scene.bbox.expand_iter(corners.iter().copied());
                    scene.polylines.push(PolylinePrim {
                        points: corners,
                        closed: true,
                        color: border_color,
                        lineweight_mm: 0.15,
                    });
                } else if is_active {
                    // Viewport border layer is OFF (common in CAD plotting), still frame active viewport area
                    scene.bbox.expand_iter(corners.iter().copied());
                }
                Some(rect)
            } else {
                None
            };

            if !is_active {
                continue;
            }

            let vp_desc = if ent.common.handle.is_empty() {
                format!("VIEWPORT (id={})", vp.id)
            } else {
                format!("VIEWPORT (#{}, id={})", ent.common.handle, vp.id)
            };

            let (vp_xform, vp_z_vec) = match compute_viewport_projection(vp) {
                Ok(proj) => proj,
                Err(reason) => {
                    scene.incomplete = true;
                    scene.warnings.push(format!(
                        "Active {vp_desc} projection could not be computed: {reason}"
                    ));
                    continue;
                }
            };

            let Some(clip_rect) = clip_rect else {
                scene.incomplete = true;
                scene
                    .warnings
                    .push(format!("Active {vp_desc} has invalid clipping rectangle"));
                continue;
            };

            let has_nonrect_flag = (vp.flags & 0x10000) != 0;
            let has_clip_handle = vp.clip_entity_handle.is_some();
            if has_nonrect_flag || has_clip_handle {
                scene.incomplete = true;
                scene.warnings.push(format!(
                    "Active {vp_desc} uses unsupported non-rectangular clip boundary (flags=0x{:x}, clip_handle={:?}); rectangular clip fallback applied",
                    vp.flags, vp.clip_entity_handle
                ));
            }

            if expansion.is_exhausted()
                || !expansion.take_units(5_000, "active viewport work limit reached")
            {
                scene.incomplete = true;
                scene.warnings.push(
                    "Remaining active viewports omitted: preview work limit reached".to_string(),
                );
                break;
            }

            let frozen_set = build_frozen_layer_set(doc, vp);
            let mut vp_layer_out = ViewportLayer {
                id_label: format!(
                    "vp-{}-{}-{}",
                    vp.id,
                    vp_idx,
                    sanitize_svg_id(&ent.common.handle)
                ),
                clip_rect,
                polylines: Vec::new(),
                polygons: Vec::new(),
                points: Vec::new(),
                texts: Vec::new(),
            };

            {
                let mut vp_target = PrimTarget {
                    polylines: &mut vp_layer_out.polylines,
                    polygons: &mut vp_layer_out.polygons,
                    points: &mut vp_layer_out.points,
                    texts: &mut vp_layer_out.texts,
                    bbox: None, // Never let clipped ModelSpace entities expand PaperSpace sheet bbox
                    clip_cull: Some(clip_rect),
                    budget: &mut budget,
                };
                for msp_ent in &msp_entities {
                    if vp_target.budget.capped || !expansion.take(msp_ent) {
                        scene.incomplete = true;
                        break;
                    }
                    emit_entity(
                        doc,
                        msp_ent,
                        vp_xform,
                        vp_z_vec,
                        &inherited,
                        mono,
                        Some(&frozen_set),
                        &mut expansion,
                        &mut vp_target,
                    );
                }
            }

            if !(vp_layer_out.polylines.is_empty()
                && vp_layer_out.polygons.is_empty()
                && vp_layer_out.points.is_empty()
                && vp_layer_out.texts.is_empty())
            {
                scene.viewports.push(vp_layer_out);
            }
        }
    }

    if budget.capped {
        scene.incomplete = true;
        scene.warnings.push(
            "Preview output primitive or vertex limit reached; remaining geometry omitted"
                .to_string(),
        );
    }
    if !expansion.warnings.is_empty() {
        scene.incomplete = true;
        scene.warnings.extend(expansion.warnings);
    }
    Ok(scene)
}

fn resolve_effective_layer<'a>(
    doc: &'a DxfDocument,
    ent: &'a Entity,
    inherited: &'a InheritedProps,
) -> (&'a str, Option<&'a Layer>) {
    let lname = if ent.common.layer == "0" && inherited.block_layer != "0" {
        inherited.block_layer.as_str()
    } else {
        ent.common.layer.as_str()
    };
    (lname, doc.find_layer(lname))
}

fn resolve_raw_rgb(ent: &Entity, layer: Option<&Layer>, inherited: &InheritedProps) -> [u8; 3] {
    if let Some(tc) = ent.common.true_color {
        return true_color_to_rgb(tc);
    }
    match ent.common.color {
        0 => inherited.block_rgb, // ByBlock
        256 => {
            // ByLayer
            if let Some(l) = layer {
                if let Some(tc) = l.true_color {
                    return true_color_to_rgb(tc);
                }
                aci_to_rgb(l.color_abs())
            } else {
                [0, 0, 0]
            }
        }
        c => aci_to_rgb(c),
    }
}

fn resolve_lineweight_mm(ent: &Entity, layer: Option<&Layer>, inherited: &InheritedProps) -> f32 {
    match ent.common.lineweight {
        Some(lw) if lw >= 0 => (lw as f32 / 100.0).max(0.05),
        Some(-2) => inherited.block_lw_mm, // ByBlock
        _ => {
            if let Some(l) = layer {
                if l.lineweight >= 0 {
                    return (l.lineweight as f32 / 100.0).max(0.05);
                }
            }
            0.18
        }
    }
}

fn apply_pt3(xform: Transform2D, z_vec: Point2, p: Point3) -> Point2 {
    let xy = xform.apply(p.xy());
    Point2::new(xy.x + z_vec.x * p.z, xy.y + z_vec.y * p.z)
}

#[allow(clippy::too_many_arguments)]
fn emit_entity(
    doc: &DxfDocument,
    ent: &Entity,
    xform: Transform2D,
    z_vec: Point2,
    inherited: &InheritedProps,
    mono: bool,
    vp_frozen_layers: Option<&HashSet<String>>,
    expansion: &mut Expansion,
    target: &mut PrimTarget<'_>,
) {
    if ent.common.invisible {
        return;
    }

    let (eff_layer_name, layer) = resolve_effective_layer(doc, ent, inherited);
    if let Some(l) = layer {
        if !l.is_visible() {
            return;
        }
    }
    if let Some(frozen) = vp_frozen_layers {
        if frozen.contains(&eff_layer_name.to_ascii_uppercase()) {
            return;
        }
    }
    // Skip POINTs on Defpoints (invisible dimension defpoints in AutoCAD)
    if eff_layer_name.eq_ignore_ascii_case("Defpoints")
        && matches!(ent.kind, EntityKind::Point { .. })
    {
        return;
    }

    let raw_rgb = resolve_raw_rgb(ent, layer, inherited);
    let color = paper_color(raw_rgb, mono);
    let lw_mm = resolve_lineweight_mm(ent, layer, inherited);
    let ext = ent.common.extrusion;
    let (ocs_tf, ocs_z) = xform.project_ocs(z_vec, ext);

    match &ent.kind {
        EntityKind::Line { start, end } => {
            let p0 = apply_pt3(xform, z_vec, *start);
            let p1 = apply_pt3(xform, z_vec, *end);
            if p0.is_finite() && p1.is_finite() {
                target.push_polyline(PolylinePrim {
                    points: vec![p0, p1],
                    closed: false,
                    color,
                    lineweight_mm: lw_mm,
                });
            } else if start.is_finite() && end.is_finite() {
                // Pre-scale by inverse magnification when viewport scale s > 1 overflows +/-1e308.
                let mut handled = false;
                if let Some(clip) = target.clip_cull {
                    let mag = xform.scale_approx().max(1.0);
                    let inv = 1.0 / (mag * 4.0);
                    if inv.is_finite() && inv > 0.0 {
                        let sxf = Transform2D {
                            a: xform.a * inv,
                            b: xform.b * inv,
                            c: xform.c * inv,
                            d: xform.d * inv,
                            tx: xform.tx * inv,
                            ty: xform.ty * inv,
                        };
                        let sz = Point2::new(z_vec.x * inv, z_vec.y * inv);
                        let sp0 = apply_pt3(sxf, sz, *start);
                        let sp1 = apply_pt3(sxf, sz, *end);
                        if sp0.is_finite() && sp1.is_finite() {
                            let outer = safe_outer_clip(clip);
                            let s_outer = ClipRect {
                                min_x: outer.min_x * inv,
                                max_x: outer.max_x * inv,
                                min_y: outer.min_y * inv,
                                max_y: outer.max_y * inv,
                            };
                            if let Some([c0, c1]) = s_outer.trim_segment(sp0, sp1) {
                                let inv_back = 1.0 / inv;
                                let q0 = Point2::new(c0.x * inv_back, c0.y * inv_back);
                                let q1 = Point2::new(c1.x * inv_back, c1.y * inv_back);
                                if q0.is_finite() && q1.is_finite() {
                                    target.push_polyline(PolylinePrim {
                                        points: vec![q0, q1],
                                        closed: false,
                                        color,
                                        lineweight_mm: lw_mm,
                                    });
                                    handled = true;
                                }
                            } else {
                                handled = true;
                            }
                        }
                    }
                }
                if !handled {
                    expansion.partial(ent, "coordinates overflowed f64 projection");
                }
            }
        }
        EntityKind::Point { location } => {
            let p = apply_pt3(xform, z_vec, *location);
            if p.is_finite() {
                target.push_point(PointPrim { pos: p, color });
            } else if location.is_finite() {
                expansion.partial(ent, "coordinates overflowed f64 projection");
            }
        }
        EntityKind::Circle { center, radius } => {
            if *radius > 0.0 && radius.is_finite() {
                let plane = ocs_tf.at_height(ocs_z, center.z);
                let raw = tessellate_circle(center.xy(), *radius, 48);
                let all_raw_finite = raw.iter().all(|p| p.is_finite()) && center.is_finite();
                let mapped: Vec<Point2> = raw.iter().map(|&p| plane.apply(p)).collect();
                if all_raw_finite && !raw.is_empty() {
                    emit_polyline_with_prescale(
                        raw.len(),
                        true,
                        mapped,
                        true,
                        plane.scale_approx(),
                        color,
                        lw_mm,
                        target,
                        ent,
                        expansion,
                        |inv, idx| {
                            let sp = Transform2D {
                                a: plane.a * inv,
                                b: plane.b * inv,
                                c: plane.c * inv,
                                d: plane.d * inv,
                                tx: plane.tx * inv,
                                ty: plane.ty * inv,
                            };
                            sp.apply(raw[idx])
                        },
                    );
                } else if center.is_finite() {
                    // center + radius overflowed f64 during tessellation; scale in OCS first.
                    let inv = 0.25;
                    let sraw = tessellate_circle(
                        Point2::new(center.x * inv, center.y * inv),
                        radius * inv,
                        48,
                    );
                    if !sraw.is_empty() && sraw.iter().all(|p| p.is_finite()) {
                        let s_plane = Transform2D {
                            a: plane.a * (1.0 / inv),
                            b: plane.b * (1.0 / inv),
                            c: plane.c * (1.0 / inv),
                            d: plane.d * (1.0 / inv),
                            tx: plane.tx,
                            ty: plane.ty,
                        };
                        emit_polyline_with_prescale(
                            sraw.len(),
                            true,
                            vec![Point2::new(f64::INFINITY, f64::INFINITY)],
                            true,
                            s_plane.scale_approx(),
                            color,
                            lw_mm,
                            target,
                            ent,
                            expansion,
                            |inv2, idx| {
                                let sp = Transform2D {
                                    a: s_plane.a * inv2,
                                    b: s_plane.b * inv2,
                                    c: s_plane.c * inv2,
                                    d: s_plane.d * inv2,
                                    tx: s_plane.tx * inv2,
                                    ty: s_plane.ty * inv2,
                                };
                                sp.apply(sraw[idx])
                            },
                        );
                    } else {
                        expansion.partial(ent, "circle coordinates overflowed f64 projection");
                    }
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
                let plane = ocs_tf.at_height(ocs_z, center.z);
                let raw = tessellate_arc(center.xy(), *radius, *start_deg, *end_deg, true);
                let all_raw_finite = raw.iter().all(|p| p.is_finite()) && center.is_finite();
                let mapped: Vec<Point2> = raw.iter().map(|&p| plane.apply(p)).collect();
                if all_raw_finite && !raw.is_empty() {
                    emit_polyline_with_prescale(
                        raw.len(),
                        false,
                        mapped,
                        true,
                        plane.scale_approx(),
                        color,
                        lw_mm,
                        target,
                        ent,
                        expansion,
                        |inv, idx| {
                            let sp = Transform2D {
                                a: plane.a * inv,
                                b: plane.b * inv,
                                c: plane.c * inv,
                                d: plane.d * inv,
                                tx: plane.tx * inv,
                                ty: plane.ty * inv,
                            };
                            sp.apply(raw[idx])
                        },
                    );
                } else if center.is_finite() {
                    let inv = 0.25;
                    let sraw = tessellate_arc(
                        Point2::new(center.x * inv, center.y * inv),
                        radius * inv,
                        *start_deg,
                        *end_deg,
                        true,
                    );
                    if !sraw.is_empty() && sraw.iter().all(|p| p.is_finite()) {
                        let s_plane = Transform2D {
                            a: plane.a * (1.0 / inv),
                            b: plane.b * (1.0 / inv),
                            c: plane.c * (1.0 / inv),
                            d: plane.d * (1.0 / inv),
                            tx: plane.tx,
                            ty: plane.ty,
                        };
                        emit_polyline_with_prescale(
                            sraw.len(),
                            false,
                            vec![Point2::new(f64::INFINITY, f64::INFINITY)],
                            true,
                            s_plane.scale_approx(),
                            color,
                            lw_mm,
                            target,
                            ent,
                            expansion,
                            |inv2, idx| {
                                let sp = Transform2D {
                                    a: s_plane.a * inv2,
                                    b: s_plane.b * inv2,
                                    c: s_plane.c * inv2,
                                    d: s_plane.d * inv2,
                                    tx: s_plane.tx * inv2,
                                    ty: s_plane.ty * inv2,
                                };
                                sp.apply(sraw[idx])
                            },
                        );
                    } else {
                        expansion.partial(ent, "arc coordinates overflowed f64 projection");
                    }
                }
            }
        }
        EntityKind::LwPolyline {
            vertices,
            closed,
            elevation,
        } => {
            if vertices.len() < 2 {
                return;
            }
            let n = vertices.len();
            let seg_count = if *closed { n } else { n - 1 };
            let mut local = Vec::with_capacity(n * 2);
            local.push(Point2::new(vertices[0].x, vertices[0].y));
            let mut bulge_overflow = false;
            for i in 0..seg_count {
                let v1 = vertices[i];
                let v2 = vertices[(i + 1) % n];
                bulge_overflow |= tessellate_bulge_segment(
                    Point2::new(v1.x, v1.y),
                    Point2::new(v2.x, v2.y),
                    v1.bulge,
                    &mut local,
                );
            }
            if bulge_overflow {
                expansion.partial(ent, "polyline arc bulge overflowed f64 projection");
            }
            let plane = ocs_tf.at_height(ocs_z, *elevation);
            let all_raw_finite = local.iter().all(|p| p.is_finite());
            let mapped: Vec<Point2> = local.iter().map(|&p| plane.apply(p)).collect();
            emit_polyline_with_prescale(
                local.len(),
                *closed,
                mapped,
                all_raw_finite,
                plane.scale_approx(),
                color,
                lw_mm,
                target,
                ent,
                expansion,
                |inv, idx| {
                    let sp = Transform2D {
                        a: plane.a * inv,
                        b: plane.b * inv,
                        c: plane.c * inv,
                        d: plane.d * inv,
                        tx: plane.tx * inv,
                        ty: plane.ty * inv,
                    };
                    sp.apply(local[idx])
                },
            );
        }
        EntityKind::Polyline {
            vertices,
            closed,
            is_3d,
            elevation,
            mesh,
        } => {
            if mesh.as_ref().is_some_and(|m| !m.valid(vertices.len())) {
                expansion.partial(ent, "invalid mesh topology, skipped");
                return;
            }
            if let Some(&MeshTopology::Grid { m, n, closed_n }) = mesh.as_ref() {
                // Render each grid line exactly once. The first dimension
                // advances by n vertices, the second by one.
                let all_raw_finite = vertices.iter().all(|(p, _)| p.is_finite());
                let mut overflowed = false;
                let project =
                    |i: usize, j: usize| xform.project_point(z_vec, vertices[i * n + j].0);
                for i in 0..m {
                    let pts: Vec<Point2> = (0..n).map(|j| project(i, j)).collect();
                    if all_raw_finite && pts.iter().any(|p| !p.is_finite()) {
                        overflowed = true;
                    }
                    target.push_polyline(PolylinePrim {
                        points: pts,
                        closed: closed_n,
                        color,
                        lineweight_mm: lw_mm,
                    });
                }
                for j in 0..n {
                    let pts: Vec<Point2> = (0..m).map(|i| project(i, j)).collect();
                    if all_raw_finite && pts.iter().any(|p| !p.is_finite()) {
                        overflowed = true;
                    }
                    target.push_polyline(PolylinePrim {
                        points: pts,
                        closed: *closed,
                        color,
                        lineweight_mm: lw_mm,
                    });
                }
                if overflowed {
                    expansion.partial(ent, "mesh coordinates overflowed f64 projection");
                }
                return;
            }
            if let Some(MeshTopology::Polyface(faces)) = mesh {
                for face in faces {
                    let count = face.iter().take_while(|&&v| v != 0).count();
                    if count < 3 {
                        expansion.partial(ent, "invalid polyface indices");
                        continue;
                    }
                    let lookup = |id: i32| {
                        vertices
                            .get((id.unsigned_abs() as usize).saturating_sub(1))
                            .map(|(p, _)| xform.project_point(z_vec, *p))
                    };
                    for i in 0..count {
                        if face[i] < 0 {
                            continue;
                        }
                        match (lookup(face[i]), lookup(face[(i + 1) % count])) {
                            (Some(p), Some(q)) if p.is_finite() && q.is_finite() => target
                                .push_polyline(PolylinePrim {
                                    points: vec![p, q],
                                    closed: false,
                                    color,
                                    lineweight_mm: lw_mm,
                                }),
                            _ => expansion.partial(ent, "invalid polyface index"),
                        }
                    }
                }
                return;
            }
            if vertices.len() < 2 {
                return;
            }
            let n = vertices.len();
            let seg_count = if *closed { n } else { n - 1 };
            if *is_3d {
                let all_raw_finite = vertices.iter().all(|(p, _)| p.is_finite());
                let mapped: Vec<Point2> = vertices
                    .iter()
                    .map(|(p, _)| apply_pt3(xform, z_vec, *p))
                    .collect();
                emit_polyline_with_prescale(
                    vertices.len(),
                    *closed,
                    mapped,
                    all_raw_finite,
                    xform.scale_approx(),
                    color,
                    lw_mm,
                    target,
                    ent,
                    expansion,
                    |inv, idx| {
                        let sxf = Transform2D {
                            a: xform.a * inv,
                            b: xform.b * inv,
                            c: xform.c * inv,
                            d: xform.d * inv,
                            tx: xform.tx * inv,
                            ty: xform.ty * inv,
                        };
                        let sz = Point2::new(z_vec.x * inv, z_vec.y * inv);
                        apply_pt3(sxf, sz, vertices[idx].0)
                    },
                );
            } else {
                let mut local = Vec::with_capacity(n * 2);
                local.push(vertices[0].0.xy());
                let mut bulge_overflow = false;
                for i in 0..seg_count {
                    let (p1, b1) = vertices[i];
                    let (p2, _) = vertices[(i + 1) % n];
                    bulge_overflow |= tessellate_bulge_segment(p1.xy(), p2.xy(), b1, &mut local);
                }
                if bulge_overflow {
                    expansion.partial(ent, "polyline arc bulge overflowed f64 projection");
                }
                let plane = ocs_tf.at_height(ocs_z, elevation.unwrap_or(vertices[0].0.z));
                let all_raw_finite = local.iter().all(|p| p.is_finite());
                let mapped: Vec<Point2> = local.iter().map(|&p| plane.apply(p)).collect();
                emit_polyline_with_prescale(
                    local.len(),
                    *closed,
                    mapped,
                    all_raw_finite,
                    plane.scale_approx(),
                    color,
                    lw_mm,
                    target,
                    ent,
                    expansion,
                    |inv, idx| {
                        let sp = Transform2D {
                            a: plane.a * inv,
                            b: plane.b * inv,
                            c: plane.c * inv,
                            d: plane.d * inv,
                            tx: plane.tx * inv,
                            ty: plane.ty * inv,
                        };
                        sp.apply(local[idx])
                    },
                );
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
            let is_full = (end_param - start_param).abs() >= std::f64::consts::TAU - 1e-4;
            let minor_len = major_len * ratio.abs();
            if major_len.is_finite() && minor_len.is_finite() && c.is_finite() {
                let raw = tessellate_ellipse(
                    Point2::new(0.0, 0.0),
                    Point2::new(major_len, 0.0),
                    *ratio,
                    *start_param,
                    *end_param,
                    true,
                );
                let all_raw_finite = raw.iter().all(|p| p.is_finite());
                let mapped: Vec<Point2> = raw.iter().map(|&p| plane.apply(p)).collect();
                emit_polyline_with_prescale(
                    raw.len(),
                    is_full,
                    mapped,
                    all_raw_finite,
                    plane.scale_approx(),
                    color,
                    lw_mm,
                    target,
                    ent,
                    expansion,
                    |inv, idx| {
                        let sp = Transform2D {
                            a: plane.a * inv,
                            b: plane.b * inv,
                            c: plane.c * inv,
                            d: plane.d * inv,
                            tx: plane.tx * inv,
                            ty: plane.ty * inv,
                        };
                        sp.apply(raw[idx])
                    },
                );
            } else if major.is_finite() && center.is_finite() && ratio.is_finite() {
                // Pre-scale ellipse axes so `major_len * ratio` stays finite before projection.
                let axis_scale = (ratio.abs().max(1.0) * 4.0).max(4.0);
                let a_scaled = (major.x / axis_scale)
                    .hypot(major.y / axis_scale)
                    .hypot(major.z / axis_scale);
                let sraw = tessellate_ellipse(
                    Point2::new(0.0, 0.0),
                    Point2::new(a_scaled, 0.0),
                    *ratio,
                    *start_param,
                    *end_param,
                    true,
                );
                if !sraw.is_empty() && sraw.iter().all(|p| p.is_finite()) {
                    let base_plane = xform.project_plane(z_vec, *major, ext);
                    let mag = base_plane.scale_approx().max(1.0) * axis_scale;
                    emit_polyline_with_prescale(
                        sraw.len(),
                        is_full,
                        vec![Point2::new(f64::INFINITY, f64::INFINITY)],
                        true,
                        mag,
                        color,
                        lw_mm,
                        target,
                        ent,
                        expansion,
                        |inv, idx| {
                            let sxf = Transform2D {
                                a: xform.a * inv,
                                b: xform.b * inv,
                                c: xform.c * inv,
                                d: xform.d * inv,
                                tx: xform.tx * inv,
                                ty: xform.ty * inv,
                            };
                            let sz = Point2::new(z_vec.x * inv, z_vec.y * inv);
                            let sc = sxf.project_point(sz, *center);
                            let sp = Transform2D {
                                a: base_plane.a * inv * axis_scale,
                                b: base_plane.b * inv * axis_scale,
                                c: base_plane.c * inv * axis_scale,
                                d: base_plane.d * inv * axis_scale,
                                tx: sc.x,
                                ty: sc.y,
                            };
                            sp.apply(sraw[idx])
                        },
                    );
                } else {
                    expansion.partial(ent, "ellipse coordinates overflowed f64 projection");
                }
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
                .map(|p| apply_pt3(xform, z_vec, *p))
                .collect();
            let f2: Vec<Point2> = fit_points
                .iter()
                .map(|p| apply_pt3(xform, z_vec, *p))
                .collect();
            let closed = (flags & 1) != 0;
            let c_all_fin = c2.iter().all(|p| p.is_finite());
            let f_all_fin = f2.iter().all(|p| p.is_finite());
            if c_all_fin && f_all_fin {
                let raw_pts = tessellate_spline(*degree, knots, &c2, weights, &f2, closed);
                let had_input = control_points.len() >= 2 || fit_points.len() >= 2;
                let any_nonfinite = raw_pts.iter().any(|p| !p.is_finite());
                let pts: Vec<Point2> = raw_pts.into_iter().filter(|p| p.is_finite()).collect();
                if any_nonfinite || (had_input && pts.len() < 2) {
                    expansion.partial(ent, "spline coordinates overflowed f64 projection");
                }
                if pts.len() >= 2 {
                    target.push_polyline(PolylinePrim {
                        points: pts,
                        closed,
                        color,
                        lineweight_mm: lw_mm,
                    });
                }
            } else if control_points.iter().all(|p| p.is_finite())
                && fit_points.iter().all(|p| p.is_finite())
            {
                if let Some(clip) = target.clip_cull {
                    let inv = 1.0 / (xform.scale_approx().max(1.0) * 4.0);
                    if inv.is_finite() && inv > 0.0 {
                        let sxf = Transform2D {
                            a: xform.a * inv,
                            b: xform.b * inv,
                            c: xform.c * inv,
                            d: xform.d * inv,
                            tx: xform.tx * inv,
                            ty: xform.ty * inv,
                        };
                        let sz = Point2::new(z_vec.x * inv, z_vec.y * inv);
                        let sc2: Vec<Point2> = control_points
                            .iter()
                            .map(|p| apply_pt3(sxf, sz, *p))
                            .collect();
                        let sf2: Vec<Point2> =
                            fit_points.iter().map(|p| apply_pt3(sxf, sz, *p)).collect();
                        let spts = tessellate_spline(*degree, knots, &sc2, weights, &sf2, closed);
                        if spts.len() >= 2 && spts.iter().all(|p| p.is_finite()) {
                            let outer = safe_outer_clip(clip);
                            let s_outer = ClipRect {
                                min_x: outer.min_x * inv,
                                max_x: outer.max_x * inv,
                                min_y: outer.min_y * inv,
                                max_y: outer.max_y * inv,
                            };
                            let inv_back = 1.0 / inv;
                            let n = spts.len();
                            for i in 0..(n - 1 + usize::from(closed)) {
                                if let Some([p0, p1]) =
                                    s_outer.trim_segment(spts[i], spts[(i + 1) % n])
                                {
                                    let q0 = Point2::new(p0.x * inv_back, p0.y * inv_back);
                                    let q1 = Point2::new(p1.x * inv_back, p1.y * inv_back);
                                    if q0.is_finite() && q1.is_finite() {
                                        target.push_polyline(PolylinePrim {
                                            points: vec![q0, q1],
                                            closed: false,
                                            color,
                                            lineweight_mm: lw_mm,
                                        });
                                    }
                                }
                            }
                        } else {
                            expansion.partial(ent, "spline coordinates overflowed f64 projection");
                        }
                    } else {
                        expansion.partial(ent, "spline coordinates overflowed f64 projection");
                    }
                } else {
                    expansion.partial(ent, "spline coordinates overflowed f64 projection");
                }
            }
        }
        EntityKind::Solid { points, is_3dface } => {
            if points.len() < 3 {
                return;
            }
            let raw_ordered: Vec<Point3> = if !is_3dface && points.len() >= 4 {
                // DXF SOLID/TRACE bow-tie order -> perimeter (0, 1, 3, 2)
                vec![points[0], points[1], points[3], points[2]]
            } else {
                points.clone()
            };
            let map_solid_pt = |p: Point3| -> Point2 {
                if *is_3dface {
                    apply_pt3(xform, z_vec, p)
                } else {
                    ocs_tf.project_point(ocs_z, p)
                }
            };
            let ordered: Vec<Point2> = raw_ordered.iter().map(|&p| map_solid_pt(p)).collect();
            let pts: Vec<Point2> = if ordered.iter().all(|p| p.is_finite()) {
                ordered
            } else if raw_ordered.iter().all(|p| p.is_finite()) {
                if let Some(clip) = target.clip_cull {
                    let (tf, zv) = if *is_3dface {
                        (xform, z_vec)
                    } else {
                        (ocs_tf, ocs_z)
                    };
                    match prescale_and_clip_polygon(
                        raw_ordered.len(),
                        clip,
                        tf.scale_approx(),
                        |inv, idx| {
                            let s_tf = Transform2D {
                                a: tf.a * inv,
                                b: tf.b * inv,
                                c: tf.c * inv,
                                d: tf.d * inv,
                                tx: tf.tx * inv,
                                ty: tf.ty * inv,
                            };
                            let s_z = Point2::new(zv.x * inv, zv.y * inv);
                            if *is_3dface {
                                apply_pt3(s_tf, s_z, raw_ordered[idx])
                            } else {
                                s_tf.project_point(s_z, raw_ordered[idx])
                            }
                        },
                    ) {
                        Ok(Some(clipped)) => clipped,
                        Ok(None) => Vec::new(),
                        Err(()) => {
                            expansion.partial(ent, "coordinates overflowed f64 projection");
                            Vec::new()
                        }
                    }
                } else {
                    expansion.partial(ent, "coordinates overflowed f64 projection");
                    Vec::new()
                }
            } else {
                ordered.into_iter().filter(|p| p.is_finite()).collect()
            };
            if pts.len() >= 3 {
                if *is_3dface {
                    target.push_polyline(PolylinePrim {
                        points: pts,
                        closed: true,
                        color,
                        lineweight_mm: lw_mm,
                    });
                } else {
                    target.push_polygon(PolygonPrim {
                        loops: vec![pts],
                        color,
                        alpha: 255,
                    });
                }
            }
        }
        EntityKind::Hatch {
            solid_fill,
            boundaries,
            elevation,
            ..
        } => {
            let ocs_tf = ocs_tf.at_height(ocs_z, *elevation);
            if !solid_fill {
                expansion.partial(ent, "pattern represented by its outline and tint");
            }
            if boundaries.is_empty() {
                expansion.partial(ent, "no renderable boundary");
            }
            let map_ocs_loop = |raw_loop: Vec<Point2>,
                                expansion: &mut Expansion,
                                clip_opt: Option<ClipRect>|
             -> Option<Vec<Point2>> {
                if raw_loop.len() < 2 {
                    return None;
                }
                let mapped: Vec<Point2> = raw_loop.iter().map(|&p| ocs_tf.apply(p)).collect();
                if mapped.iter().all(|p| p.is_finite()) {
                    return Some(mapped);
                }
                if raw_loop.iter().all(|p| p.is_finite()) {
                    if let Some(clip) = clip_opt {
                        return match prescale_and_clip_polygon(
                            raw_loop.len(),
                            clip,
                            ocs_tf.scale_approx(),
                            |inv, idx| {
                                let s_tf = Transform2D {
                                    a: ocs_tf.a * inv,
                                    b: ocs_tf.b * inv,
                                    c: ocs_tf.c * inv,
                                    d: ocs_tf.d * inv,
                                    tx: ocs_tf.tx * inv,
                                    ty: ocs_tf.ty * inv,
                                };
                                s_tf.apply(raw_loop[idx])
                            },
                        ) {
                            Ok(clipped) => clipped,
                            Err(()) => {
                                expansion.partial(ent, "coordinates overflowed f64 projection");
                                None
                            }
                        };
                    }
                    expansion.partial(ent, "coordinates overflowed f64 projection");
                    return None;
                }
                let finite: Vec<Point2> = mapped.into_iter().filter(|p| p.is_finite()).collect();
                (finite.len() >= 2).then_some(finite)
            };
            let mut loops: Vec<Vec<Point2>> = Vec::new();
            for b in boundaries {
                match b {
                    HatchBoundary::Polyline { vertices, closed } => {
                        if vertices.len() < 2 {
                            continue;
                        }
                        let mut raw_pts = Vec::new();
                        let n = vertices.len();
                        let seg_count = if *closed { n } else { n - 1 };
                        raw_pts.push(Point2::new(vertices[0].x, vertices[0].y));
                        let mut bulge_overflow = false;
                        for i in 0..seg_count {
                            let v1 = vertices[i];
                            let v2 = vertices[(i + 1) % n];
                            let mut seg = Vec::new();
                            bulge_overflow |= tessellate_bulge_segment(
                                Point2::new(v1.x, v1.y),
                                Point2::new(v2.x, v2.y),
                                v1.bulge,
                                &mut seg,
                            );
                            raw_pts.extend(seg);
                        }
                        if bulge_overflow {
                            expansion
                                .partial(ent, "hatch polyline arc bulge overflowed f64 projection");
                        }
                        if let Some(mapped) = map_ocs_loop(raw_pts, expansion, target.clip_cull) {
                            loops.push(mapped);
                        }
                    }
                    HatchBoundary::Edges(edges) => {
                        let pt_dist =
                            |a: Point2, b: Point2| -> f64 { (a.x - b.x).hypot(a.y - b.y) };
                        let mut raw_segs: Vec<Vec<Point2>> = Vec::with_capacity(edges.len());
                        for edge in edges {
                            let seg: Vec<Point2> = match edge {
                                HatchEdge::Line { start, end } => vec![*start, *end],
                                HatchEdge::Arc {
                                    center,
                                    radius,
                                    start_deg,
                                    end_deg,
                                    ccw,
                                } => tessellate_arc(*center, *radius, *start_deg, *end_deg, *ccw),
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
                                        expansion.partial(
                                            ent,
                                            "hatch ellipse coordinates overflowed f64 projection",
                                        );
                                        Vec::new()
                                    } else {
                                        let res = tessellate_ellipse(
                                            *center,
                                            *major,
                                            *ratio,
                                            hatch_parameter(*start_deg, *ratio),
                                            hatch_parameter(*end_deg, *ratio),
                                            *ccw,
                                        );
                                        if a >= 1e-12 && res.is_empty() {
                                            expansion.partial(
                                                ent,
                                                "hatch ellipse coordinates overflowed f64 projection",
                                            );
                                        }
                                        res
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
                                        Vec::new()
                                    } else {
                                        let res = tessellate_spline(
                                            *degree,
                                            knots,
                                            control_points,
                                            weights,
                                            fit_points,
                                            false,
                                        );
                                        if (control_points.len() >= 2 || fit_points.len() >= 2)
                                            && (res.len() < 2 || res.iter().any(|p| !p.is_finite()))
                                        {
                                            expansion.partial(
                                                ent,
                                                "hatch spline coordinates overflowed f64 projection",
                                            );
                                        }
                                        res
                                    }
                                }
                            };
                            if seg.iter().any(|p| !p.is_finite()) {
                                expansion.partial(
                                    ent,
                                    "hatch edge coordinates overflowed f64 projection",
                                );
                            }
                            let seg: Vec<Point2> =
                                seg.into_iter().filter(|p| p.is_finite()).collect();
                            if seg.len() >= 2 {
                                raw_segs.push(seg);
                            }
                        }
                        if raw_segs.is_empty() {
                            continue;
                        }
                        // Compute scale-relative join tolerance from boundary extent so both
                        // small-scale (meter/km) disconnected loops and large-scale CAD loops
                        // chain accurately without spurious bridge segments.
                        let mut bb = BBox2D::default();
                        for seg in &raw_segs {
                            bb.expand_iter(seg.iter().copied());
                        }
                        let extent = if bb.has_data {
                            let sx = bb.max_x - bb.min_x;
                            let sy = bb.max_y - bb.min_y;
                            if sx.is_finite() && sy.is_finite() {
                                sx.max(sy)
                            } else {
                                f64::MAX
                            }
                        } else {
                            0.0
                        };
                        let join_tol = if extent.is_finite() && extent > 0.0 {
                            (extent * 1e-5).clamp(1e-12, 1e-3)
                        } else {
                            1e-6
                        };
                        let dedup_tol = (join_tol * 1e-3).max(1e-12);

                        let cell_size = join_tol.max(1e-9);
                        let origin_x = if bb.min_x.is_finite() { bb.min_x } else { 0.0 };
                        let origin_y = if bb.min_y.is_finite() { bb.min_y } else { 0.0 };
                        let cell_of = |p: Point2| -> Option<(i64, i64)> {
                            let gx = ((p.x - origin_x) / cell_size).floor();
                            let gy = ((p.y - origin_y) / cell_size).floor();
                            if gx.is_finite()
                                && gy.is_finite()
                                && gx.abs() < 4e15
                                && gy.abs() < 4e15
                            {
                                Some((gx as i64, gy as i64))
                            } else {
                                None
                            }
                        };
                        let mut grid: std::collections::HashMap<(i64, i64), Vec<usize>> =
                            std::collections::HashMap::with_capacity(raw_segs.len().min(65_536));
                        let mut overflow_bucket: Vec<usize> = Vec::new();
                        for (idx, seg) in raw_segs.iter().enumerate() {
                            let c0 = cell_of(seg[0]);
                            let c1 = cell_of(*seg.last().unwrap());
                            match c0 {
                                Some(k) => grid.entry(k).or_default().push(idx),
                                None => overflow_bucket.push(idx),
                            }
                            if c1 != c0 {
                                match c1 {
                                    Some(k) => grid.entry(k).or_default().push(idx),
                                    None => overflow_bucket.push(idx),
                                }
                            }
                        }

                        const MAX_CHAIN_PROBES: usize = 2_000_000;
                        let mut probes = 0usize;
                        let mut chain_capped = false;
                        let mut used = vec![false; raw_segs.len()];
                        let mut raw_loops: Vec<Vec<Point2>> = Vec::new();
                        for start_idx in 0..raw_segs.len() {
                            if used[start_idx] {
                                continue;
                            }
                            used[start_idx] = true;
                            let mut cur: std::collections::VecDeque<Point2> =
                                raw_segs[start_idx].iter().copied().collect();
                            // Repeatedly attach matching unused edges to tail (or head) of `cur`
                            // via O(1) 3x3 spatial-grid neighborhood queries with lazy bucket
                            // pruning (amortized O(N)) and VecDeque O(seg.len()) head attachment.
                            while !chain_capped {
                                let cur_start = *cur.front().unwrap();
                                let cur_end = *cur.back().unwrap();
                                if cur.len() >= 3 && pt_dist(cur_start, cur_end) <= join_tol {
                                    break;
                                }
                                let mut best: Option<(usize, bool, bool, f64)> = None;
                                // (seg_idx, attach_to_head, reverse_seg, dist)
                                let mut keys = [None, None];
                                keys[0] = cell_of(cur_end);
                                let ks = cell_of(cur_start);
                                if ks != keys[0] {
                                    keys[1] = ks;
                                }
                                'search: {
                                    for key in keys.into_iter().flatten() {
                                        for dx in -1..=1 {
                                            for dy in -1..=1 {
                                                if let Some(bucket) =
                                                    grid.get_mut(&(key.0 + dx, key.1 + dy))
                                                {
                                                    let mut bi = 0;
                                                    while bi < bucket.len() {
                                                        probes += 1;
                                                        if probes > MAX_CHAIN_PROBES {
                                                            chain_capped = true;
                                                            break 'search;
                                                        }
                                                        let cand_idx = bucket[bi];
                                                        if used[cand_idx] {
                                                            bucket.swap_remove(bi);
                                                            continue;
                                                        }
                                                        bi += 1;
                                                        let cand = &raw_segs[cand_idx];
                                                        let cf = cand[0];
                                                        let cl = *cand.last().unwrap();
                                                        let d_tf = pt_dist(cur_end, cf);
                                                        if d_tf <= join_tol
                                                            && best.is_none_or(|b| d_tf < b.3)
                                                        {
                                                            best = Some((
                                                                cand_idx, false, false, d_tf,
                                                            ));
                                                        }
                                                        let d_tl = pt_dist(cur_end, cl);
                                                        if d_tl <= join_tol
                                                            && best.is_none_or(|b| d_tl < b.3)
                                                        {
                                                            best =
                                                                Some((cand_idx, false, true, d_tl));
                                                        }
                                                        let d_hl = pt_dist(cur_start, cl);
                                                        if d_hl <= join_tol
                                                            && best.is_none_or(|b| d_hl < b.3)
                                                        {
                                                            best =
                                                                Some((cand_idx, true, false, d_hl));
                                                        }
                                                        let d_hf = pt_dist(cur_start, cf);
                                                        if d_hf <= join_tol
                                                            && best.is_none_or(|b| d_hf < b.3)
                                                        {
                                                            best =
                                                                Some((cand_idx, true, true, d_hf));
                                                        }
                                                        if best.is_some_and(|b| b.3 <= dedup_tol) {
                                                            break 'search;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    let mut bi = 0;
                                    while bi < overflow_bucket.len() {
                                        probes += 1;
                                        if probes > MAX_CHAIN_PROBES {
                                            chain_capped = true;
                                            break 'search;
                                        }
                                        let cand_idx = overflow_bucket[bi];
                                        if used[cand_idx] {
                                            overflow_bucket.swap_remove(bi);
                                            continue;
                                        }
                                        bi += 1;
                                        let cand = &raw_segs[cand_idx];
                                        let cf = cand[0];
                                        let cl = *cand.last().unwrap();
                                        let d_tf = pt_dist(cur_end, cf);
                                        if d_tf <= join_tol && best.is_none_or(|b| d_tf < b.3) {
                                            best = Some((cand_idx, false, false, d_tf));
                                        }
                                        let d_tl = pt_dist(cur_end, cl);
                                        if d_tl <= join_tol && best.is_none_or(|b| d_tl < b.3) {
                                            best = Some((cand_idx, false, true, d_tl));
                                        }
                                        let d_hl = pt_dist(cur_start, cl);
                                        if d_hl <= join_tol && best.is_none_or(|b| d_hl < b.3) {
                                            best = Some((cand_idx, true, false, d_hl));
                                        }
                                        let d_hf = pt_dist(cur_start, cf);
                                        if d_hf <= join_tol && best.is_none_or(|b| d_hf < b.3) {
                                            best = Some((cand_idx, true, true, d_hf));
                                        }
                                        if best.is_some_and(|b| b.3 <= dedup_tol) {
                                            break 'search;
                                        }
                                    }
                                }

                                let Some((cand_idx, attach_head, reverse_seg, _)) = best else {
                                    break;
                                };
                                used[cand_idx] = true;
                                let seg = &raw_segs[cand_idx];
                                if attach_head {
                                    let seg_last = if reverse_seg {
                                        seg[0]
                                    } else {
                                        *seg.last().unwrap()
                                    };
                                    let drop_last = usize::from(
                                        pt_dist(seg_last, *cur.front().unwrap()) <= join_tol,
                                    );
                                    if reverse_seg {
                                        for &p in seg.iter().skip(drop_last) {
                                            cur.push_front(p);
                                        }
                                    } else {
                                        for &p in seg[..seg.len() - drop_last].iter().rev() {
                                            cur.push_front(p);
                                        }
                                    }
                                } else {
                                    let seg_first = if reverse_seg {
                                        *seg.last().unwrap()
                                    } else {
                                        seg[0]
                                    };
                                    let drop_first = usize::from(
                                        pt_dist(*cur.back().unwrap(), seg_first) <= join_tol,
                                    );
                                    if reverse_seg {
                                        for &p in seg[..seg.len() - drop_first].iter().rev() {
                                            cur.push_back(p);
                                        }
                                    } else {
                                        for &p in seg.iter().skip(drop_first) {
                                            cur.push_back(p);
                                        }
                                    }
                                }
                            }
                            if cur.len() >= 2 {
                                raw_loops.push(cur.into_iter().collect());
                            }
                        }
                        if chain_capped {
                            expansion
                                .partial(ent, "hatch boundary edge chaining exceeded work limit");
                        }
                        for raw_lp in raw_loops {
                            if let Some(mapped) = map_ocs_loop(raw_lp, expansion, target.clip_cull)
                            {
                                loops.push(mapped);
                            }
                        }
                    }
                }
            }
            if !loops.is_empty() {
                if *solid_fill {
                    target.push_polygon(PolygonPrim {
                        loops,
                        color,
                        alpha: 190,
                    });
                } else {
                    target.push_polygon(PolygonPrim {
                        loops: loops.clone(),
                        color,
                        alpha: 42,
                    });
                    for lp in loops {
                        target.push_polyline(PolylinePrim {
                            points: lp,
                            closed: true,
                            color,
                            lineweight_mm: (lw_mm * 0.7).max(0.08),
                        });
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
        } => {
            let blk = doc.find_block(block_name);
            if blk.is_none_or(|b| b.is_xref()) {
                expansion.partial(ent, &format!("unresolved or external block '{block_name}'"));
            }
            let children = blk.map_or(&[][..], |b| b.entities.as_slice());
            if (children.is_empty() && attribs.is_empty()) || !expansion.enter(block_name) {
                return;
            }
            let cols = (*col_count).max(1);
            let rows = (*row_count).max(1);
            if !expansion.allow_grid(cols, rows) {
                expansion.leave();
                return;
            }
            let child_inherited = InheritedProps {
                block_layer: eff_layer_name.to_string(),
                block_rgb: raw_rgb,
                block_lw_mm: lw_mm,
            };
            let frame = ocs_tf
                .compose(Transform2D::translate(insert.x, insert.y))
                .compose(Transform2D::rotate_deg(*rotation_deg));
            let grid = Grid::new(frame, *col_spacing, *row_spacing);
            let base = blk.map_or(Point3::ZERO, |b| b.base_point);
            let mut first = frame
                .compose(Transform2D::scale(*xscale, *yscale))
                .compose(Transform2D::translate(-base.x, -base.y));
            first.tx += ocs_z.x * (insert.z - base.z * zscale);
            first.ty += ocs_z.y * (insert.z - base.z * zscale);
            let child_z_vec = Point2::new(ocs_z.x * zscale, ocs_z.y * zscale);
            'cells: for r in 0..rows {
                for c in 0..cols {
                    let d = grid.offset(c, r);
                    let shift = Transform2D::translate(d.x, d.y);
                    let tf = shift.compose(first);
                    // Attached attributes already have parent-space coordinates.
                    let attrs_tf = shift.compose(xform);
                    for (child, transform, z, props) in children
                        .iter()
                        .map(|e| (e, tf, child_z_vec, &child_inherited))
                        .chain(attribs.iter().map(|e| (e, attrs_tf, z_vec, inherited)))
                    {
                        if !expansion.take(child) {
                            break 'cells;
                        }
                        emit_entity(
                            doc,
                            child,
                            transform,
                            z,
                            props,
                            mono,
                            vp_frozen_layers,
                            expansion,
                            target,
                        );
                    }
                }
            }
            expansion.leave();
        }
        EntityKind::Dimension {
            block_name,
            insert,
            defpoint,
            text_midpoint,
            defpoint2,
            defpoint3,
            text_override,
            measurement,
        } => {
            if !block_name.is_empty() {
                if let Some(blk) = doc
                    .find_block(block_name)
                    .filter(|b| !b.entities.is_empty())
                {
                    let frame = ocs_tf.dimension_block(ocs_z, *text_midpoint, *insert);
                    if expansion.enter(&blk.name) {
                        let child_inherited = InheritedProps {
                            block_layer: eff_layer_name.to_string(),
                            block_rgb: raw_rgb,
                            block_lw_mm: lw_mm,
                        };
                        for child in &blk.entities {
                            if !expansion.take(child) {
                                break;
                            }
                            emit_entity(
                                doc,
                                child,
                                frame,
                                ocs_z,
                                &child_inherited,
                                mono,
                                vp_frozen_layers,
                                expansion,
                                target,
                            );
                        }
                        expansion.leave();
                    }
                    return;
                }
            }
            expansion.partial(
                ent,
                "missing dimension graphics block, approximate geometry and label",
            );
            let p_dim = apply_pt3(xform, z_vec, *defpoint);
            let p_mid = ocs_tf.project_point(ocs_z, *text_midpoint);
            if let (Some(p2), Some(p3)) = (defpoint2, defpoint3) {
                let w2 = apply_pt3(xform, z_vec, *p2);
                let w3 = apply_pt3(xform, z_vec, *p3);
                target.push_polyline(PolylinePrim {
                    points: vec![w2, p_dim],
                    closed: false,
                    color,
                    lineweight_mm: lw_mm,
                });
                target.push_polyline(PolylinePrim {
                    points: vec![w3, p_dim],
                    closed: false,
                    color,
                    lineweight_mm: lw_mm,
                });
            }
            let label = if !text_override.is_empty() && text_override != "<>" {
                decode_dxf_text(text_override)
            } else if let Some(m) = measurement.filter(|m| *m >= 0.0) {
                m.to_string()
            } else {
                String::new()
            };
            if !label.is_empty() && p_mid.is_finite() {
                let h = 2.5 * xform.scale_approx().max(1e-3);
                target.push_text(TextPrim {
                    lines: vec![label],
                    pos: p_mid,
                    height: h,
                    rotation_rad: xform.rotation_rad(),
                    width_factor: 1.0,
                    fitted_width: None,
                    halign: TextHAlign::Center,
                    valign: TextVAlign::Middle,
                    color,
                });
            }
        }
        EntityKind::Text(_) => {
            if let Some(txt) = project_text(ent, ocs_tf, ocs_z, color, expansion) {
                if !target.push_text(txt) {
                    expansion.partial(ent, "text coordinates overflowed f64 projection");
                }
            }
        }
        EntityKind::AttDef { constant, content } => {
            // Inside an INSERT expansion, AutoCAD renders only visible constant ATTDEFs;
            // non-constant ATTDEFs are templates whose runtime values live on INSERT's ATTRIBs.
            if !expansion.in_block() || *constant {
                let inner_ent = Entity {
                    common: ent.common.clone(),
                    kind: (**content).clone(),
                };
                let projected = if matches!(inner_ent.kind, EntityKind::Text(_)) {
                    project_text(&inner_ent, ocs_tf, ocs_z, color, expansion)
                } else {
                    project_mtext(&inner_ent, xform, z_vec, color, expansion)
                };
                if let Some(txt) = projected {
                    if !target.push_text(txt) {
                        expansion.partial(ent, "text coordinates overflowed f64 projection");
                    }
                }
            }
        }
        EntityKind::MText { .. } => {
            if let Some(txt) = project_mtext(ent, xform, z_vec, color, expansion) {
                if !target.push_text(txt) {
                    expansion.partial(ent, "text coordinates overflowed f64 projection");
                }
            }
        }
        EntityKind::MultiLeader {
            lines,
            text,
            anchor,
            height,
        } => {
            expansion.partial(
                ent,
                "approximate leader paths and text only, arrowheads and styles omitted",
            );
            for line in lines {
                let points = line
                    .iter()
                    .map(|p| xform.project_point(z_vec, *p))
                    .filter(|p| p.is_finite())
                    .collect();
                target.push_polyline(PolylinePrim {
                    points,
                    closed: false,
                    color,
                    lineweight_mm: lw_mm,
                });
            }
            if let Some(p) = anchor.filter(|_| !text.is_empty() && *height > 0.0) {
                target.push_text(TextPrim {
                    lines: clean_mtext(text),
                    pos: xform.project_point(z_vec, p),
                    height: height * xform.scale_approx(),
                    rotation_rad: xform.rotation_rad(),
                    width_factor: 1.0,
                    fitted_width: None,
                    halign: TextHAlign::Left,
                    valign: TextVAlign::Top,
                    color,
                });
            }
        }
        EntityKind::Leader { vertices } => {
            if ent.common.dxftype == "MLINE" {
                expansion.partial(ent, "centerline only, style offsets omitted");
            }
            let all_raw_finite = vertices.iter().all(|p| p.is_finite());
            let mapped: Vec<Point2> = vertices
                .iter()
                .map(|p| apply_pt3(xform, z_vec, *p))
                .collect();
            emit_polyline_with_prescale(
                vertices.len(),
                false,
                mapped,
                all_raw_finite,
                xform.scale_approx(),
                color,
                lw_mm,
                target,
                ent,
                expansion,
                |inv, idx| {
                    let sxf = Transform2D {
                        a: xform.a * inv,
                        b: xform.b * inv,
                        c: xform.c * inv,
                        d: xform.d * inv,
                        tx: xform.tx * inv,
                        ty: xform.ty * inv,
                    };
                    let sz = Point2::new(z_vec.x * inv, z_vec.y * inv);
                    apply_pt3(sxf, sz, vertices[idx])
                },
            );
        }
        EntityKind::Viewport(_) => {}
        EntityKind::Other => expansion.partial(ent, "unsupported entity skipped"),
    }
}

// Keep ATTRIB bounds and both output backends on the same projected text layout.
pub(crate) fn project_mtext(
    ent: &Entity,
    xform: Transform2D,
    z_vec: Point2,
    color: [u8; 3],
    expansion: &mut Expansion,
) -> Option<TextPrim> {
    let EntityKind::MText {
        text,
        insert,
        x_dir,
        height,
        rotation_deg,
        attachment,
        warning,
        width_factor,
        ref_width,
    } = &ent.kind
    else {
        return None;
    };
    let ext = ent.common.extrusion;
    let (ocs_tf, _) = xform.project_ocs(z_vec, ext);
    if let Some(reason) = warning {
        expansion.partial(ent, reason);
    }

    let (mut lines, unsupported) = crate::dxf::geom::clean_mtext_checked(text, true);
    let advance_scale = (height * width_factor).abs();
    if *ref_width > 0.0 && super::font::text_advance(&lines) * advance_scale > *ref_width {
        expansion.partial(
            ent,
            "MTEXT automatic wrapping approximated using preview font metrics",
        );
        lines = super::font::wrap_mtext(&lines, ref_width / advance_scale);
    }
    if unsupported || text.contains("%<") {
        expansion.partial(ent, "unsupported MTEXT control or field, shown literally");
    }
    if lines.iter().all(|l| l.trim().is_empty()) {
        return None;
    }
    let pos = apply_pt3(xform, z_vec, *insert);
    if !pos.is_finite() {
        if insert.is_finite() {
            expansion.partial(ent, "coordinates overflowed f64 projection");
        }
        return None;
    }
    let plane = match x_dir {
        Some(xd) if xd.x.hypot(xd.y).hypot(xd.z) > 1e-9 => xform.project_plane(z_vec, *xd, ext),
        _ => ocs_tf.compose(Transform2D::rotate_deg(*rotation_deg)),
    };
    let (rot, h, wf) = text_metrics(plane, *height, ent, expansion);
    let (halign, valign) = match attachment {
        1 => (TextHAlign::Left, TextVAlign::Top),
        2 => (TextHAlign::Center, TextVAlign::Top),
        3 => (TextHAlign::Right, TextVAlign::Top),
        4 => (TextHAlign::Left, TextVAlign::Middle),
        5 => (TextHAlign::Center, TextVAlign::Middle),
        6 => (TextHAlign::Right, TextVAlign::Middle),
        7 => (TextHAlign::Left, TextVAlign::Bottom),
        8 => (TextHAlign::Center, TextVAlign::Bottom),
        9 => (TextHAlign::Right, TextVAlign::Bottom),
        _ => (TextHAlign::Left, TextVAlign::Top),
    };
    Some(TextPrim {
        lines,
        pos,
        height: h,
        rotation_rad: rot,
        width_factor: wf * width_factor,
        fitted_width: None,
        halign,
        valign,
        color,
    })
}

// Split an orthogonal text basis into rotation, height and signed width.
// Keeping its handedness avoids a 180 degree rotation on a reflected INSERT.
fn text_metrics(
    tf: Transform2D,
    height: f64,
    ent: &Entity,
    expansion: &mut Expansion,
) -> (f64, f64, f64) {
    let sx = tf.a.hypot(tf.c);
    let sy = tf.b.hypot(tf.d);
    let det = tf.a * tf.d - tf.b * tf.c;
    if sx < 1e-12 || sy < 1e-12 || det.abs() < 1e-9 * sx * sy {
        expansion.partial(ent, "edge-on text shown at approximate height");
        return (tf.rotation_rad(), height.abs() * sx.max(sy), 1.0);
    }
    if (tf.a * tf.b + tf.c * tf.d).abs() > 1e-7 * sx * sy {
        expansion.partial(ent, "oblique text projection approximated");
    }
    let sign = det.signum();
    let h = height.abs() * sy;
    let wscale = sign * sx / sy;
    if !h.is_finite() || !wscale.is_finite() {
        expansion.partial(ent, "text projection scale overflowed, skipped");
        return (0.0, f64::NAN, f64::NAN);
    }
    ((tf.c * sign).atan2(tf.a * sign), h, wscale)
}

pub(crate) fn project_text(
    ent: &Entity,
    ocs_tf: Transform2D,
    z_vec: Point2,
    color: [u8; 3],
    expansion: &mut Expansion,
) -> Option<TextPrim> {
    let EntityKind::Text(td) = &ent.kind else {
        return None;
    };
    let cleaned = decode_dxf_text(&td.text);
    if cleaned.trim().is_empty() {
        return None;
    }
    let lines = vec![cleaned];
    let mut angle = td.rotation_deg;
    let mut height = td.height.abs();
    let mut wf = if td.width_factor > 1e-4 {
        td.width_factor
    } else {
        1.0
    };
    let mut fitted_advance = None;
    let backwards = td.generation_flags & 2 != 0;
    let upside_down = td.generation_flags & 4 != 0;
    let anchor = match td.align {
        // FIT keeps the text height. ALIGNED scales both axes uniformly.
        // Both use group 10 as the start and group 11 as the end.
        Some(end) if matches!(td.halign, 3 | 5) => {
            let dx = end.x - td.insert.x;
            let dy = end.y - td.insert.y;
            let length = dx.hypot(dy);
            let advance = super::font::text_advance(&lines);
            let valid = if td.halign == 3 {
                length.is_finite() && length > 1e-12 && advance * wf > 1e-12
            } else {
                length.is_finite() && length > 1e-12 && height * advance > 1e-12
            };
            if valid {
                angle = dy.atan2(dx).to_degrees();
                if td.halign == 3 {
                    height = length / (advance * wf);
                } else {
                    wf = length / (advance * height);
                }
                if !height.is_finite() || !wf.is_finite() {
                    expansion.partial(ent, "two-point text alignment overflowed f64");
                }
                fitted_advance = Some(advance);
            } else {
                expansion.partial(ent, "degenerate two-point text alignment");
            }
            // A backwards fitted label still lies between the two anchors.
            if backwards {
                end
            } else {
                td.insert
            }
        }
        Some(a) if td.halign != 0 || td.valign != 0 => a,
        _ => td.insert,
    };
    let pos = ocs_tf.project_point(z_vec, anchor);
    if !pos.is_finite() {
        if anchor.is_finite() {
            expansion.partial(ent, "coordinates overflowed f64 projection");
        }
        return None;
    }
    let plane = ocs_tf
        .compose(Transform2D::rotate_deg(angle))
        .compose(Transform2D::scale(
            if backwards { -1. } else { 1. },
            if upside_down { -1. } else { 1. },
        ));
    let (rot, h, wscale) = text_metrics(plane, height, ent, expansion);
    let halign = match td.halign {
        1 | 4 => TextHAlign::Center,
        2 => TextHAlign::Right,
        _ => TextHAlign::Left,
    };
    let valign = if td.halign == 4 {
        TextVAlign::Middle
    } else {
        match td.valign {
            1 => TextVAlign::Bottom,
            2 => TextVAlign::Middle,
            3 => TextVAlign::Top,
            _ => TextVAlign::Baseline,
        }
    };
    Some(TextPrim {
        lines,
        pos,
        height: h,
        rotation_rad: rot,
        width_factor: wf * wscale,
        fitted_width: fitted_advance.map(|advance| advance * h * wf * wscale),
        halign,
        valign,
        color,
    })
}

pub(crate) fn text_bbox_corners(txt: &TextPrim) -> [Point2; 4] {
    let TextPrim {
        pos,
        lines,
        height,
        rotation_rad: rot,
        width_factor,
        halign,
        valign,
        ..
    } = txt;
    // Even a short room name can exceed an average-width estimate and
    // lose its first or last letters when the preview fits to its bounds.
    let total_w = txt.fitted_width.unwrap_or_else(|| {
        let fallback_width = lines
            .iter()
            .map(|l| {
                l.chars()
                    .map(|c| if c.is_ascii() { 0.65 } else { 1.05 })
                    .sum::<f64>()
            })
            .fold(0.0f64, f64::max);
        fallback_width.max(super::font::text_advance(lines)) * height * width_factor
    });
    let total_h = height * (1.0 + 1.35 * lines.len().saturating_sub(1) as f64);

    let x0 = match halign {
        TextHAlign::Left => 0.0,
        TextHAlign::Center => -0.5 * total_w,
        TextHAlign::Right => -total_w,
    };
    let y0 = match valign {
        TextVAlign::Baseline | TextVAlign::Bottom => 0.0,
        TextVAlign::Middle => -0.5 * total_h,
        TextVAlign::Top => -total_h,
    };
    let (s, c) = rot.sin_cos();
    let map = |(lx, ly): (f64, f64)| Point2::new(pos.x + lx * c - ly * s, pos.y + lx * s + ly * c);
    [
        map((x0, y0)),
        map((x0 + total_w, y0)),
        map((x0 + total_w, y0 + total_h)),
        map((x0, y0 + total_h)),
    ]
}
