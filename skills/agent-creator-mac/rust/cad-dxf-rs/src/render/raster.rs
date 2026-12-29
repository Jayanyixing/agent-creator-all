//! Anti-aliased white-paper PNG rasterizer powered by `tiny-skia` with strict
//! `tiny_skia::Mask` PaperSpace viewport clipping.

use std::path::Path;

use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Mask, Paint, PathBuilder, Pixmap, Stroke, Transform,
};

use crate::dxf::geom::Point2;
use crate::render::font::draw_text_pixmap;
use crate::render::scene::{PointPrim, PolygonPrim, PolylinePrim, Scene, TextPrim};

#[allow(clippy::too_many_arguments)]
fn rasterize_primitives<F>(
    pixmap: &mut Pixmap,
    polygons: &[PolygonPrim],
    polylines: &[PolylinePrim],
    points: &[PointPrim],
    texts: &[TextPrim],
    map_pt: &F,
    scale: f64,
    base_px: f32,
    mark_r: f32,
    clip_mask: Option<&Mask>,
) where
    F: Fn(Point2) -> (f32, f32),
{
    // 1. Filled polygons (SOLID / HATCH) drawn underneath linework
    for poly in polygons {
        let mut pb = PathBuilder::new();
        for lp in &poly.loops {
            let mapped: Vec<(f32, f32)> = lp
                .iter()
                .map(|&pt| map_pt(pt))
                .filter(|(x, y)| x.is_finite() && y.is_finite())
                .collect();
            if mapped.len() < 3 {
                continue;
            }
            let (x0, y0) = mapped[0];
            pb.move_to(x0, y0);
            for &(x, y) in &mapped[1..] {
                pb.line_to(x, y);
            }
            pb.close();
        }
        if let Some(path) = pb.finish() {
            let mut paint = Paint::default();
            paint.set_color_rgba8(poly.color[0], poly.color[1], poly.color[2], poly.alpha);
            paint.anti_alias = true;
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::EvenOdd,
                Transform::identity(),
                clip_mask,
            );
        }
    }

    // 2. Linework polylines (LINE, LWPOLYLINE, POLYLINE, CIRCLE, ARC, ELLIPSE, SPLINE, etc.)
    for pl in polylines {
        let mapped: Vec<(f32, f32)> = pl
            .points
            .iter()
            .map(|&pt| map_pt(pt))
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .collect();
        if mapped.len() < 2 {
            continue;
        }
        let mut pb = PathBuilder::new();
        let (x0, y0) = mapped[0];
        pb.move_to(x0, y0);
        for &(x, y) in &mapped[1..] {
            pb.line_to(x, y);
        }
        if pl.closed {
            pb.close();
        }
        if let Some(path) = pb.finish() {
            let mut paint = Paint::default();
            paint.set_color_rgba8(pl.color[0], pl.color[1], pl.color[2], 255);
            paint.anti_alias = true;
            // Scale stroke width subtly by DXF lineweight while keeping fine lines crisp (~1.1-3.2px)
            let sw = (base_px * (0.9 + pl.lineweight_mm * 2.6)).clamp(1.0, 5.0);
            let stroke = Stroke {
                width: sw,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), clip_mask);
        }
    }

    // 3. Points (small crisp cross markers)
    for pt in points {
        let (x, y) = map_pt(pt.pos);
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(x - mark_r, y);
        pb.line_to(x + mark_r, y);
        pb.move_to(x, y - mark_r);
        pb.line_to(x, y + mark_r);
        if let Some(path) = pb.finish() {
            let mut paint = Paint::default();
            paint.set_color_rgba8(pt.color[0], pt.color[1], pt.color[2], 255);
            paint.anti_alias = true;
            let stroke = Stroke {
                width: 1.2 * base_px,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), clip_mask);
        }
    }

    // 4. Texts (TEXT / MTEXT / ATTRIB / DIMENSION labels)
    for txt in texts {
        let (px, py) = map_pt(txt.pos);
        let h_px = (txt.height * scale) as f32;
        if !px.is_finite() || !py.is_finite() || !h_px.is_finite() || h_px <= 0.0 {
            continue;
        }
        draw_text_pixmap(
            pixmap,
            &txt.lines,
            px,
            py,
            h_px,
            txt.rotation_rad as f32,
            txt.width_factor as f32,
            txt.halign,
            txt.valign,
            txt.color,
            clip_mask,
        );
    }
}

/// Render a `Scene` to a PNG byte buffer with crisp white background.
pub fn render_scene_png_bytes(
    scene: &Scene,
    width_in: f64,
    height_in: f64,
    dpi: u32,
) -> Result<Vec<u8>, String> {
    let w_px = ((width_in.max(1.0) * (dpi.max(24) as f64)).round() as u32).clamp(64, 8192);
    let h_px = ((height_in.max(1.0) * (dpi.max(24) as f64)).round() as u32).clamp(64, 8192);

    let mut pixmap = Pixmap::new(w_px, h_px)
        .ok_or_else(|| format!("Failed to allocate {w_px}x{h_px} pixmap"))?;
    pixmap.fill(Color::WHITE);

    if !scene.bbox.has_data {
        return pixmap
            .encode_png()
            .map_err(|e| format!("PNG encode failed: {e}"));
    }

    let bounds = super::font::preview_bounds(scene);
    let min_x = bounds.min_x;
    let min_y = bounds.min_y;
    let span_x = (bounds.max_x - min_x).max(1e-6);
    let span_y = (bounds.max_y - min_y).max(1e-6);
    if !(min_x.is_finite()
        && min_y.is_finite()
        && bounds.max_x.is_finite()
        && bounds.max_y.is_finite()
        && span_x.is_finite()
        && span_y.is_finite())
    {
        return Err("Drawing coordinates exceed finite PNG preview bounds".into());
    }

    let pad_px = (w_px.min(h_px) as f64 * 0.035).clamp(8.0, 96.0);
    let usable_w = ((w_px as f64) - 2.0 * pad_px).max(1.0);
    let usable_h = ((h_px as f64) - 2.0 * pad_px).max(1.0);
    let scale = (usable_w / span_x).min(usable_h / span_y);
    if !scale.is_finite() || scale <= 0.0 {
        return Err("Drawing coordinates exceed finite PNG preview scale".into());
    }

    let drawn_w = span_x * scale;
    let drawn_h = span_y * scale;
    let offset_x = pad_px + 0.5 * (usable_w - drawn_w);
    let offset_y = pad_px + 0.5 * (usable_h - drawn_h);

    let map_pt = |p: Point2| -> (f32, f32) {
        let sx = (offset_x + (p.x - min_x) * scale) as f32;
        let sy = (offset_y + (bounds.max_y - p.y) * scale) as f32;
        (sx, sy)
    };

    let base_px = ((dpi as f32) / 150.0).clamp(0.75, 2.5);
    let mark_r = (2.5 * base_px).max(2.0);

    // 1. Projected PaperSpace active VIEWPORT contents (strictly clipped via a single reused tiny_skia::Mask)
    let mut reusable_mask: Option<Mask> = None;
    let mut active_rect: Option<(usize, usize, usize, usize)> = None;
    let w_usize = w_px as usize;
    let h_usize = h_px as usize;
    for vp in &scene.viewports {
        if vp.polygons.is_empty()
            && vp.polylines.is_empty()
            && vp.points.is_empty()
            && vp.texts.is_empty()
        {
            continue;
        }
        let (x0, y0) = map_pt(Point2::new(vp.clip_rect.min_x, vp.clip_rect.max_y));
        let (x1, y1) = map_pt(Point2::new(vp.clip_rect.max_x, vp.clip_rect.min_y));
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            continue;
        }
        let ix0 = (x0.min(x1).max(0.0).round() as usize).min(w_usize);
        let ix1 = (x0.max(x1).max(0.0).round() as usize).min(w_usize);
        let iy0 = (y0.min(y1).max(0.0).round() as usize).min(h_usize);
        let iy1 = (y0.max(y1).max(0.0).round() as usize).min(h_usize);
        if ix0 >= ix1 || iy0 >= iy1 {
            continue;
        }
        let clip_mask = match reusable_mask.as_mut() {
            Some(m) => m,
            None => {
                let m = Mask::new(w_px, h_px).ok_or_else(|| {
                    format!("Failed to allocate {w_px}x{h_px} viewport clip mask")
                })?;
                reusable_mask.insert(m)
            }
        };
        let cur_rect = (ix0, iy0, ix1, iy1);
        if active_rect != Some(cur_rect) {
            let data = clip_mask.data_mut();
            if let Some((px0, py0, px1, py1)) = active_rect {
                for row in py0..py1 {
                    let base = row * w_usize;
                    data[base + px0..base + px1].fill(0);
                }
            }
            for row in iy0..iy1 {
                let base = row * w_usize;
                data[base + ix0..base + ix1].fill(255);
            }
            active_rect = Some(cur_rect);
        }
        rasterize_primitives(
            &mut pixmap,
            &vp.polygons,
            &vp.polylines,
            &vp.points,
            &vp.texts,
            &map_pt,
            scale,
            base_px,
            mark_r,
            Some(clip_mask),
        );
    }

    // 2. Layout foreground geometry (ModelSpace or PaperSpace frames/titleblocks/annotations)
    rasterize_primitives(
        &mut pixmap,
        &scene.polygons,
        &scene.polylines,
        &scene.points,
        &scene.texts,
        &map_pt,
        scale,
        base_px,
        mark_r,
        None,
    );

    pixmap
        .encode_png()
        .map_err(|e| format!("PNG encode failed: {e}"))
}

/// Render and atomically write a PNG file to `out_path`.
pub fn render_scene_png_file(
    scene: &Scene,
    out_path: &Path,
    width_in: f64,
    height_in: f64,
    dpi: u32,
) -> Result<String, String> {
    let bytes = render_scene_png_bytes(scene, width_in, height_in, dpi)?;
    crate::accore::atomic_write_bytes_raw(out_path, &bytes)
}
