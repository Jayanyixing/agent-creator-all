//! Anti-aliased white-paper PNG rasterizer powered by `tiny-skia` with strict
//! `tiny_skia::Mask` PaperSpace viewport clipping.

use std::path::Path;
use std::time::Instant;

use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Mask, Paint, PathBuilder, Pixmap, Stroke, Transform,
};

use crate::dxf::geom::Point2;
use crate::render::font::draw_text_pixmap;
use crate::render::scene::{PointPrim, PolygonPrim, PolylinePrim, Scene, TextPrim};

const SCAN_BANDS: usize = 64;
const MAX_STROKE_CHUNK_SEGS: usize = 512;

/// Estimate scanline active-edge complexity in O(E + SCAN_BANDS) across horizontal bands
/// so single-vertex bbox spikes cannot dilute dense narrow-strip edge concentrations.
fn estimate_band_scan_work(
    canvas_h: f32,
    pad_y: f32,
    edges: impl Iterator<Item = (f32, f32)>,
) -> u64 {
    let ch = canvas_h.max(1.0);
    let band_h = (ch / (SCAN_BANDS as f32)).max(1.0);
    let mut cross_diff = [0i64; SCAN_BANDS + 1];
    let mut dy_diff = [0.0_f64; SCAN_BANDS + 1];
    for (ya, yb) in edges {
        let y_lo = (ya.min(yb) - pad_y).clamp(0.0, ch);
        let y_hi = (ya.max(yb) + pad_y).clamp(0.0, ch);
        let dy = f64::from(y_hi - y_lo).max(0.5);
        let b0 = ((y_lo / band_h) as usize).min(SCAN_BANDS - 1);
        let b1 = ((y_hi / band_h) as usize).min(SCAN_BANDS - 1);
        cross_diff[b0] += 1;
        cross_diff[b1 + 1] -= 1;
        let share = dy / ((b1 - b0 + 1) as f64);
        dy_diff[b0] += share;
        dy_diff[b1 + 1] -= share;
    }
    let mut cur_cross = 0i64;
    let mut cur_dy = 0.0_f64;
    let mut scan_work = 0.0_f64;
    for b in 0..SCAN_BANDS {
        cur_cross += cross_diff[b];
        cur_dy += dy_diff[b];
        let c = cur_cross.max(0) as f64;
        let d = cur_dy.max(0.0);
        if c > 0.0 {
            let avg_active = (d / f64::from(band_h)).max(1.0);
            scan_work += d * (1.0 + avg_active) + c * c * 0.25;
        }
    }
    (scan_work.min(u64::MAX as f64) as u64).max(1)
}

struct RasterBudget {
    canvas_w: f32,
    canvas_h: f32,
    fill_pixels_left: u64,
    fill_edges_left: usize,
    fill_scan_work_left: u64,
    stroke_segs_left: usize,
    stroke_pixels_left: u64,
    stroke_scan_work_left: u64,
    text_pixels_left: u64,
    texts_left: usize,
    glyphs_left: usize,
    capped: bool,
    deadline: Option<Instant>,
}

impl RasterBudget {
    fn new(w_px: u32, h_px: u32, deadline: Option<Instant>) -> Self {
        Self {
            canvas_w: w_px as f32,
            canvas_h: h_px as f32,
            fill_pixels_left: 100_000_000,
            fill_edges_left: 100_000,
            fill_scan_work_left: 40_000_000,
            stroke_segs_left: 120_000,
            stroke_pixels_left: 150_000_000,
            stroke_scan_work_left: 60_000_000,
            text_pixels_left: 80_000_000,
            texts_left: 3_000,
            glyphs_left: 10_000,
            capped: false,
            deadline,
        }
    }

    fn check_deadline(&self) -> Result<(), String> {
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return Err("drawing_preview timed out during PNG rasterization".into());
        }
        Ok(())
    }
}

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
    budget: &mut RasterBudget,
) -> Result<(), String>
where
    F: Fn(Point2) -> (f32, f32),
{
    // 1. Filled polygons (SOLID / HATCH) drawn underneath linework
    for (idx, poly) in polygons.iter().enumerate() {
        if idx.is_multiple_of(16) {
            budget.check_deadline()?;
        }
        let mut loops_mapped: Vec<Vec<(f32, f32)>> = Vec::with_capacity(poly.loops.len());
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut poly_edges = 0usize;
        for lp in &poly.loops {
            let mapped: Vec<(f32, f32)> = lp
                .iter()
                .map(|&pt| map_pt(pt))
                .filter(|(x, y)| x.is_finite() && y.is_finite())
                .collect();
            if mapped.len() < 3 {
                continue;
            }
            poly_edges = poly_edges.saturating_add(mapped.len());
            if poly_edges > budget.fill_edges_left {
                budget.capped = true;
                break;
            }
            for &(x, y) in &mapped {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
            loops_mapped.push(mapped);
        }
        if poly_edges > budget.fill_edges_left {
            budget.capped = true;
            break;
        }
        if loops_mapped.is_empty() {
            continue;
        }
        let cx0 = min_x.clamp(0.0, budget.canvas_w);
        let cx1 = max_x.clamp(0.0, budget.canvas_w);
        let cy0 = min_y.clamp(0.0, budget.canvas_h);
        let cy1 = max_y.clamp(0.0, budget.canvas_h);
        let area = ((((cx1 - cx0).max(1.0) as f64) * ((cy1 - cy0).max(1.0) as f64)) as u64).max(1);
        let scan_work = estimate_band_scan_work(
            budget.canvas_h,
            0.0,
            loops_mapped.iter().flat_map(|mapped| {
                let n = mapped.len();
                (0..n).map(move |i| (mapped[i].1, mapped[(i + 1) % n].1))
            }),
        );
        if budget.fill_pixels_left < area
            || budget.fill_edges_left < poly_edges
            || budget.fill_scan_work_left < scan_work
        {
            budget.capped = true;
            break;
        }
        budget.fill_pixels_left -= area;
        budget.fill_edges_left -= poly_edges;
        budget.fill_scan_work_left -= scan_work;

        let mut pb = PathBuilder::new();
        for mapped in &loops_mapped {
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
    for (idx, pl) in polylines.iter().enumerate() {
        if idx.is_multiple_of(128) {
            budget.check_deadline()?;
        }
        let mapped: Vec<(f32, f32)> = pl
            .points
            .iter()
            .map(|&pt| map_pt(pt))
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .collect();
        if mapped.len() < 2 {
            continue;
        }
        let segs = mapped.len() - 1 + usize::from(pl.closed);
        if budget.stroke_segs_left < segs {
            budget.capped = true;
            break;
        }
        let sw = (base_px * (0.9 + pl.lineweight_mm * 2.6)).clamp(1.0, 5.0);
        let mut total_len = 0.0_f64;
        for i in 0..mapped.len() - 1 {
            let dx = f64::from(mapped[i + 1].0 - mapped[i].0);
            let dy = f64::from(mapped[i + 1].1 - mapped[i].1);
            total_len += dx
                .hypot(dy)
                .min(f64::from(budget.canvas_w + budget.canvas_h));
        }
        if pl.closed {
            let last = mapped[mapped.len() - 1];
            let first = mapped[0];
            total_len += f64::from(first.0 - last.0)
                .hypot(f64::from(first.1 - last.1))
                .min(f64::from(budget.canvas_w + budget.canvas_h));
        }
        let stroke_px = (total_len * f64::from(sw)).max(segs as f64) as u64;
        let close_edge = pl.closed.then(|| (mapped[mapped.len() - 1].1, mapped[0].1));
        let stroke_scan_work = estimate_band_scan_work(
            budget.canvas_h,
            sw,
            (0..mapped.len() - 1)
                .map(|i| (mapped[i].1, mapped[i + 1].1))
                .chain(close_edge),
        );
        if budget.stroke_pixels_left < stroke_px.max(1)
            || budget.stroke_scan_work_left < stroke_scan_work
        {
            budget.capped = true;
            break;
        }
        budget.stroke_pixels_left -= stroke_px.max(1);
        budget.stroke_scan_work_left -= stroke_scan_work;
        budget.stroke_segs_left -= segs;

        let mut paint = Paint::default();
        paint.set_color_rgba8(pl.color[0], pl.color[1], pl.color[2], 255);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: sw,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        // Stroke in bounded chunks so tiny-skia never runs quadratic active-edge
        // sorts across tens of thousands of segments and deadlines stay responsive.
        let mut start = 0usize;
        while start + 1 < mapped.len() {
            budget.check_deadline()?;
            let end = (start + MAX_STROKE_CHUNK_SEGS).min(mapped.len() - 1);
            let mut pb = PathBuilder::new();
            let (x0, y0) = mapped[start];
            pb.move_to(x0, y0);
            for &(x, y) in &mapped[start + 1..=end] {
                pb.line_to(x, y);
            }
            if pl.closed && end == mapped.len() - 1 {
                if start == 0 {
                    pb.close();
                } else {
                    pb.line_to(mapped[0].0, mapped[0].1);
                }
            }
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), clip_mask);
            }
            start = end;
        }
    }

    // 3. Points (small crisp cross markers)
    for pt in points {
        let (x, y) = map_pt(pt.pos);
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        if budget.stroke_segs_left < 2 {
            budget.capped = true;
            break;
        }
        budget.stroke_segs_left -= 2;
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
    for (idx, txt) in texts.iter().enumerate() {
        if idx.is_multiple_of(32) {
            budget.check_deadline()?;
        }
        let (px, py) = map_pt(txt.pos);
        let h_px = (txt.height * scale) as f32;
        if !px.is_finite() || !py.is_finite() || !h_px.is_finite() || h_px <= 0.0 {
            continue;
        }
        let glyph_count: usize = txt
            .lines
            .iter()
            .map(|l| l.chars().count())
            .sum::<usize>()
            .max(1);
        if budget.texts_left == 0 || budget.glyphs_left < glyph_count {
            budget.capped = true;
            break;
        }
        let max_chars = txt
            .lines
            .iter()
            .map(|l| l.chars().count())
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        let wf = (txt.width_factor as f32).abs().clamp(0.1, 10.0);
        let est_w = (max_chars * h_px * wf * 0.7).min(budget.canvas_w).max(4.0);
        let est_h = ((txt.lines.len().max(1) as f32) * h_px * 1.35)
            .min(budget.canvas_h)
            .max(4.0);
        let h_cost = f64::from(h_px.clamp(8.0, 2000.0));
        let glyph_work =
            ((glyph_count as f64) * h_cost * (h_cost * 0.5)).min(u64::MAX as f64) as u64;
        let est_area = (((est_w as f64) * (est_h as f64)) as u64)
            .max(glyph_work)
            .max(64);
        if let Some(rem) = budget.text_pixels_left.checked_sub(est_area) {
            budget.text_pixels_left = rem;
            budget.texts_left -= 1;
            budget.glyphs_left -= glyph_count;
        } else {
            budget.capped = true;
            break;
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
    Ok(())
}

/// Render a `Scene` to a PNG byte buffer with crisp white background, returning `(bytes, raster_capped)`.
pub fn render_scene_png_bytes_checked(
    scene: &Scene,
    width_in: f64,
    height_in: f64,
    dpi: u32,
) -> Result<(Vec<u8>, bool), String> {
    render_scene_png_bytes_with_deadline(scene, width_in, height_in, dpi, None)
}

fn render_scene_png_bytes_with_deadline(
    scene: &Scene,
    width_in: f64,
    height_in: f64,
    dpi: u32,
    deadline: Option<Instant>,
) -> Result<(Vec<u8>, bool), String> {
    let w_px = ((width_in.max(1.0) * (dpi.max(24) as f64)).round() as u32).clamp(64, 8192);
    let h_px = ((height_in.max(1.0) * (dpi.max(24) as f64)).round() as u32).clamp(64, 8192);

    let mut pixmap = Pixmap::new(w_px, h_px)
        .ok_or_else(|| format!("Failed to allocate {w_px}x{h_px} pixmap"))?;
    pixmap.fill(Color::WHITE);

    if !scene.bbox.has_data {
        return pixmap
            .encode_png()
            .map(|b| (b, false))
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
    let mut raster_budget = RasterBudget::new(w_px, h_px, deadline);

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
            &mut raster_budget,
        )?;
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
        &mut raster_budget,
    )?;

    raster_budget.check_deadline()?;
    let bytes = pixmap
        .encode_png()
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok((bytes, raster_budget.capped))
}

/// Render a `Scene` to a PNG byte buffer with crisp white background.
#[allow(dead_code)]
pub fn render_scene_png_bytes(
    scene: &Scene,
    width_in: f64,
    height_in: f64,
    dpi: u32,
) -> Result<Vec<u8>, String> {
    render_scene_png_bytes_checked(scene, width_in, height_in, dpi).map(|(b, _)| b)
}

/// Render and atomically write a PNG file to `out_path`, returning `(written_path, raster_capped)`.
pub fn render_scene_png_file_checked(
    scene: &Scene,
    out_path: &Path,
    width_in: f64,
    height_in: f64,
    dpi: u32,
    deadline: Option<Instant>,
) -> Result<(String, bool), String> {
    let (bytes, capped) =
        render_scene_png_bytes_with_deadline(scene, width_in, height_in, dpi, deadline)?;
    if deadline.is_some_and(|d| Instant::now() >= d) {
        return Err("drawing_preview timed out before writing PNG".into());
    }
    let path = crate::accore::atomic_write_bytes_raw(out_path, &bytes)?;
    Ok((path, capped))
}

/// Render and atomically write a PNG file to `out_path`.
#[allow(dead_code)]
pub fn render_scene_png_file(
    scene: &Scene,
    out_path: &Path,
    width_in: f64,
    height_in: f64,
    dpi: u32,
) -> Result<String, String> {
    render_scene_png_file_checked(scene, out_path, width_in, height_in, dpi, None).map(|(p, _)| p)
}
