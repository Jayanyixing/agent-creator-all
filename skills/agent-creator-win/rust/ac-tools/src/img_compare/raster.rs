use super::{metrics, read_file, Mask, Matrix, Pair, Result, Size, NAMES};
use image::{DynamicImage, ImageFormat, ImageReader};
use rayon::prelude::*;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{BufWriter, Cursor, Write},
    path::Path,
    sync::OnceLock,
};

pub(super) struct Image {
    pub size: Size,
    pixels: Vec<u8>,
}

impl Image {
    pub fn pixels(&self) -> &[[u8; 4]] {
        self.pixels.as_chunks::<4>().0
    }
}

const MAX_SIDE: usize = 65_535;
const MAX_PIXELS: usize = 100_000_000;

fn check_size([w, h]: Size) -> Result<()> {
    if w == 0
        || h == 0
        || w > MAX_SIDE
        || h > MAX_SIDE
        || w.checked_mul(h).is_none_or(|n| n > MAX_PIXELS)
    {
        return Err(format!("Invalid or oversized image canvas: {w}x{h} (limit {MAX_SIDE} per side and {MAX_PIXELS} pixels)"));
    }
    Ok(())
}

pub(super) fn output_sizes([w, h]: Size) -> Result<[Size; 2]> {
    // Check the operands first, so even a size near usize::MAX cannot
    // overflow the frame/header arithmetic. Check the actual allocations too.
    check_size([w, h])?;
    let overlay = [w, h + 24];
    let side = [2 * w + 8, h + 48];
    check_size(overlay).map_err(|e| format!("overlay.png: {e}"))?;
    check_size(side).map_err(|e| format!("side_by_side.png: {e}"))?;
    Ok([overlay, side])
}

fn image_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE as u32);
    limits.max_image_height = Some(MAX_SIDE as u32);
    // 100 million 16-bit RGBA pixels need 800,000,000 bytes, plus decoder
    // scratch space. This budget is per decoder, not an eager allocation.
    limits.max_alloc = Some(1024 * 1024 * 1024);
    limits
}

// The decoder may return pixels after an incomplete scan. Walk JPEG markers
// across all single/progressive scans (skipping length-prefixed APP/COM/etc.
// segments and byte-stuffed entropy data) to a genuine top-level EOI (0xFF 0xD9).
fn jpeg_complete(bytes: &[u8]) -> bool {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return false;
    }
    let mut pos = 2usize;
    let mut saw_sos = false;
    while pos < bytes.len() {
        if bytes[pos] != 0xff {
            return false;
        }
        while pos < bytes.len() && bytes[pos] == 0xff {
            pos += 1;
        }
        let Some(&marker) = bytes.get(pos) else {
            return false;
        };
        pos += 1;
        match marker {
            0xd9 => return saw_sos,
            0x01 | 0xd0..=0xd8 => {}
            0xda => {
                let Some(len) = bytes.get(pos..pos + 2) else {
                    return false;
                };
                let size = u16::from_be_bytes([len[0], len[1]]) as usize;
                if size < 2 || pos + size > bytes.len() {
                    return false;
                }
                pos += size;
                saw_sos = true;
                let mut found_next = false;
                while pos < bytes.len() {
                    if bytes[pos] != 0xff {
                        pos += 1;
                        continue;
                    }
                    let marker_start = pos;
                    while pos < bytes.len() && bytes[pos] == 0xff {
                        pos += 1;
                    }
                    let Some(&next) = bytes.get(pos) else {
                        return false;
                    };
                    if next == 0x00 || (0xd0..=0xd7).contains(&next) {
                        pos += 1;
                        continue;
                    }
                    pos = marker_start;
                    found_next = true;
                    break;
                }
                if !found_next {
                    return false;
                }
            }
            _ => {
                let Some(len) = bytes.get(pos..pos + 2) else {
                    return false;
                };
                let size = u16::from_be_bytes([len[0], len[1]]) as usize;
                if size < 2 || pos + size > bytes.len() {
                    return false;
                }
                pos += size;
            }
        }
    }
    false
}

pub(super) struct Source<'a> {
    bytes: Vec<u8>,
    path: &'a Path,
    format: ImageFormat,
    pub size: Size,
}

fn png_complete(bytes: &[u8]) -> bool {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    const IEND_CHUNK: &[u8; 12] = b"\x00\x00\x00\x00IEND\xaeB\x60\x82";
    if !bytes.starts_with(SIG) {
        return false;
    }
    let mut pos = SIG.len();
    while pos < bytes.len() {
        if bytes.len() - pos < 12 {
            return false;
        }
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let ctype = &bytes[pos + 4..pos + 8];
        let next = match pos.checked_add(12).and_then(|v| v.checked_add(len)) {
            Some(n) if n <= bytes.len() => n,
            _ => return false,
        };
        if ctype == b"IEND" {
            return len == 0 && &bytes[pos..next] == IEND_CHUNK;
        }
        pos = next;
    }
    false
}

impl<'a> Source<'a> {
    pub fn open(path: &'a Path) -> Result<Self> {
        let bytes = read_file(path)?;
        let err = |e: image::ImageError| format!("{}: {e}", path.display());
        let format = image::guess_format(&bytes).map_err(err)?;
        if format == ImageFormat::Png && !png_complete(&bytes) {
            return Err(format!("Truncated PNG: {}", path.display()));
        }
        if format == ImageFormat::Jpeg && !jpeg_complete(&bytes) {
            return Err(format!("Truncated JPEG: {}", path.display()));
        }
        let mut reader = ImageReader::with_format(Cursor::new(bytes.as_slice()), format);
        // The PNG reader validates these dimensions before allocating scanlines.
        reader.limits(image_limits());
        let (w, h) = reader.into_dimensions().map_err(err)?;
        let size = [w as usize, h as usize];
        check_size(size)?;
        Ok(Self {
            bytes,
            path,
            format,
            size,
        })
    }

    pub fn decode(self) -> Result<Image> {
        self.decode_pixels(false)
    }

    pub fn decode_mask(self) -> Result<Image> {
        self.decode_pixels(true)
    }

    fn decode_pixels(self, external_mask: bool) -> Result<Image> {
        // PNG decoding expands a tRNS key to alpha. Only the original
        // grayscale format uses Pillow's I;16 label rule, not true gray+alpha.
        let gray_png_mask = external_mask
            && self.format == ImageFormat::Png
            && png::Decoder::new(self.bytes.as_slice())
                .read_header_info()
                .is_ok_and(|info| info.color_type == png::ColorType::Grayscale);
        let mut reader = ImageReader::with_format(Cursor::new(self.bytes), self.format);
        reader.limits(image_limits());
        let img = reader
            .decode()
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        let size = self.size;
        let label = |gray: u16| {
            let v = gray.min(255) as u8;
            [v, v, v, 255]
        };
        let pixels = match img {
            // Legacy Pillow I;16 -> L masks use the original sample > 127,
            // including 0/255 labels stored in a 16-bit container. Actual
            // source images use the full range for both display and HSV.
            DynamicImage::ImageLuma16(buf) if external_mask => {
                buf.pixels().flat_map(|p| label(p[0])).collect()
            }
            DynamicImage::ImageLumaA16(buf) if gray_png_mask => {
                buf.pixels().flat_map(|p| label(p[0])).collect()
            }
            other => other.into_rgba8().into_raw(),
        };
        Ok(Image { size, pixels })
    }
}

// Match OpenCV's 8-bit RGB2HSV fixed-point conversion, including its
// pre-rounded reciprocals. Rounding continuous HSV at the end differs on ties.
pub(super) fn hsv([r, g, b, _]: [u8; 4]) -> [u8; 3] {
    static TABLE: OnceLock<[(i32, i32); 256]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        std::array::from_fn(|n| {
            if n == 0 {
                (0, 0)
            } else {
                let x = 4096. / n as f64;
                (
                    (255. * x).round_ties_even() as i32,
                    (30. * x).round_ties_even() as i32,
                )
            }
        })
    });
    let (r, g, b) = (r as i32, g as i32, b as i32);
    let v = r.max(g).max(b);
    let d = v - r.min(g).min(b);
    let s = (d * table[v as usize].0 + 2048) >> 12;
    let numerator = if v == r {
        g - b
    } else if v == g {
        b - r + 2 * d
    } else {
        r - g + 4 * d
    };
    let hue = (numerator * table[d as usize].1 + 2048) >> 12;
    [hue.rem_euclid(180) as u8, s as u8, v as u8]
}

pub(super) fn fit_mask(
    mask: &Mask,
    [w, h]: Size,
    [dw, dh]: Size,
    resize: bool,
    [a, b, c, d]: [f64; 4],
) -> Mask {
    let src = mask.as_deref()?;
    let (x0, x1) = ((a * w as f64) as usize, (c * w as f64).ceil() as usize);
    let (y0, y1) = ((b * h as f64) as usize, (d * h as f64).ceil() as usize);
    if (x0, y0, x1, y1) == (0, 0, dw, dh) && [w, h] == [dw, dh] {
        return mask.clone();
    }
    let mut dst = vec![0; dw * dh];
    let sx = 1. / (dw as f64 / w as f64);
    let sy = 1. / (dh as f64 / h as f64);
    dst.par_chunks_mut(dw).enumerate().for_each(|(j, row)| {
        let y = if resize { (j as f64 * sy) as usize } else { j };
        if y < y0 || y >= y1 {
            return;
        }
        if !resize || w == dw {
            row[x0..x1].copy_from_slice(&src[y * w + x0..y * w + x1]);
            return;
        }
        for (i, out) in row.iter_mut().enumerate() {
            let x = (i as f64 * sx) as usize;
            if x >= x0 && x < x1 {
                *out = src[y * w + x];
            }
        }
    });
    Some(dst.into())
}

// WarpAffine uses 10 fractional bits for its inverse map; linear sampling
// additionally quantizes the fractional pixel into 32 bins. Out-of-canvas
// contributions are transparent black.
fn affine_axis(len: usize, s: f64, t: f64, linear: bool) -> Vec<i64> {
    let inv = (1. / (s * s)) * s;
    // An unrepresentable source coordinate is outside the canvas. Saturate
    // before the fractional-bit shift rather than wrapping into the image.
    let offset =
        ((-inv * t * 1024.).round_ties_even() as i64).saturating_add(if linear { 16 } else { 512 });
    (0..len)
        .map(|i| {
            ((inv * i as f64 * 1024.).round_ties_even() as i64).saturating_add(offset)
                >> if linear { 5 } else { 10 }
        })
        .collect()
}

pub(super) fn warp_mask(mask: &Mask, [w, h]: Size, m: Matrix) -> Mask {
    let src = mask.as_deref()?;
    let xs = affine_axis(w, m[0][0], m[0][2], false);
    let ys = affine_axis(h, m[1][1], m[1][2], false);
    let mut out = vec![0; w * h];
    out.par_chunks_mut(w).zip(ys).for_each(|(row, y)| {
        if (y as usize) < h {
            for (d, &x) in row.iter_mut().zip(&xs) {
                if (x as usize) < w {
                    *d = src[y as usize * w + x as usize];
                }
            }
        }
    });
    Some(out.into())
}

fn resize_axis(n: usize, d: usize, horizontal: bool) -> Vec<(usize, usize, u32)> {
    let scale = 1. / (d as f64 / n as f64);
    (0..d)
        .map(|i| {
            let f = ((i as f64 + 0.5) * scale - 0.5) as f32;
            let ix = f.floor() as i64;
            let clamp = |p: i64| p.clamp(0, n as i64 - 1) as usize;
            let frac = if horizontal && (ix < 0 || ix >= n as i64 - 1) {
                0
            } else {
                ((f - f.floor()) * 2048.).round_ties_even() as u32
            };
            (clamp(ix), clamp(ix + 1), frac)
        })
        .collect()
}
fn fit(src: Image, [dw, dh]: Size, resize: bool) -> Image {
    let [w, h] = src.size;
    if [dw, dh] == src.size {
        return src;
    }
    let mut dst = vec![0; dw * dh * 4];
    if !resize {
        for (row, input) in dst.chunks_mut(dw * 4).zip(src.pixels.chunks(w * 4)) {
            row[..w * 4].copy_from_slice(input);
        }
    } else {
        let xs = resize_axis(w, dw, true);
        let ys = resize_axis(h, dh, false);
        let p = src.pixels();
        dst.par_chunks_mut(dw * 4)
            .zip(ys)
            .for_each(|(row, (a, b, fy))| {
                for (out, &(x, z, fx)) in row.as_chunks_mut::<4>().0.iter_mut().zip(&xs) {
                    for (k, channel) in out.iter_mut().enumerate() {
                        let line = |y: usize| {
                            (p[y * w + x][k] as u32 * (2048 - fx) + p[y * w + z][k] as u32 * fx)
                                >> 4
                        };
                        *channel = ((((line(a) * (2048 - fy)) >> 16) + ((line(b) * fy) >> 16) + 2)
                            >> 2) as u8;
                    }
                }
            });
    }
    Image {
        size: [dw, dh],
        pixels: dst,
    }
}

fn sample(pixels: &[[u8; 4]], [w, h]: Size, x: i64, y: i64) -> [u8; 4] {
    let (fx, fy) = ((x & 31) as u32, (y & 31) as u32);
    let mut acc = [512u32; 4];
    for (j, wy) in [(y >> 5, 32 - fy), ((y >> 5) + 1, fy)] {
        for (i, wx) in [(x >> 5, 32 - fx), ((x >> 5) + 1, fx)] {
            if (j as usize) < h && (i as usize) < w {
                let src = pixels[j as usize * w + i as usize];
                for k in 0..4 {
                    acc[k] += src[k] as u32 * wx * wy;
                }
            }
        }
    }
    acc.map(|v| (v >> 10) as u8)
}

fn background([r, g, b, a]: [u8; 4]) -> [u8; 3] {
    match a {
        0 => [38; 3],
        255 => [r, g, b],
        _ => {
            let alpha = a as f64 / 255.;
            [r, g, b].map(|c| (c as f64 * alpha + 38. * (1. - alpha)) as u8)
        }
    }
}
fn save_rgb(path: &Path, [w, h]: Size, pixels: &[u8]) -> Result<()> {
    let mut file = BufWriter::new(File::create(path).map_err(|e| e.to_string())?);
    let mut encoder = png::Encoder::new(&mut file, w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_filter(png::FilterType::Sub);
    let mut stream = encoder.write_header().map_err(|e| e.to_string())?;
    stream.write_image_data(pixels).map_err(|e| e.to_string())?;
    stream.finish().map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())
}

const COLORS: [[u8; 3]; 6] = [
    [255, 70, 220],
    [20, 230, 255],
    [255, 205, 55],
    [110, 255, 125],
    [255, 120, 60],
    [180, 140, 255],
];
pub(super) struct Drawings {
    size: Size,
    ink: Vec<u8>,
}
impl Drawings {
    pub fn new(size: Size, pair: &Pair) -> Self {
        let mut result = Self {
            size,
            ink: vec![0; size[0] * size[1]],
        };
        result.add(&pair[0], 1);
        result.add(&pair[1], 2);
        result
    }
    pub fn region(&mut self, index: usize, pair: &Pair) {
        for m in pair {
            self.add(m, 3 + (index % 4) as u8);
        }
    }
    fn add(&mut self, mask: &Mask, color: u8) {
        if let Some(m) = mask {
            let edges = metrics::edges(m, self.size);
            self.ink.par_iter_mut().zip(edges).for_each(|(dst, e)| {
                if e != 0 {
                    *dst = color
                }
            });
        }
    }

    pub fn save(
        self,
        out: &Path,
        [a, b]: [Image; 2],
        resize: bool,
        matrix: Option<Matrix>,
        points: &Value,
    ) -> Result<()> {
        let size = self.size;
        let [w, h] = size;
        let [overlay_size, side_size] = output_sizes(size)?;
        let (a, b) = rayon::join(|| fit(a, size, resize), || fit(b, size, resize));
        let (p, q) = (a.pixels(), b.pixels());
        let (overlay, side) = rayon::join(
            || {
                let mut canvas = Canvas::new(overlay_size);
                let map = matrix.map(|m| {
                    (
                        affine_axis(w, m[0][0], m[0][2], true),
                        affine_axis(h, m[1][1], m[1][2], true),
                    )
                });
                canvas.bytes[w * 24 * 3..]
                    .par_chunks_mut(w * 3)
                    .enumerate()
                    .for_each(|(y, row)| {
                        for (x, rgb) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                            let i = y * w + x;
                            let color = self.ink[i];
                            if color != 0 {
                                rgb.copy_from_slice(&COLORS[color as usize - 1]);
                                continue;
                            }
                            let pixel = match &map {
                                Some((xs, ys)) => sample(q, size, xs[x], ys[y]),
                                None => q[i],
                            };
                            let l = background(p[i]);
                            let r = background(pixel);
                            for k in 0..3 {
                                rgb[k] = ((l[k] as u16 + r[k] as u16) / 2) as u8;
                            }
                        }
                    });
                for point in points.as_array().unwrap() {
                    for (i, key) in ["reference_xy", "candidate_xy"].iter().enumerate() {
                        let xy = super::numbers::<2>(&point[*key], "landmark")?;
                        canvas.mark(xy, point["name"].as_str().unwrap(), COLORS[i]);
                    }
                }
                let mode = if matrix.is_some() {
                    "bbox aligned"
                } else {
                    "raw comparison canvas"
                };
                canvas.banner_text(
                    6,
                    0,
                    w.saturating_sub(12),
                    24,
                    &format!("Magenta: reference | cyan: candidate | {mode}"),
                    [255; 3],
                );
                save_rgb(&out.join(NAMES[1]), canvas.size, &canvas.bytes)
            },
            || {
                let stride = side_size[0];
                let mut canvas = Canvas::new(side_size);
                canvas.bytes[24 * stride * 3..(24 + h) * stride * 3]
                    .par_chunks_mut(stride * 3)
                    .enumerate()
                    .for_each(|(y, row)| {
                        for (i, pixels) in [p, q].iter().enumerate() {
                            let start = i * (w + 8) * 3;
                            for (dst, &src) in row[start..start + w * 3]
                                .as_chunks_mut::<3>()
                                .0
                                .iter_mut()
                                .zip(&pixels[y * w..])
                            {
                                dst.copy_from_slice(&background(src));
                            }
                        }
                    });
                canvas.banner_text(
                    8,
                    0,
                    w.saturating_sub(12),
                    24,
                    "REFERENCE | unannotated",
                    [255; 3],
                );
                canvas.banner_text(
                    w + 16,
                    0,
                    w.saturating_sub(12),
                    24,
                    "CANDIDATE | unannotated, raw comparison canvas",
                    [255; 3],
                );
                canvas.banner_text(
                    8,
                    h + 24,
                    stride.saturating_sub(16),
                    24,
                    "See overlay.png for annotations and report.json for measurements and transform details.",
                    [255; 3],
                );
                save_rgb(&out.join(NAMES[2]), canvas.size, &canvas.bytes)
            },
        );
        overlay.and(side)
    }
}

struct Canvas {
    size: Size,
    bytes: Vec<u8>,
}
impl Canvas {
    fn new(size: Size) -> Self {
        let mut bytes = vec![0; size[0] * size[1] * 3];
        for p in bytes.as_chunks_mut::<3>().0 {
            p.copy_from_slice(&[25, 29, 33]);
        }
        Self { size, bytes }
    }
    fn mark(&mut self, [x, y]: [f64; 2], name: &str, color: [u8; 3]) {
        let [w, h] = self.size;
        if x < -5. || x > w as f64 + 5. || y < -5. || y > h as f64 {
            return;
        }
        let (x, y) = (x as i64, y as i64 + 24);
        for dy in -4..=4 {
            for dx in -4..=4 {
                let (u, v) = ((x + dx) as usize, (y + dy) as usize);
                if u < w && (24..h).contains(&v) && (6..=20).contains(&(dx * dx + dy * dy)) {
                    let i = (v * w + u) * 3;
                    self.bytes[i..i + 3].copy_from_slice(&color);
                }
            }
        }
        self.text((x + 6) as usize, (y + 3).max(24) as usize, name, color);
    }
    fn text(&mut self, x: usize, y: usize, label: &str, color: [u8; 3]) {
        let [w, h] = self.size;
        if x >= w || y >= h || label.is_empty() {
            return;
        }
        self.text_scaled(x, y, w - x, (h - y).min(16), label, 12.0, color);
    }
    fn banner_text(
        &mut self,
        x: usize,
        bar_y: usize,
        max_w: usize,
        bar_h: usize,
        label: &str,
        color: [u8; 3],
    ) {
        let [w, h] = self.size;
        let avail_w = max_w.min(w.saturating_sub(x));
        let avail_h = bar_h.min(h.saturating_sub(bar_y));
        if avail_w == 0 || avail_h == 0 || label.is_empty() {
            return;
        }
        let base_w = measure_text(label, 12.0);
        if base_w <= avail_w as f32 || base_w <= 0.0 {
            let y = bar_y + avail_h.saturating_sub(14) / 2 + 1;
            self.text_scaled(
                x,
                y,
                avail_w,
                avail_h.saturating_sub(y - bar_y),
                label,
                12.0,
                color,
            );
            return;
        }
        if avail_h >= 20 {
            if let Some((line1, line2)) = split_two_lines(label) {
                let w1 = measure_text(line1, 10.0);
                let w2 = measure_text(line2, 10.0);
                let widest = w1.max(w2);
                if widest > 0.0 {
                    let font_px = if widest <= avail_w as f32 {
                        10.0
                    } else {
                        (10.0 * avail_w as f32 / widest).clamp(5.0, 10.0)
                    };
                    let row_h = (avail_h / 2).max(1);
                    self.text_scaled(x, bar_y + 1, avail_w, row_h, line1, font_px, color);
                    self.text_scaled(
                        x,
                        bar_y + row_h,
                        avail_w,
                        avail_h.saturating_sub(row_h),
                        line2,
                        font_px,
                        color,
                    );
                    return;
                }
            }
        }
        let font_px = (12.0 * avail_w as f32 / base_w).clamp(5.0, 12.0);
        let box_h = (font_px.ceil() as usize + 4).min(avail_h);
        let y = bar_y + avail_h.saturating_sub(box_h) / 2;
        self.text_scaled(
            x,
            y,
            avail_w,
            avail_h.saturating_sub(y - bar_y),
            label,
            font_px,
            color,
        );
    }
    #[allow(clippy::too_many_arguments)]
    fn text_scaled(
        &mut self,
        x: usize,
        y: usize,
        max_w: usize,
        max_h: usize,
        label: &str,
        font_px: f32,
        color: [u8; 3],
    ) {
        let [w, h] = self.size;
        if x >= w || y >= h || max_w == 0 || max_h == 0 || label.is_empty() {
            return;
        }
        let width = (w - x)
            .min(max_w)
            .min(label.len().saturating_mul(18).max(1))
            .min(16384);
        let height = (h - y).min(max_h);
        let Some(mut tile) = tiny_skia::Pixmap::new(width as u32, height as u32) else {
            return;
        };
        let baseline = (font_px * 0.92)
            .min(height.saturating_sub(1) as f32)
            .max(1.0);
        let mut pen = 0.;
        let mut builder = Glyph(tiny_skia::PathBuilder::new());
        for c in label.chars() {
            let Some((face, gid)) = font(c) else {
                continue;
            };
            let scale = font_px / face.units_per_em() as f32;
            if face.outline_glyph(gid, &mut builder).is_some() {
                let path =
                    std::mem::replace(&mut builder.0, tiny_skia::PathBuilder::new()).finish();
                if let Some(path) = path {
                    let mut paint = tiny_skia::Paint::default();
                    paint.set_color_rgba8(color[0], color[1], color[2], 255);
                    tile.fill_path(
                        &path,
                        &paint,
                        tiny_skia::FillRule::Winding,
                        tiny_skia::Transform::from_row(scale, 0., 0., -scale, pen, baseline),
                        None,
                    );
                }
            }
            pen += face.glyph_hor_advance(gid).unwrap_or(0) as f32 * scale;
            if pen >= width as f32 {
                break;
            }
        }
        for (i, p) in tile.data().as_chunks::<4>().0.iter().enumerate() {
            let base = ((y + i / width) * w + x + i % width) * 3;
            for (d, s) in self.bytes[base..base + 3].iter_mut().zip(p) {
                *d = (*s as u16 + *d as u16 * (255 - p[3]) as u16 / 255).min(255) as u8;
            }
        }
    }
}

fn measure_text(label: &str, font_px: f32) -> f32 {
    let mut pen = 0.0f32;
    for c in label.chars() {
        if let Some((face, gid)) = font(c) {
            let scale = font_px / face.units_per_em() as f32;
            pen += face.glyph_hor_advance(gid).unwrap_or(0) as f32 * scale;
        }
    }
    pen
}

fn split_two_lines(label: &str) -> Option<(&str, &str)> {
    fn consider<'a>(
        best: &mut Option<(f32, &'a str, &'a str)>,
        left: &'a str,
        right: &'a str,
        bonus: f32,
    ) {
        let l = left.trim();
        let r = right.trim();
        if l.is_empty() || r.is_empty() {
            return;
        }
        let wl = measure_text(l, 10.0);
        let wr = measure_text(r, 10.0);
        let score = wl.max(wr) + (wl - wr).abs() * 0.15 - bonus;
        if best.is_none_or(|(b, _, _)| score < b) {
            *best = Some((score, l, r));
        }
    }
    let total = measure_text(label, 10.0);
    let mut best: Option<(f32, &str, &str)> = None;
    let mut pos = 0usize;
    while let Some(rel) = label[pos..].find(" | ") {
        let idx = pos + rel;
        consider(&mut best, &label[..idx], &label[idx + 3..], total * 0.08);
        pos = idx + 3;
    }
    for (idx, ch) in label.char_indices() {
        if ch == ' ' {
            consider(&mut best, &label[..idx], &label[idx + 1..], 0.0);
        }
    }
    best.map(|(_, l, r)| (l, r))
}

struct Glyph(tiny_skia::PathBuilder);
impl ttf_parser::OutlineBuilder for Glyph {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y)
    }
    fn close(&mut self) {
        self.0.close()
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to(a, b, x, y)
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.cubic_to(a, b, c, d, x, y)
    }
}

fn font(c: char) -> Option<(&'static ttf_parser::Face<'static>, ttf_parser::GlyphId)> {
    type Face = ttf_parser::Face<'static>;
    static LATIN: OnceLock<Option<Face>> = OnceLock::new();
    static CJK: OnceLock<Option<Face>> = OnceLock::new();
    static DATA: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    static FALLBACK: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    fn load(buf: &'static OnceLock<Option<Vec<u8>>>, paths: &[&str]) -> Option<Face> {
        let bytes = buf
            .get_or_init(|| paths.iter().find_map(|p| fs::read(p).ok()))
            .as_ref()?;
        Face::parse(bytes, 0).ok()
    }
    let latin = LATIN.get_or_init(|| {
        load(
            &DATA,
            &[
                "/System/Library/Fonts/Supplemental/Arial.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                r"C:\Windows\Fonts\arial.ttf",
                r"C:\Windows\Fonts\segoeui.ttf",
            ],
        )
    });
    if let Some(f) = latin {
        if let Some(g) = f.glyph_index(c) {
            return Some((f, g));
        }
    }
    let f = CJK
        .get_or_init(|| {
            load(
                &FALLBACK,
                &[
                    "/System/Library/Fonts/STHeiti Light.ttc",
                    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                    r"C:\Windows\Fonts\msyh.ttc",
                    r"C:\Windows\Fonts\simhei.ttf",
                ],
            )
        })
        .as_ref()?;
    f.glyph_index(c).map(|g| (f, g))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_extreme_canvases_before_allocating_pixels() {
        for size in [
            [2_000_000, 1],
            [1, 2_000_000],
            [100_000_000, 1],
            [1, 100_000_000],
            [usize::MAX, 1],
            [1, usize::MAX],
            [usize::MAX, usize::MAX],
            [0, 1],
        ] {
            assert!(output_sizes(size).is_err(), "{size:?}");
        }
        assert_eq!(
            output_sizes([4000, 3000]).unwrap(),
            [[4000, 3024], [8008, 3048]]
        );
        assert!(output_sizes([10000, 10000])
            .unwrap_err()
            .contains("overlay.png"));
        assert!(output_sizes([8000, 7000])
            .unwrap_err()
            .contains("side_by_side.png"));
        assert!(output_sizes([32763, 1]).is_ok());
        assert!(output_sizes([32764, 1]).is_err());
        assert!(output_sizes([1, 65487]).is_ok());
        assert!(output_sizes([1, 65488]).is_err());
        // A 16-bit RGBA source may be downscaled to a much smaller reference.
        // Limits::reserve only adjusts a counter. No large buffer is allocated.
        assert!(check_size([10000, 10000]).is_ok());
        assert!(check_size([10000, 10001]).is_err());
        assert!(image_limits().reserve(800_000_000).is_ok());
    }

    #[test]
    fn extreme_inverse_coordinates_stay_outside_the_canvas() {
        for linear in [false, true] {
            let pos = affine_axis(3, 1e-20, -1e20, linear);
            let neg = affine_axis(1, 1e-20, 1e20, linear);
            assert!(pos.iter().all(|x| *x > MAX_SIDE as i64));
            assert!(neg[0] < 0);
        }
    }

    #[test]
    fn narrow_banner_wraps_without_right_edge_clipping() {
        let label = "Magenta: reference | cyan: candidate | raw comparison canvas";
        let (l1, l2) = split_two_lines(label).expect("should split banner into two lines");
        assert_eq!(l1, "Magenta: reference | cyan: candidate");
        assert_eq!(l2, "raw comparison canvas");

        let mut narrow = Canvas::new([240, 48]);
        narrow.banner_text(6, 0, 228, 24, label, [255; 3]);
        // Text stays inside top 24px bar and leaves right margin unclipped.
        let mut lit_top = 0usize;
        let mut lit_bottom = 0usize;
        let mut max_lit_x = 0usize;
        for y in 0..24 {
            for x in 0..240 {
                let i = (y * 240 + x) * 3;
                if narrow.bytes[i] > 40 {
                    if y < 12 {
                        lit_top += 1;
                    } else {
                        lit_bottom += 1;
                    }
                    max_lit_x = max_lit_x.max(x);
                }
            }
        }
        assert!(
            lit_top > 20 && lit_bottom > 20,
            "expected two rendered lines in narrow banner"
        );
        assert!(
            max_lit_x < 234,
            "narrow banner clipped right margin: max_lit_x={max_lit_x}"
        );
        for y in 24..48 {
            for x in 0..240 {
                let i = (y * 240 + x) * 3;
                assert_eq!(&narrow.bytes[i..i + 3], &[25, 29, 33]);
            }
        }
    }

    #[test]
    fn truncated_jpeg_cannot_use_a_thumbnail_end_marker() {
        let mut data = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut data)
            .encode(&[0; 12], 2, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        data.splice(2..2, [0xff, 0xe1, 0, 4, 0xff, 0xd9]);
        assert!(jpeg_complete(&data));
        assert!(!jpeg_complete(&data[..data.len() - 2]));
    }

    #[test]
    fn opencv_hsv_rounding_and_wrap() {
        for (p, want) in [
            ([0, 0, 0], [0, 0, 0]),
            ([255, 255, 255], [0, 0, 255]),
            ([20, 56, 92], [105, 200, 92]),
            ([127, 128, 129], [105, 4, 129]),
            ([51, 30, 191], [124, 215, 191]),
            ([70, 2, 3], [0, 248, 70]),
            ([238, 126, 42], [13, 210, 238]),
            ([123, 133, 146], [107, 40, 146]),
            ([249, 8, 88], [170, 247, 249]),
            ([54, 255, 80], [64, 201, 255]),
        ] {
            assert_eq!(hsv([p[0], p[1], p[2], 255]), want);
        }
    }

    #[test]
    fn annotation_order_and_raw_background() {
        let a: Mask = Some(vec![1, 1, 0].into());
        let b: Mask = Some(vec![0, 1, 1].into());
        let mut view = Drawings::new([3, 1], &[a.clone(), b]);
        assert_eq!(view.ink, [1, 2, 2]);
        view.region(0, &[a, None]);
        assert_eq!(view.ink, [3, 3, 2]);
        assert_eq!(background([13, 12, 11, 0]), [38; 3]);
        assert_eq!(background([10, 20, 30, 255]), [10, 20, 30]);
    }
}
