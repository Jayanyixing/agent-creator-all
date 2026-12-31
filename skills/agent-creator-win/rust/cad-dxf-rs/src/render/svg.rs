//! Clean scaled vector SVG white-paper DXF renderer with `stroke_px` scaling and strict
//! PaperSpace `<clipPath>` viewport clipping (port of `render.py`).

use std::fmt::Write as _;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

use regex::Regex;

use crate::dxf::colors::{rgb_to_hex, PAPER_HEX};
use crate::dxf::geom::Point2;
use crate::render::scene::{
    PointPrim, PolygonPrim, PolylinePrim, Scene, TextHAlign, TextPrim, TextVAlign,
};

const MAX_SVG_BYTES: usize = 16 * 1024 * 1024;

fn is_valid_xml_char(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\r' | '\u{0020}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}'
    )
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if !is_valid_xml_char(ch) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Exact port of `render.py`'s `_display_stroke(svg, stroke_px, display_px)`,
/// restricted strictly to `style="..."` attributes so `<text>` content is never mutated.
pub fn apply_display_stroke(svg: &str, stroke_px: f64, display_px: f64) -> String {
    if stroke_px <= 0.0 || display_px <= 0.0 {
        return svg.to_string();
    }
    static VB_RE: OnceLock<Regex> = OnceLock::new();
    static STYLE_RE: OnceLock<Regex> = OnceLock::new();
    static SW_RE: OnceLock<Regex> = OnceLock::new();
    let vb_re = VB_RE.get_or_init(|| Regex::new(r#"viewBox="0 0 ([\d.]+)"#).unwrap());
    let style_re = STYLE_RE.get_or_init(|| Regex::new(r#"style="([^"]*)""#).unwrap());
    let sw_re = SW_RE.get_or_init(|| Regex::new(r"stroke-width:\s*([\d.]+)").unwrap());

    let Some(vb_cap) = vb_re.captures(svg) else {
        return svg.to_string();
    };
    let Ok(vb_w) = vb_cap[1].parse::<f64>() else {
        return svg.to_string();
    };
    if !vb_w.is_finite() || vb_w <= 0.0 {
        return svg.to_string();
    }

    let mut min_w = f64::INFINITY;
    for style_cap in style_re.captures_iter(svg) {
        for cap in sw_re.captures_iter(&style_cap[1]) {
            if let Ok(w) = cap[1].parse::<f64>() {
                if w > 0.0 && w < min_w {
                    min_w = w;
                }
            }
        }
    }
    if !min_w.is_finite() || min_w <= 0.0 {
        return svg.to_string();
    }

    let factor = (stroke_px * vb_w / display_px) / min_w;
    if !factor.is_finite() || factor <= 0.0 {
        return svg.to_string();
    }
    style_re
        .replace_all(svg, |scaps: &regex::Captures<'_>| {
            let replaced = sw_re.replace_all(&scaps[1], |caps: &regex::Captures<'_>| {
                let w = caps[1].parse::<f64>().unwrap_or(min_w);
                let scaled = w * factor;
                let safe = if scaled.is_finite() {
                    scaled.max(1e-8)
                } else {
                    vb_w.max(1e-8)
                };
                format!("stroke-width: {safe:.8}")
            });
            format!(r#"style="{replaced}""#)
        })
        .into_owned()
}

#[allow(clippy::too_many_arguments)]
fn write_svg_primitives<F>(
    svg: &mut String,
    indent: &str,
    polygons: &[PolygonPrim],
    polylines: &[PolylinePrim],
    points: &[PointPrim],
    texts: &[TextPrim],
    pr: f64,
    svg_scale: f64,
    map_pt: &F,
    max_bytes: usize,
    capped: &mut bool,
    deadline: Option<Instant>,
) -> Result<(), String>
where
    F: Fn(Point2) -> (f64, f64),
{
    let check_deadline = |ops: usize| -> Result<(), String> {
        if ops.is_multiple_of(512) && deadline.is_some_and(|d| Instant::now() >= d) {
            return Err("drawing_preview timed out during SVG generation".into());
        }
        Ok(())
    };

    // 1. Filled polygons
    for (idx, poly) in polygons.iter().enumerate() {
        check_deadline(idx)?;
        if *capped || svg.len() >= max_bytes {
            *capped = true;
            return Ok(());
        }
        let mut d = String::new();
        for lp in &poly.loops {
            if lp.len() < 3 {
                continue;
            }
            let mapped: Vec<(f64, f64)> = lp
                .iter()
                .map(|&pt| map_pt(pt))
                .filter(|(x, y)| x.is_finite() && y.is_finite())
                .collect();
            if mapped.len() < 3 {
                continue;
            }
            let (x0, y0) = mapped[0];
            let _ = write!(d, "M {x0:.3} {y0:.3} ");
            for &(x, y) in &mapped[1..] {
                let _ = write!(d, "L {x:.3} {y:.3} ");
                if svg.len().saturating_add(d.len()).saturating_add(256) > max_bytes {
                    *capped = true;
                    return Ok(());
                }
            }
            d.push_str("Z ");
        }
        if !d.is_empty() {
            if svg.len().saturating_add(d.len()).saturating_add(256) > max_bytes {
                *capped = true;
                return Ok(());
            }
            let hex = rgb_to_hex(poly.color);
            let opacity = (poly.alpha as f64) / 255.0;
            let _ = writeln!(
                svg,
                r#"{indent}<path d="{}" fill="{hex}" fill-opacity="{opacity:.2}" fill-rule="evenodd" stroke="none" />"#,
                d.trim_end()
            );
        }
    }

    // 2. Polylines
    for (idx, pl) in polylines.iter().enumerate() {
        check_deadline(idx)?;
        if *capped || svg.len() >= max_bytes {
            *capped = true;
            return Ok(());
        }
        if pl.points.len() < 2 {
            continue;
        }
        let mapped: Vec<(f64, f64)> = pl
            .points
            .iter()
            .map(|&pt| map_pt(pt))
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .collect();
        if mapped.len() < 2 {
            continue;
        }
        let mut d = String::new();
        let (x0, y0) = mapped[0];
        let _ = write!(d, "M {x0:.3} {y0:.3}");
        for &(x, y) in &mapped[1..] {
            let _ = write!(d, " L {x:.3} {y:.3}");
            if svg.len().saturating_add(d.len()).saturating_add(256) > max_bytes {
                *capped = true;
                return Ok(());
            }
        }
        if pl.closed {
            d.push_str(" Z");
        }
        if svg.len().saturating_add(d.len()).saturating_add(256) > max_bytes {
            *capped = true;
            return Ok(());
        }
        let hex = rgb_to_hex(pl.color);
        let sw = (pl.lineweight_mm as f64).max(0.05);
        let _ = writeln!(
            svg,
            r#"{indent}<path d="{d}" fill="none" style="stroke: {hex}; stroke-width: {sw:.3}; stroke-linecap: round; stroke-linejoin: round;" />"#
        );
    }

    // 3. Points
    for (idx, pt) in points.iter().enumerate() {
        check_deadline(idx)?;
        if *capped || svg.len() >= max_bytes {
            *capped = true;
            return Ok(());
        }
        let (x, y) = map_pt(pt.pos);
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        let hex = rgb_to_hex(pt.color);
        let _ = writeln!(
            svg,
            r#"{indent}<path d="M {:.3} {:.3} L {:.3} {:.3} M {:.3} {:.3} L {:.3} {:.3}" fill="none" style="stroke: {hex}; stroke-width: 0.180;" />"#,
            x - pr,
            y,
            x + pr,
            y,
            x,
            y - pr,
            x,
            y + pr
        );
    }

    // 4. Texts
    for (idx, txt) in texts.iter().enumerate() {
        check_deadline(idx)?;
        if *capped || svg.len() >= max_bytes {
            *capped = true;
            return Ok(());
        }
        let (x, y) = map_pt(txt.pos);
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        let hex = rgb_to_hex(txt.color);
        let anchor = match txt.halign {
            TextHAlign::Left => "start",
            TextHAlign::Center => "middle",
            TextHAlign::Right => "end",
        };
        let baseline = match txt.valign {
            TextVAlign::Top => "hanging",
            TextVAlign::Middle => "central",
            TextVAlign::Bottom | TextVAlign::Baseline => "alphabetic",
        };
        let rot_deg = -txt.rotation_rad.to_degrees();
        let scaled_h = txt.height * svg_scale;
        let line_step = scaled_h * 1.35;
        if !scaled_h.is_finite() || !line_step.is_finite() {
            continue;
        }
        let extra_lines = txt.lines.len().saturating_sub(1);
        let block_offset = if extra_lines == 0 {
            0.0
        } else {
            let align_scale = match txt.valign {
                TextVAlign::Middle => -0.5,
                TextVAlign::Bottom => -1.0,
                TextVAlign::Top | TextVAlign::Baseline => 0.0,
            };
            align_scale * (extra_lines as f64) * line_step
        };
        if !block_offset.is_finite() {
            continue;
        }
        // Browser fonts can have different advances from the PNG backend.
        // Force two-point labels to the exact projected length in SVG.
        let (width_factor, length_attr) = if let Some(w) = txt.fitted_width {
            (
                w.signum(),
                format!(
                    r#" textLength="{:.6}" lengthAdjust="spacingAndGlyphs""#,
                    (w * svg_scale).abs()
                ),
            )
        } else {
            (txt.width_factor, String::new())
        };
        let tf_attr = if (width_factor - 1.0).abs() > 1e-6 {
            format!(
                r#" transform="translate({x:.3} {y:.3}) rotate({rot_deg:.4}) scale({:.6} 1) translate({:.3} {:.3})""#,
                width_factor, -x, -y
            )
        } else if rot_deg.abs() > 1e-3 {
            format!(r#" transform="rotate({rot_deg:.2} {x:.3} {y:.3})""#)
        } else {
            String::new()
        };

        for (li, line) in txt.lines.iter().enumerate() {
            if line.is_empty() {
                continue;
            }
            let ly = if li == 0 {
                y + block_offset
            } else {
                y + block_offset + (li as f64) * line_step
            };
            if !ly.is_finite() {
                continue;
            }
            let escaped = xml_escape(line);
            if svg.len().saturating_add(escaped.len()).saturating_add(512) > max_bytes {
                *capped = true;
                return Ok(());
            }
            let _ = writeln!(
                svg,
                r#"{indent}<text x="{x:.3}" y="{ly:.3}" fill="{hex}" font-size="{scaled_h:.3}" font-family="Arial Unicode MS, PingFang SC, Helvetica, sans-serif" text-anchor="{anchor}" dominant-baseline="{baseline}"{length_attr}{tf_attr}>{escaped}</text>"#,
            );
        }
    }
    Ok(())
}

fn svg_viewbox_params(scene: &Scene) -> Result<(f64, f64, f64, f64, f64, f64), String> {
    let bounds = super::font::preview_bounds(scene);
    if !bounds.has_data {
        return Ok((297.0, 210.0, 0.0, 210.0, 10.0, 1.0));
    }
    let raw_sx = (bounds.max_x - bounds.min_x).max(0.0);
    let raw_sy = (bounds.max_y - bounds.min_y).max(0.0);
    let raw_span = raw_sx.max(raw_sy);
    let (sx, sy, pad, svg_scale) = if raw_span > 0.0 && raw_span < 1.0 {
        let sx = raw_sx.max(raw_span * 0.1);
        let sy = raw_sy.max(raw_span * 0.1);
        let pad = raw_span * 0.05;
        let vb_max = (sx + 2.0 * pad).max(sy + 2.0 * pad);
        let scale = if vb_max > 0.0 { 1000.0 / vb_max } else { 1.0 };
        (sx * scale, sy * scale, pad * scale, scale)
    } else if raw_span > 1e7 && raw_span.is_finite() {
        let scale = 10_000.0 / raw_span;
        let sx = (raw_sx * scale).max(1.0);
        let sy = (raw_sy * scale).max(1.0);
        let pad = sx.max(sy) * 0.015;
        (sx, sy, pad, scale)
    } else {
        let sx = raw_sx.max(1.0);
        let sy = raw_sy.max(1.0);
        let pad = sx.max(sy) * 0.015 + 1.0;
        (sx, sy, pad, 1.0)
    };
    let vb_w = sx + 2.0 * pad;
    let vb_h = sy + 2.0 * pad;
    if !(bounds.min_x.is_finite()
        && bounds.max_x.is_finite()
        && bounds.min_y.is_finite()
        && bounds.max_y.is_finite()
        && sx.is_finite()
        && sy.is_finite()
        && pad.is_finite()
        && svg_scale.is_finite()
        && vb_w.is_finite()
        && vb_h.is_finite())
    {
        return Err("Drawing coordinates exceed finite SVG viewBox bounds".into());
    }
    Ok((vb_w, vb_h, bounds.min_x, bounds.max_y, pad, svg_scale))
}

fn render_scene_svg_string_inner(
    scene: &Scene,
    stroke_px: f64,
    display_px: f64,
    deadline: Option<Instant>,
) -> Result<(String, bool), String> {
    let (vb_w, vb_h, min_x, max_y, pad, svg_scale) =
        svg_viewbox_params(scene).unwrap_or((297.0, 210.0, 0.0, 210.0, 10.0, 1.0));

    let map_pt = |p: Point2| -> (f64, f64) {
        (
            pad + (p.x - min_x) * svg_scale,
            pad + (max_y - p.y) * svg_scale,
        )
    };
    let pr = (vb_w.max(vb_h) * 0.002).max(0.5);

    let vp_prims: usize = scene
        .viewports
        .iter()
        .map(|v| v.polylines.len() + v.polygons.len() + v.texts.len())
        .sum();
    let est_cap = 1024usize
        .saturating_add(
            scene
                .polylines
                .len()
                .saturating_add(vp_prims)
                .saturating_mul(96),
        )
        .saturating_add(scene.polygons.len().saturating_mul(128))
        .saturating_add(scene.texts.len().saturating_mul(128))
        .min(MAX_SVG_BYTES);
    let mut svg = String::with_capacity(est_cap);
    let _ = writeln!(svg, r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {vb_w:.3} {vb_h:.3}" width="{vb_w:.3}" height="{vb_h:.3}">"#
    );

    if !scene.viewports.is_empty() {
        let _ = writeln!(svg, "  <defs>");
        for vp in &scene.viewports {
            let (x0, y0) = map_pt(Point2::new(vp.clip_rect.min_x, vp.clip_rect.max_y));
            let (x1, y1) = map_pt(Point2::new(vp.clip_rect.max_x, vp.clip_rect.min_y));
            let w = (x1 - x0).max(0.0);
            let h = (y1 - y0).max(0.0);
            let id = xml_escape(&vp.id_label);
            let _ = writeln!(
                svg,
                r#"    <clipPath id="{id}"><rect x="{x0:.3}" y="{y0:.3}" width="{w:.3}" height="{h:.3}" /></clipPath>"#
            );
        }
        let _ = writeln!(svg, "  </defs>");
    }

    let _ = writeln!(
        svg,
        r#"  <rect x="0" y="0" width="{vb_w:.3}" height="{vb_h:.3}" fill="{PAPER_HEX}" />"#
    );

    let mut svg_capped = false;

    // 1. Projected PaperSpace active VIEWPORT contents (strictly clipped via <clipPath>)
    for vp in &scene.viewports {
        if svg_capped {
            break;
        }
        let id = xml_escape(&vp.id_label);
        let _ = writeln!(svg, r#"  <g clip-path="url(#{id})">"#);
        write_svg_primitives(
            &mut svg,
            "    ",
            &vp.polygons,
            &vp.polylines,
            &vp.points,
            &vp.texts,
            pr,
            svg_scale,
            &map_pt,
            MAX_SVG_BYTES,
            &mut svg_capped,
            deadline,
        )?;
        let _ = writeln!(svg, "  </g>");
    }

    // 2. Layout foreground geometry (ModelSpace or PaperSpace frames/titleblocks/annotations)
    if !svg_capped {
        write_svg_primitives(
            &mut svg,
            "  ",
            &scene.polygons,
            &scene.polylines,
            &scene.points,
            &scene.texts,
            pr,
            svg_scale,
            &map_pt,
            MAX_SVG_BYTES,
            &mut svg_capped,
            deadline,
        )?;
    }

    svg.push_str("</svg>\n");

    if deadline.is_some_and(|d| Instant::now() >= d) {
        return Err("drawing_preview timed out during SVG generation".into());
    }

    let final_svg = if stroke_px > 0.0 {
        apply_display_stroke(&svg, stroke_px, display_px)
    } else {
        svg
    };
    Ok((final_svg, svg_capped))
}

/// Render a `Scene` into a clean standalone SVG document string.
pub fn render_scene_svg_string(scene: &Scene, stroke_px: f64, display_px: f64) -> String {
    render_scene_svg_string_inner(scene, stroke_px, display_px, None)
        .map(|(s, _)| s)
        .unwrap_or_default()
}

/// Render and atomically write an SVG file to `out_path`, returning `(written_path, svg_capped)`.
pub fn render_scene_svg_file_checked(
    scene: &Scene,
    out_path: &Path,
    stroke_px: f64,
    display_px: f64,
    deadline: Option<Instant>,
) -> Result<(String, bool), String> {
    svg_viewbox_params(scene)?;
    let (svg, capped) = render_scene_svg_string_inner(scene, stroke_px, display_px, deadline)?;
    if deadline.is_some_and(|d| Instant::now() >= d) {
        return Err("drawing_preview timed out before writing SVG".into());
    }
    let written = crate::accore::atomic_write_bytes_raw(out_path, svg.as_bytes())?;
    Ok((written, capped))
}

/// Render and atomically write an SVG file to `out_path`.
#[allow(dead_code)]
pub fn render_scene_svg_file(
    scene: &Scene,
    out_path: &Path,
    stroke_px: f64,
    display_px: f64,
) -> Result<String, String> {
    render_scene_svg_file_checked(scene, out_path, stroke_px, display_px, None).map(|(p, _)| p)
}
