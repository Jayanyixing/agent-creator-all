//! Outline glyph rendering via OS system fonts (`ttf-parser`) with a built-in
//! ASCII vector stroke fallback so labels and CJK text always render cleanly on white paper.

use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use tiny_skia::{FillRule, Mask, Paint, PathBuilder, Pixmap, Stroke, Transform};
use ttf_parser::{Face, OutlineBuilder};

use crate::dxf::geom::Point2;
use crate::dxf::summary::BBox2D;
use crate::render::scene::{Scene, TextHAlign, TextVAlign};

struct CachedFont {
    data: Vec<u8>,
    face_index: u32,
}

fn system_font() -> Option<&'static CachedFont> {
    static FONT: OnceLock<Option<CachedFont>> = OnceLock::new();
    FONT.get_or_init(|| {
        // Priority order: full Latin + CJK Unicode font first, then CJK/Latin system fonts.
        let mut candidates: Vec<(PathBuf, u32)> = Vec::new();
        #[cfg(windows)]
        {
            let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
            let fonts_dir = PathBuf::from(windir).join("Fonts");
            for &(name, idx) in &[
                ("msyh.ttc", 0u32),
                ("simhei.ttf", 0),
                ("simsun.ttc", 0),
                ("arial.ttf", 0),
                ("segoeui.ttf", 0),
            ] {
                candidates.push((fonts_dir.join(name), idx));
            }
        }
        for &(path, idx) in &[
            // Windows explicit fallback paths
            (r"C:\Windows\Fonts\msyh.ttc", 0u32),
            (r"C:\Windows\Fonts\simhei.ttf", 0),
            (r"C:\Windows\Fonts\simsun.ttc", 0),
            (r"C:\Windows\Fonts\arial.ttf", 0),
            (r"C:\Windows\Fonts\segoeui.ttf", 0),
            // macOS system fonts
            ("/System/Library/Fonts/Supplemental/Arial Unicode.ttf", 0),
            ("/Library/Fonts/Arial Unicode.ttf", 0),
            ("/System/Library/Fonts/STHeiti Light.ttc", 0),
            ("/System/Library/Fonts/STHeiti Medium.ttc", 0),
            ("/System/Library/Fonts/Supplemental/Arial.ttf", 0),
            ("/System/Library/Fonts/Helvetica.ttc", 0),
            // Linux system fonts
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
            ("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
            (
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                0,
            ),
        ] {
            candidates.push((PathBuf::from(path), idx));
        }
        for (path, idx) in candidates {
            if let Ok(data) = fs::read(&path) {
                if Face::parse(&data, idx).is_ok() {
                    return Some(CachedFont {
                        data,
                        face_index: idx,
                    });
                }
            }
        }
        None
    })
    .as_ref()
}

fn glyph_advance(face: Option<&Face<'_>>, ch: char) -> f64 {
    let Some(face) = face else { return 0.78 };
    let upem = f64::from(face.units_per_em().max(1));
    face.glyph_index(ch)
        .map(|gid| {
            f64::from(face.glyph_hor_advance(gid).unwrap_or((upem * 0.6) as u16)) / (upem * 0.72)
        })
        .unwrap_or(0.6)
}

/// Widest line measured in DXF cap heights using the same face as PNG.
pub(super) fn text_advance(lines: &[String]) -> f64 {
    let face = system_font().and_then(|cf| Face::parse(&cf.data, cf.face_index).ok());
    lines
        .iter()
        .map(|line| {
            line.chars()
                .map(|ch| glyph_advance(face.as_ref(), ch))
                .sum()
        })
        .fold(0.0, f64::max)
}

/// Keep paragraph breaks, prefer word boundaries and also handle unspaced CJK.
/// A box narrower than a single glyph must still consume at least one character.
pub(super) fn wrap_mtext(lines: &[String], width: f64) -> Vec<String> {
    let face = system_font().and_then(|cf| Face::parse(&cf.data, cf.face_index).ok());
    let mut result = Vec::new();
    for line in lines {
        let mut rest = line.as_str();
        loop {
            let mut advance = 0.0;
            let mut space = None;
            let mut end = rest.len();
            for (i, ch) in rest.char_indices() {
                if i > 0 && ch.is_whitespace() {
                    space = Some(i);
                }
                advance += glyph_advance(face.as_ref(), ch);
                if i > 0 && advance > width {
                    end = space.unwrap_or(i);
                    break;
                }
            }
            result.push(rest[..end].to_owned());
            rest = rest[end..].trim_start();
            if rest.is_empty() {
                break;
            }
        }
    }
    result
}

/// DXF text height is a cap height, not an ink limit. Keep the reported
/// geometry and viewport clips unchanged; expand only the output frame.
pub(super) fn preview_bounds(scene: &Scene) -> BBox2D {
    let mut bounds = scene.bbox;
    if scene.texts.is_empty() {
        return bounds;
    }
    let face = system_font().and_then(|cf| Face::parse(&cf.data, cf.face_index).ok());
    let upem = face
        .as_ref()
        .map(|f| f64::from(f.units_per_em().max(1)))
        .unwrap_or(1000.0);
    let mut glyph_cache: std::collections::HashMap<char, (f64, Option<ttf_parser::Rect>)> =
        std::collections::HashMap::new();
    for t in &scene.texts {
        let (sin, cos) = t.rotation_rad.sin_cos();
        let point =
            |x: f64, y: f64| Point2::new(t.pos.x + x * cos - y * sin, t.pos.y + x * sin + y * cos);
        let h = t.height;
        let step = 1.35 * h;
        if !h.is_finite() || h <= 0.0 || !step.is_finite() {
            continue;
        }
        let extra = t.lines.len().saturating_sub(1);
        let block = if extra == 0 {
            h
        } else {
            h + extra as f64 * step
        };
        if !block.is_finite() {
            continue;
        }
        let top = match t.valign {
            TextVAlign::Baseline | TextVAlign::Bottom => block,
            TextVAlign::Middle => 0.5 * block,
            TextVAlign::Top => 0.0,
        };
        let unit = h / (0.72 * upem);
        for (i, line) in t.lines.iter().enumerate() {
            let baseline = top - h - i as f64 * step;
            let mut ink = BBox2D::default();
            let mut x = 0.;
            for ch in line.chars() {
                if let Some(f) = &face {
                    let (adv, rect) = *glyph_cache.entry(ch).or_insert_with(|| {
                        if let Some(gid) = f.glyph_index(ch) {
                            let adv_v =
                                f64::from(f.glyph_hor_advance(gid).unwrap_or((upem * 0.6) as u16))
                                    / (upem * 0.72);
                            (adv_v, f.glyph_bounding_box(gid))
                        } else {
                            (0.6, None)
                        }
                    });
                    if let Some(b) = rect {
                        let corner = |dx: i16, dy: i16| {
                            Point2::new(
                                x + f64::from(dx) * unit * t.width_factor,
                                baseline + f64::from(dy) * unit,
                            )
                        };
                        ink.expand(corner(b.x_min, b.y_min));
                        ink.expand(corner(b.x_max, b.y_max));
                    }
                    x += adv * h * t.width_factor;
                } else {
                    // The built-in strokes extend half a pen beyond their endpoints.
                    ink.expand(Point2::new(x, baseline - 0.06 * h));
                    ink.expand(Point2::new(
                        x + 0.62 * h * t.width_factor,
                        baseline + 1.06 * h,
                    ));
                    x += 0.78 * h * t.width_factor;
                }
            }
            if ink.has_data {
                let shift = match t.halign {
                    TextHAlign::Left => 0.,
                    TextHAlign::Center => -0.5 * x,
                    TextHAlign::Right => -x,
                };
                for dx in [ink.min_x, ink.max_x] {
                    for dy in [ink.min_y, ink.max_y] {
                        bounds.expand(point(dx + shift, dy));
                    }
                }
            }
        }
    }
    bounds
}

struct SkiaOutlineBuilder {
    pb: PathBuilder,
    scale_x: f32,
    scale_y: f32,
    offset_x: f32,
    offset_y: f32,
}

impl OutlineBuilder for SkiaOutlineBuilder {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(
            self.offset_x + x * self.scale_x,
            self.offset_y - y * self.scale_y,
        );
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(
            self.offset_x + x * self.scale_x,
            self.offset_y - y * self.scale_y,
        );
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.pb.quad_to(
            self.offset_x + x1 * self.scale_x,
            self.offset_y - y1 * self.scale_y,
            self.offset_x + x * self.scale_x,
            self.offset_y - y * self.scale_y,
        );
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.pb.cubic_to(
            self.offset_x + x1 * self.scale_x,
            self.offset_y - y1 * self.scale_y,
            self.offset_x + x2 * self.scale_x,
            self.offset_y - y2 * self.scale_y,
            self.offset_x + x * self.scale_x,
            self.offset_y - y * self.scale_y,
        );
    }

    fn close(&mut self) {
        self.pb.close();
    }
}

/// Draw multi-line text onto `pixmap` at pixel coordinates `(px, py)` with height in pixels
/// and CCW DXF rotation angle `rotation_rad` (mapped to screen Y-down clockwise `-rotation_rad`).
#[allow(clippy::too_many_arguments)]
pub fn draw_text_pixmap(
    pixmap: &mut Pixmap,
    lines: &[String],
    px: f32,
    py: f32,
    height_px: f32,
    rotation_rad: f32,
    width_factor: f32,
    halign: TextHAlign,
    valign: TextVAlign,
    color: [u8; 3],
    clip_mask: Option<&Mask>,
) {
    if lines.is_empty() || height_px < 1.2 {
        return;
    }
    let clamped_h = height_px.clamp(3.0, 2000.0);
    let line_step = clamped_h * 1.35;

    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], 255);
    paint.anti_alias = true;

    // Screen transform: translate to (px, py) then rotate by -rotation_rad (DXF CCW -> screen Y-down)
    let rot_deg = -rotation_rad.to_degrees();
    let text_tf = Transform::from_translate(px, py).pre_rotate(rot_deg);

    if let Some(cf) = system_font() {
        if let Ok(face) = Face::parse(&cf.data, cf.face_index) {
            let upem = face.units_per_em().max(1) as f32;
            // Scale so cap-height (~0.72 * em) matches DXF text height
            let font_scale = (clamped_h / 0.72) / upem;
            let scale_x = font_scale * width_factor;
            let scale_y = font_scale;

            let total_block_h = if lines.len() <= 1 {
                clamped_h
            } else {
                clamped_h + ((lines.len() - 1) as f32) * line_step
            };
            // Baseline Y of the first line in text-local Y-down coordinates
            let first_baseline_y = match valign {
                TextVAlign::Baseline | TextVAlign::Bottom => {
                    -((lines.len().saturating_sub(1)) as f32) * line_step
                }
                TextVAlign::Middle => -0.5 * total_block_h + clamped_h,
                TextVAlign::Top => clamped_h,
            };

            for (li, line) in lines.iter().enumerate() {
                if line.is_empty() {
                    continue;
                }
                // Measure line advance
                let mut total_adv = 0.0f32;
                for ch in line.chars() {
                    if let Some(gid) = face.glyph_index(ch) {
                        total_adv += face.glyph_hor_advance(gid).unwrap_or((upem * 0.6) as u16)
                            as f32
                            * scale_x;
                    } else {
                        total_adv += clamped_h * 0.6 * width_factor;
                    }
                }

                let mut cursor_x = match halign {
                    TextHAlign::Left => 0.0,
                    TextHAlign::Center => -0.5 * total_adv,
                    TextHAlign::Right => -total_adv,
                };
                let baseline_y = first_baseline_y + (li as f32) * line_step;

                let mut builder = SkiaOutlineBuilder {
                    pb: PathBuilder::new(),
                    scale_x,
                    scale_y,
                    offset_x: cursor_x,
                    offset_y: baseline_y,
                };
                let mut batch_glyphs = 0usize;

                for ch in line.chars() {
                    builder.offset_x = cursor_x;
                    if let Some(gid) = face.glyph_index(ch) {
                        let _ = face.outline_glyph(gid, &mut builder);
                        cursor_x += face.glyph_hor_advance(gid).unwrap_or((upem * 0.6) as u16)
                            as f32
                            * scale_x;
                        batch_glyphs += 1;
                        if batch_glyphs >= 16 {
                            let pb = std::mem::replace(&mut builder.pb, PathBuilder::new());
                            if let Some(path) = pb.finish() {
                                pixmap.fill_path(
                                    &path,
                                    &paint,
                                    FillRule::Winding,
                                    text_tf,
                                    clip_mask,
                                );
                            }
                            batch_glyphs = 0;
                        }
                    } else {
                        cursor_x += clamped_h * 0.6 * width_factor;
                    }
                }

                if let Some(path) = builder.pb.finish() {
                    pixmap.fill_path(&path, &paint, FillRule::Winding, text_tf, clip_mask);
                }
            }
            return;
        }
    }

    // Fallback: built-in lightweight vector stroke font (guarantees visible labels without system fonts)
    draw_stroke_fallback(
        pixmap,
        lines,
        clamped_h,
        width_factor,
        halign,
        valign,
        text_tf,
        &paint,
        clip_mask,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_stroke_fallback(
    pixmap: &mut Pixmap,
    lines: &[String],
    h: f32,
    wf: f32,
    halign: TextHAlign,
    valign: TextVAlign,
    text_tf: Transform,
    paint: &Paint<'_>,
    clip_mask: Option<&Mask>,
) {
    let char_w = h * 0.62 * wf;
    let step_x = h * 0.78 * wf;
    let line_step = h * 1.35;
    let total_h = h + ((lines.len().saturating_sub(1)) as f32) * line_step;
    let first_baseline = match valign {
        TextVAlign::Baseline | TextVAlign::Bottom => {
            -((lines.len().saturating_sub(1)) as f32) * line_step
        }
        TextVAlign::Middle => -0.5 * total_h + h,
        TextVAlign::Top => h,
    };

    let mut pb = PathBuilder::new();
    for (li, line) in lines.iter().enumerate() {
        let w_line = (line.chars().count() as f32) * step_x;
        let start_x = match halign {
            TextHAlign::Left => 0.0,
            TextHAlign::Center => -0.5 * w_line,
            TextHAlign::Right => -w_line,
        };
        let by = first_baseline + (li as f32) * line_step;

        for (ci, ch) in line.chars().enumerate() {
            let x0 = start_x + (ci as f32) * step_x;
            let segs = fallback_glyph_segments(ch.to_ascii_uppercase());
            for &(ax, ay, bx, by_n) in segs {
                pb.move_to(x0 + ax * char_w, by - ay * h);
                pb.line_to(x0 + bx * char_w, by - by_n * h);
            }
        }
    }

    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width: (h * 0.11).max(1.0),
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, paint, &stroke, text_tf, clip_mask);
    }
}

/// Minimal normalized [0..1]x[0..1] stroke segments for fallback ASCII text.
fn fallback_glyph_segments(ch: char) -> &'static [(f32, f32, f32, f32)] {
    match ch {
        '0' => &[
            (0.1, 0.0, 0.9, 0.0),
            (0.9, 0.0, 0.9, 1.0),
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.0),
            (0.1, 0.1, 0.9, 0.9),
        ],
        '1' => &[
            (0.5, 0.0, 0.5, 1.0),
            (0.2, 0.8, 0.5, 1.0),
            (0.2, 0.0, 0.8, 0.0),
        ],
        '2' => &[
            (0.1, 1.0, 0.9, 1.0),
            (0.9, 1.0, 0.9, 0.5),
            (0.9, 0.5, 0.1, 0.5),
            (0.1, 0.5, 0.1, 0.0),
            (0.1, 0.0, 0.9, 0.0),
        ],
        '3' => &[
            (0.1, 1.0, 0.9, 1.0),
            (0.9, 1.0, 0.9, 0.0),
            (0.9, 0.0, 0.1, 0.0),
            (0.2, 0.5, 0.9, 0.5),
        ],
        '4' => &[
            (0.1, 1.0, 0.1, 0.5),
            (0.1, 0.5, 0.9, 0.5),
            (0.8, 1.0, 0.8, 0.0),
        ],
        '5' => &[
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.5),
            (0.1, 0.5, 0.9, 0.5),
            (0.9, 0.5, 0.9, 0.0),
            (0.9, 0.0, 0.1, 0.0),
        ],
        '6' => &[
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.0),
            (0.1, 0.0, 0.9, 0.0),
            (0.9, 0.0, 0.9, 0.5),
            (0.9, 0.5, 0.1, 0.5),
        ],
        '7' => &[(0.1, 1.0, 0.9, 1.0), (0.9, 1.0, 0.3, 0.0)],
        '8' => &[
            (0.1, 0.0, 0.9, 0.0),
            (0.9, 0.0, 0.9, 1.0),
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.0),
            (0.1, 0.5, 0.9, 0.5),
        ],
        '9' => &[
            (0.1, 0.0, 0.9, 0.0),
            (0.9, 0.0, 0.9, 1.0),
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.5),
            (0.1, 0.5, 0.9, 0.5),
        ],
        'A' => &[
            (0.0, 0.0, 0.5, 1.0),
            (0.5, 1.0, 1.0, 0.0),
            (0.2, 0.4, 0.8, 0.4),
        ],
        'B' => &[
            (0.1, 0.0, 0.1, 1.0),
            (0.1, 1.0, 0.8, 1.0),
            (0.8, 1.0, 0.8, 0.55),
            (0.1, 0.55, 0.85, 0.55),
            (0.85, 0.55, 0.85, 0.0),
            (0.1, 0.0, 0.85, 0.0),
        ],
        'C' => &[
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.0),
            (0.1, 0.0, 0.9, 0.0),
        ],
        'D' => &[
            (0.1, 0.0, 0.1, 1.0),
            (0.1, 1.0, 0.7, 1.0),
            (0.7, 1.0, 0.9, 0.8),
            (0.9, 0.8, 0.9, 0.2),
            (0.9, 0.2, 0.7, 0.0),
            (0.7, 0.0, 0.1, 0.0),
        ],
        'E' => &[
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.0),
            (0.1, 0.0, 0.9, 0.0),
            (0.1, 0.5, 0.7, 0.5),
        ],
        'F' => &[
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.0),
            (0.1, 0.5, 0.7, 0.5),
        ],
        'G' => &[
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.0),
            (0.1, 0.0, 0.9, 0.0),
            (0.9, 0.0, 0.9, 0.5),
            (0.5, 0.5, 0.9, 0.5),
        ],
        'H' => &[
            (0.1, 0.0, 0.1, 1.0),
            (0.9, 0.0, 0.9, 1.0),
            (0.1, 0.5, 0.9, 0.5),
        ],
        'I' => &[
            (0.2, 1.0, 0.8, 1.0),
            (0.5, 1.0, 0.5, 0.0),
            (0.2, 0.0, 0.8, 0.0),
        ],
        'J' => &[
            (0.2, 1.0, 0.9, 1.0),
            (0.7, 1.0, 0.7, 0.1),
            (0.7, 0.1, 0.4, 0.0),
            (0.4, 0.0, 0.1, 0.2),
        ],
        'K' => &[
            (0.1, 0.0, 0.1, 1.0),
            (0.9, 1.0, 0.1, 0.5),
            (0.1, 0.5, 0.9, 0.0),
        ],
        'L' => &[(0.1, 1.0, 0.1, 0.0), (0.1, 0.0, 0.9, 0.0)],
        'M' => &[
            (0.0, 0.0, 0.0, 1.0),
            (0.0, 1.0, 0.5, 0.4),
            (0.5, 0.4, 1.0, 1.0),
            (1.0, 1.0, 1.0, 0.0),
        ],
        'N' => &[
            (0.1, 0.0, 0.1, 1.0),
            (0.1, 1.0, 0.9, 0.0),
            (0.9, 0.0, 0.9, 1.0),
        ],
        'O' => &[
            (0.1, 0.0, 0.9, 0.0),
            (0.9, 0.0, 0.9, 1.0),
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.0),
        ],
        'P' => &[
            (0.1, 0.0, 0.1, 1.0),
            (0.1, 1.0, 0.9, 1.0),
            (0.9, 1.0, 0.9, 0.5),
            (0.9, 0.5, 0.1, 0.5),
        ],
        'Q' => &[
            (0.1, 0.0, 0.9, 0.0),
            (0.9, 0.0, 0.9, 1.0),
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.0),
            (0.6, 0.3, 1.0, -0.1),
        ],
        'R' => &[
            (0.1, 0.0, 0.1, 1.0),
            (0.1, 1.0, 0.9, 1.0),
            (0.9, 1.0, 0.9, 0.5),
            (0.9, 0.5, 0.1, 0.5),
            (0.4, 0.5, 0.9, 0.0),
        ],
        'S' => &[
            (0.9, 1.0, 0.1, 1.0),
            (0.1, 1.0, 0.1, 0.5),
            (0.1, 0.5, 0.9, 0.5),
            (0.9, 0.5, 0.9, 0.0),
            (0.9, 0.0, 0.1, 0.0),
        ],
        'T' => &[(0.0, 1.0, 1.0, 1.0), (0.5, 1.0, 0.5, 0.0)],
        'U' => &[
            (0.1, 1.0, 0.1, 0.0),
            (0.1, 0.0, 0.9, 0.0),
            (0.9, 0.0, 0.9, 1.0),
        ],
        'V' => &[(0.0, 1.0, 0.5, 0.0), (0.5, 0.0, 1.0, 1.0)],
        'W' => &[
            (0.0, 1.0, 0.25, 0.0),
            (0.25, 0.0, 0.5, 0.6),
            (0.5, 0.6, 0.75, 0.0),
            (0.75, 0.0, 1.0, 1.0),
        ],
        'X' => &[(0.1, 1.0, 0.9, 0.0), (0.1, 0.0, 0.9, 1.0)],
        'Y' => &[
            (0.0, 1.0, 0.5, 0.5),
            (1.0, 1.0, 0.5, 0.5),
            (0.5, 0.5, 0.5, 0.0),
        ],
        'Z' => &[
            (0.1, 1.0, 0.9, 1.0),
            (0.9, 1.0, 0.1, 0.0),
            (0.1, 0.0, 0.9, 0.0),
        ],
        '-' => &[(0.1, 0.5, 0.9, 0.5)],
        '+' => &[(0.1, 0.5, 0.9, 0.5), (0.5, 0.1, 0.5, 0.9)],
        '.' => &[(0.4, 0.0, 0.6, 0.0), (0.4, 0.1, 0.6, 0.1)],
        '/' => &[(0.1, 0.0, 0.9, 1.0)],
        ':' => &[(0.45, 0.25, 0.55, 0.25), (0.45, 0.75, 0.55, 0.75)],
        ' ' => &[],
        _ => &[
            (0.15, 0.05, 0.85, 0.05),
            (0.85, 0.05, 0.85, 0.95),
            (0.85, 0.95, 0.15, 0.95),
            (0.15, 0.95, 0.15, 0.05),
        ],
    }
}
