//! Converts a DXF layout into flat, color-resolved 2D vector primitives ready for PNG or SVG output.

use crate::dxf::colors::{aci_to_rgb, paper_color, true_color_to_rgb};
use crate::dxf::geom::{
    clean_mtext, decode_dxf_text, ocs_point_to_wcs_2d, tessellate_arc, tessellate_bulge_segment,
    tessellate_circle, tessellate_ellipse, tessellate_spline, Point2, Transform2D,
};
use crate::dxf::model::{
    DxfDocument, Entity, EntityKind, HatchBoundary, HatchEdge, Layer, TextData,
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
    pub halign: TextHAlign,
    pub valign: TextVAlign,
    pub color: [u8; 3],
}

#[derive(Debug, Clone)]
pub struct Scene {
    pub layout_name: String,
    pub polylines: Vec<PolylinePrim>,
    pub polygons: Vec<PolygonPrim>,
    pub points: Vec<PointPrim>,
    pub texts: Vec<TextPrim>,
    pub bbox: BBox2D,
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

/// Build a flattened 2D render scene for the requested layout.
pub fn build_scene(doc: &DxfDocument, layout_name: &str, mono: bool) -> Result<Scene, String> {
    let (resolved_name, entities) = doc.layout_entities(layout_name)?;
    let mut scene = Scene {
        layout_name: resolved_name,
        polylines: Vec::with_capacity(entities.len()),
        polygons: Vec::new(),
        points: Vec::new(),
        texts: Vec::new(),
        bbox: BBox2D::default(),
    };
    let mut visited = Vec::new();
    let inherited = InheritedProps::default();

    for ent in entities {
        emit_entity(
            doc,
            ent,
            Transform2D::IDENTITY,
            &inherited,
            mono,
            &mut visited,
            0,
            &mut scene,
        );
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

#[allow(clippy::too_many_arguments)]
fn emit_entity(
    doc: &DxfDocument,
    ent: &Entity,
    xform: Transform2D,
    inherited: &InheritedProps,
    mono: bool,
    visited: &mut Vec<String>,
    depth: usize,
    scene: &mut Scene,
) {
    if ent.common.invisible || depth > 16 {
        return;
    }

    let (eff_layer_name, layer) = resolve_effective_layer(doc, ent, inherited);
    if let Some(l) = layer {
        if !l.is_visible() {
            return;
        }
    }
    // Skip Defpoints construction markers inside DIMENSION blocks? Keep visible if user explicitly drew on Defpoints,
    // except POINTs on Defpoints (which are invisible dimension defpoints in AutoCAD!).
    if eff_layer_name.eq_ignore_ascii_case("Defpoints")
        && matches!(ent.kind, EntityKind::Point { .. })
    {
        return;
    }

    let raw_rgb = resolve_raw_rgb(ent, layer, inherited);
    let color = paper_color(raw_rgb, mono);
    let lw_mm = resolve_lineweight_mm(ent, layer, inherited);
    let ext = ent.common.extrusion;
    let ocs_tf = xform.compose(Transform2D::from_ocs_extrusion(ext));

    match &ent.kind {
        EntityKind::Line { start, end } => {
            let p0 = xform.apply(start.xy());
            let p1 = xform.apply(end.xy());
            if p0.is_finite() && p1.is_finite() {
                scene.bbox.expand(p0);
                scene.bbox.expand(p1);
                scene.polylines.push(PolylinePrim {
                    points: vec![p0, p1],
                    closed: false,
                    color,
                    lineweight_mm: lw_mm,
                });
            }
        }
        EntityKind::Point { location } => {
            let p = xform.apply(location.xy());
            if p.is_finite() {
                scene.bbox.expand(p);
                scene.points.push(PointPrim { pos: p, color });
            }
        }
        EntityKind::Circle { center, radius } => {
            if *radius > 0.0 && radius.is_finite() {
                let c = ocs_point_to_wcs_2d(*center, ext);
                let pts: Vec<Point2> = tessellate_circle(c, *radius, 48)
                    .into_iter()
                    .map(|p| xform.apply(p))
                    .filter(|p| p.is_finite())
                    .collect();
                if pts.len() >= 2 {
                    scene.bbox.expand_iter(pts.iter().copied());
                    scene.polylines.push(PolylinePrim {
                        points: pts,
                        closed: true,
                        color,
                        lineweight_mm: lw_mm,
                    });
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
                let pts: Vec<Point2> =
                    tessellate_arc(center.xy(), *radius, *start_deg, *end_deg, true)
                        .into_iter()
                        .map(|p| ocs_tf.apply(p))
                        .filter(|p| p.is_finite())
                        .collect();
                if pts.len() >= 2 {
                    scene.bbox.expand_iter(pts.iter().copied());
                    scene.polylines.push(PolylinePrim {
                        points: pts,
                        closed: false,
                        color,
                        lineweight_mm: lw_mm,
                    });
                }
            }
        }
        EntityKind::LwPolyline {
            vertices, closed, ..
        } => {
            if vertices.len() < 2 {
                return;
            }
            let n = vertices.len();
            let seg_count = if *closed { n } else { n - 1 };
            let mut local = Vec::with_capacity(n * 2);
            local.push(Point2::new(vertices[0].x, vertices[0].y));
            for i in 0..seg_count {
                let v1 = vertices[i];
                let v2 = vertices[(i + 1) % n];
                tessellate_bulge_segment(
                    Point2::new(v1.x, v1.y),
                    Point2::new(v2.x, v2.y),
                    v1.bulge,
                    &mut local,
                );
            }
            let pts: Vec<Point2> = local
                .into_iter()
                .map(|p| ocs_tf.apply(p))
                .filter(|p| p.is_finite())
                .collect();
            if pts.len() >= 2 {
                scene.bbox.expand_iter(pts.iter().copied());
                scene.polylines.push(PolylinePrim {
                    points: pts,
                    closed: *closed,
                    color,
                    lineweight_mm: lw_mm,
                });
            }
        }
        EntityKind::Polyline {
            vertices,
            closed,
            is_3d,
        } => {
            if vertices.len() < 2 {
                return;
            }
            let tf = if *is_3d { xform } else { ocs_tf };
            let n = vertices.len();
            let seg_count = if *closed { n } else { n - 1 };
            let mut local = Vec::with_capacity(n * 2);
            local.push(vertices[0].0.xy());
            for i in 0..seg_count {
                let (p1, b1) = vertices[i];
                let (p2, _) = vertices[(i + 1) % n];
                tessellate_bulge_segment(p1.xy(), p2.xy(), b1, &mut local);
            }
            let pts: Vec<Point2> = local
                .into_iter()
                .map(|p| tf.apply(p))
                .filter(|p| p.is_finite())
                .collect();
            if pts.len() >= 2 {
                scene.bbox.expand_iter(pts.iter().copied());
                scene.polylines.push(PolylinePrim {
                    points: pts,
                    closed: *closed,
                    color,
                    lineweight_mm: lw_mm,
                });
            }
        }
        EntityKind::Ellipse {
            center,
            major,
            ratio,
            start_param,
            end_param,
        } => {
            let pts: Vec<Point2> = tessellate_ellipse(
                center.xy(),
                major.xy(),
                *ratio,
                *start_param,
                *end_param,
                true,
            )
            .into_iter()
            .map(|p| xform.apply(p))
            .filter(|p| p.is_finite())
            .collect();
            if pts.len() >= 2 {
                scene.bbox.expand_iter(pts.iter().copied());
                let is_full = (end_param - start_param).abs() >= std::f64::consts::TAU - 1e-4;
                scene.polylines.push(PolylinePrim {
                    points: pts,
                    closed: is_full,
                    color,
                    lineweight_mm: lw_mm,
                });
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
            let c2: Vec<Point2> = control_points.iter().map(|p| p.xy()).collect();
            let f2: Vec<Point2> = fit_points.iter().map(|p| p.xy()).collect();
            let closed = (flags & 1) != 0;
            let pts: Vec<Point2> = tessellate_spline(*degree, knots, &c2, weights, &f2, closed)
                .into_iter()
                .map(|p| xform.apply(p))
                .filter(|p| p.is_finite())
                .collect();
            if pts.len() >= 2 {
                scene.bbox.expand_iter(pts.iter().copied());
                scene.polylines.push(PolylinePrim {
                    points: pts,
                    closed,
                    color,
                    lineweight_mm: lw_mm,
                });
            }
        }
        EntityKind::Solid { points, is_3dface } => {
            if points.len() < 3 {
                return;
            }
            let tf = if *is_3dface { xform } else { ocs_tf };
            let ordered: Vec<Point2> = if !is_3dface && points.len() >= 4 {
                // DXF SOLID/TRACE bow-tie order -> perimeter (0, 1, 3, 2)
                vec![
                    tf.apply(points[0].xy()),
                    tf.apply(points[1].xy()),
                    tf.apply(points[3].xy()),
                    tf.apply(points[2].xy()),
                ]
            } else {
                points.iter().map(|p| tf.apply(p.xy())).collect()
            };
            let pts: Vec<Point2> = ordered.into_iter().filter(|p| p.is_finite()).collect();
            if pts.len() >= 3 {
                scene.bbox.expand_iter(pts.iter().copied());
                if *is_3dface {
                    scene.polylines.push(PolylinePrim {
                        points: pts,
                        closed: true,
                        color,
                        lineweight_mm: lw_mm,
                    });
                } else {
                    scene.polygons.push(PolygonPrim {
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
            ..
        } => {
            let mut loops: Vec<Vec<Point2>> = Vec::new();
            for b in boundaries {
                let mut pts = Vec::new();
                match b {
                    HatchBoundary::Polyline { vertices, closed } => {
                        if vertices.len() < 2 {
                            continue;
                        }
                        let n = vertices.len();
                        let seg_count = if *closed { n } else { n - 1 };
                        pts.push(ocs_tf.apply(Point2::new(vertices[0].x, vertices[0].y)));
                        for i in 0..seg_count {
                            let v1 = vertices[i];
                            let v2 = vertices[(i + 1) % n];
                            let mut seg = Vec::new();
                            tessellate_bulge_segment(
                                Point2::new(v1.x, v1.y),
                                Point2::new(v2.x, v2.y),
                                v1.bulge,
                                &mut seg,
                            );
                            pts.extend(seg.into_iter().map(|p| ocs_tf.apply(p)));
                        }
                    }
                    HatchBoundary::Edges(edges) => {
                        for edge in edges {
                            match edge {
                                HatchEdge::Line { start, end } => {
                                    let s = ocs_tf.apply(*start);
                                    let e = ocs_tf.apply(*end);
                                    if pts.is_empty() {
                                        pts.push(s);
                                    }
                                    pts.push(e);
                                }
                                HatchEdge::Arc {
                                    center,
                                    radius,
                                    start_deg,
                                    end_deg,
                                    ccw,
                                } => {
                                    let arc = tessellate_arc(
                                        *center, *radius, *start_deg, *end_deg, *ccw,
                                    );
                                    for p in arc {
                                        pts.push(ocs_tf.apply(p));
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
                                    let el = tessellate_ellipse(
                                        *center,
                                        *major,
                                        *ratio,
                                        start_deg.to_radians(),
                                        end_deg.to_radians(),
                                        *ccw,
                                    );
                                    for p in el {
                                        pts.push(ocs_tf.apply(p));
                                    }
                                }
                                HatchEdge::Spline {
                                    degree,
                                    knots,
                                    control_points,
                                    weights,
                                    fit_points,
                                } => {
                                    let sp = tessellate_spline(
                                        *degree,
                                        knots,
                                        control_points,
                                        weights,
                                        fit_points,
                                        false,
                                    );
                                    for p in sp {
                                        pts.push(ocs_tf.apply(p));
                                    }
                                }
                            }
                        }
                    }
                }
                pts.retain(|p| p.is_finite());
                if pts.len() >= 2 {
                    scene.bbox.expand_iter(pts.iter().copied());
                    loops.push(pts);
                }
            }
            if !loops.is_empty() {
                if *solid_fill {
                    // Subtle alpha on solid fills so underlying wall/grid lines stay crisp
                    scene.polygons.push(PolygonPrim {
                        loops,
                        color,
                        alpha: 190,
                    });
                } else {
                    // Pattern hatch: light translucent wash + crisp boundary loop strokes
                    scene.polygons.push(PolygonPrim {
                        loops: loops.clone(),
                        color,
                        alpha: 42,
                    });
                    for lp in loops {
                        scene.polylines.push(PolylinePrim {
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
            rotation_deg,
            col_count,
            row_count,
            col_spacing,
            row_spacing,
            attribs,
            ..
        } => {
            if let Some(blk) = doc.find_block(block_name) {
                let key = blk.name.to_ascii_uppercase();
                if !visited.contains(&key) {
                    visited.push(key);
                    let child_inherited = InheritedProps {
                        block_layer: eff_layer_name.to_string(),
                        block_rgb: raw_rgb,
                        block_lw_mm: lw_mm,
                    };
                    let cols = (*col_count).clamp(1, 200);
                    let rows = (*row_count).clamp(1, 200);
                    let base = Transform2D::translate(-blk.base_point.x, -blk.base_point.y);
                    let sc = Transform2D::scale(*xscale, *yscale);
                    let rot = Transform2D::rotate_deg(*rotation_deg);
                    for r in 0..rows {
                        for c in 0..cols {
                            let gx = (c as f64) * col_spacing;
                            let gy = (r as f64) * row_spacing;
                            let grid = Transform2D::translate(gx, gy);
                            let ins = Transform2D::translate(insert.x, insert.y);
                            let child_tf = ocs_tf
                                .compose(ins)
                                .compose(rot)
                                .compose(grid)
                                .compose(sc)
                                .compose(base);
                            for child in &blk.entities {
                                emit_entity(
                                    doc,
                                    child,
                                    child_tf,
                                    &child_inherited,
                                    mono,
                                    visited,
                                    depth + 1,
                                    scene,
                                );
                            }
                        }
                    }
                    visited.pop();
                }
            }
            for attr in attribs {
                emit_entity(doc, attr, xform, inherited, mono, visited, depth + 1, scene);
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
        } => {
            if !block_name.is_empty() {
                if let Some(blk) = doc.find_block(block_name) {
                    let key = blk.name.to_ascii_uppercase();
                    if !visited.contains(&key) {
                        visited.push(key);
                        let child_inherited = InheritedProps {
                            block_layer: eff_layer_name.to_string(),
                            block_rgb: raw_rgb,
                            block_lw_mm: lw_mm,
                        };
                        for child in &blk.entities {
                            emit_entity(
                                doc,
                                child,
                                xform,
                                &child_inherited,
                                mono,
                                visited,
                                depth + 1,
                                scene,
                            );
                        }
                        visited.pop();
                        return;
                    }
                }
            }
            // Fallback geometry when anonymous *D block is absent
            let p_dim = xform.apply(defpoint.xy());
            let p_mid = xform.apply(text_midpoint.xy());
            if let (Some(p2), Some(p3)) = (defpoint2, defpoint3) {
                let w2 = xform.apply(p2.xy());
                let w3 = xform.apply(p3.xy());
                // Extension + dimension line approximation
                scene.bbox.expand(w2);
                scene.bbox.expand(w3);
                scene.bbox.expand(p_dim);
                scene.polylines.push(PolylinePrim {
                    points: vec![w2, p_dim],
                    closed: false,
                    color,
                    lineweight_mm: lw_mm,
                });
                scene.polylines.push(PolylinePrim {
                    points: vec![w3, p_dim],
                    closed: false,
                    color,
                    lineweight_mm: lw_mm,
                });
            }
            let label = if !text_override.is_empty() && text_override != "<>" {
                decode_dxf_text(text_override)
            } else if let Some(m) = measurement {
                format!("{m:.0}")
            } else {
                String::new()
            };
            if !label.is_empty() && p_mid.is_finite() {
                let h = 2.5 * xform.scale_approx().max(1e-3);
                scene.bbox.expand(p_mid);
                scene.texts.push(TextPrim {
                    lines: vec![label],
                    pos: p_mid,
                    height: h,
                    rotation_rad: xform.rotation_rad(),
                    width_factor: 1.0,
                    halign: TextHAlign::Center,
                    valign: TextVAlign::Middle,
                    color,
                });
            }
        }
        EntityKind::Text(td) => {
            emit_text_entity(td, ocs_tf, color, scene);
        }
        EntityKind::MText {
            text,
            insert,
            x_dir,
            height,
            rotation_deg,
            attachment,
            ..
        } => {
            let lines = clean_mtext(text);
            if lines.iter().all(|l| l.trim().is_empty()) {
                return;
            }
            let pos = xform.apply(insert.xy());
            if !pos.is_finite() {
                return;
            }
            let base_rot = if let Some(xd) = x_dir {
                if xd.x.hypot(xd.y) > 1e-9 {
                    xd.y.atan2(xd.x)
                } else {
                    rotation_deg.to_radians()
                }
            } else {
                rotation_deg.to_radians()
            };
            let rot = base_rot + xform.rotation_rad();
            let h = height.abs().max(0.1) * xform.scale_approx().max(1e-6);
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
            expand_text_bbox(&mut scene.bbox, pos, &lines, h, rot, 1.0, halign, valign);
            scene.texts.push(TextPrim {
                lines,
                pos,
                height: h,
                rotation_rad: rot,
                width_factor: 1.0,
                halign,
                valign,
                color,
            });
        }
        EntityKind::Leader { vertices } => {
            let pts: Vec<Point2> = vertices
                .iter()
                .map(|p| xform.apply(p.xy()))
                .filter(|p| p.is_finite())
                .collect();
            if pts.len() >= 2 {
                scene.bbox.expand_iter(pts.iter().copied());
                scene.polylines.push(PolylinePrim {
                    points: pts,
                    closed: false,
                    color,
                    lineweight_mm: lw_mm,
                });
            }
        }
        EntityKind::Viewport {
            center,
            width,
            height,
            id,
        } => {
            if *id != 1 && *width > 0.0 && *height > 0.0 {
                let hw = 0.5 * width;
                let hh = 0.5 * height;
                let pts = vec![
                    xform.apply(Point2::new(center.x - hw, center.y - hh)),
                    xform.apply(Point2::new(center.x + hw, center.y - hh)),
                    xform.apply(Point2::new(center.x + hw, center.y + hh)),
                    xform.apply(Point2::new(center.x - hw, center.y + hh)),
                ];
                scene.bbox.expand_iter(pts.iter().copied());
                scene.polylines.push(PolylinePrim {
                    points: pts,
                    closed: true,
                    color,
                    lineweight_mm: 0.15,
                });
            }
        }
        EntityKind::Other => {}
    }
}

fn emit_text_entity(td: &TextData, ocs_tf: Transform2D, color: [u8; 3], scene: &mut Scene) {
    let cleaned = decode_dxf_text(&td.text);
    if cleaned.trim().is_empty() {
        return;
    }
    let anchor = match td.align {
        Some(a) if td.halign != 0 || td.valign != 0 => a.xy(),
        _ => td.insert.xy(),
    };
    let pos = ocs_tf.apply(anchor);
    if !pos.is_finite() {
        return;
    }
    let h = td.height.abs().max(0.1) * ocs_tf.scale_approx().max(1e-6);
    let rot = td.rotation_deg.to_radians() + ocs_tf.rotation_rad();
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
    let wf = if td.width_factor > 1e-4 {
        td.width_factor.clamp(0.3, 3.0)
    } else {
        1.0
    };
    let lines = vec![cleaned];
    expand_text_bbox(&mut scene.bbox, pos, &lines, h, rot, wf, halign, valign);
    scene.texts.push(TextPrim {
        lines,
        pos,
        height: h,
        rotation_rad: rot,
        width_factor: wf,
        halign,
        valign,
        color,
    });
}

#[allow(clippy::too_many_arguments)]
fn expand_text_bbox(
    bbox: &mut BBox2D,
    pos: Point2,
    lines: &[String],
    height: f64,
    rot: f64,
    width_factor: f64,
    halign: TextHAlign,
    valign: TextVAlign,
) {
    let max_cols = lines
        .iter()
        .map(|l| {
            l.chars()
                .map(|c| if c.is_ascii() { 0.65 } else { 1.05 })
                .sum::<f64>()
        })
        .fold(0.0f64, f64::max);
    let total_w = max_cols * height * width_factor;
    let total_h = (lines.len().max(1) as f64) * height * 1.25;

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
    for (lx, ly) in [
        (x0, y0),
        (x0 + total_w, y0),
        (x0 + total_w, y0 + total_h),
        (x0, y0 + total_h),
    ] {
        bbox.expand(Point2::new(
            pos.x + lx * c - ly * s,
            pos.y + lx * s + ly * c,
        ));
    }
}
