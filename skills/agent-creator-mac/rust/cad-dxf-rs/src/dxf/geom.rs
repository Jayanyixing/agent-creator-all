//! 2D/3D DXF geometry math: OCS Arbitrary Axis Algorithm, 2D affine transforms,
//! bulge arc tessellation, circular/elliptical arcs, Cox-de Boor NURBS/B-splines,
//! and DXF TEXT/MTEXT formatting escape decoding.

use std::f64::consts::{PI, TAU};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point2 {
    pub x: f64,
    pub y: f64,
}

impl Point2 {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Point3 {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn xy(self) -> Point2 {
        Point2::new(self.x, self.y)
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }
}

/// 2D affine transform:
///   x' = a*x + b*y + tx
///   y' = c*x + d*y + ty
#[derive(Debug, Clone, Copy)]
pub struct Transform2D {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Transform2D {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    pub fn translate(tx: f64, ty: f64) -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx,
            ty,
        }
    }

    pub fn scale(sx: f64, sy: f64) -> Self {
        Self {
            a: sx,
            b: 0.0,
            c: 0.0,
            d: sy,
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn rotate_deg(deg: f64) -> Self {
        let rad = deg.to_radians();
        let (s, c) = rad.sin_cos();
        Self {
            a: c,
            b: -s,
            c: s,
            d: c,
            tx: 0.0,
            ty: 0.0,
        }
    }

    /// Compose `self` after `rhs`: `self.compose(rhs)(p) = self(rhs(p))`.
    pub fn compose(self, rhs: Self) -> Self {
        Self {
            a: self.a * rhs.a + self.b * rhs.c,
            b: self.a * rhs.b + self.b * rhs.d,
            c: self.c * rhs.a + self.d * rhs.c,
            d: self.c * rhs.b + self.d * rhs.d,
            tx: self.a * rhs.tx + self.b * rhs.ty + self.tx,
            ty: self.c * rhs.tx + self.d * rhs.ty + self.ty,
        }
    }

    pub fn apply(self, p: Point2) -> Point2 {
        Point2::new(
            self.a * p.x + self.b * p.y + self.tx,
            self.c * p.x + self.d * p.y + self.ty,
        )
    }

    /// Effective uniform scale factor (for text height / point marker scaling).
    pub fn scale_approx(self) -> f64 {
        let sx = self.a.hypot(self.c);
        let sy = self.b.hypot(self.d);
        0.5 * (sx + sy)
    }

    /// Effective rotation angle in radians of the local +X axis after transform.
    pub fn rotation_rad(self) -> f64 {
        self.c.atan2(self.a)
    }

    /// Compose the full object-coordinate basis with the parent projection.
    /// Projecting to the XY plane first loses the vertical axis in elevations.
    pub fn project_ocs(self, z: Point2, ext: Point3) -> (Self, Point2) {
        if ext.x == 0.0 && ext.y == 0.0 && ext.z >= 0.0 {
            return (self, z);
        }
        let normal = normalize3([ext.x, ext.y, ext.z]);
        let reference = if normal[0].abs() < 1.0 / 64.0 && normal[1].abs() < 1.0 / 64.0 {
            [0.0, 1.0, 0.0]
        } else {
            [0.0, 0.0, 1.0]
        };
        let x = normalize3(cross3(reference, normal));
        let y = cross3(normal, x);
        self.project_axes(z, x, y, normal)
    }

    /// Convert a 3D point from Object Coordinate System (OCS) to World Coordinate System (WCS)
    /// using the DXF Arbitrary Axis Algorithm.
    pub fn ocs_to_wcs(p: Point3, ext: Point3) -> Point3 {
        if ext.x == 0.0 && ext.y == 0.0 && ext.z >= 0.0 {
            return p;
        }
        let normal = normalize3([ext.x, ext.y, ext.z]);
        let reference = if normal[0].abs() < 1.0 / 64.0 && normal[1].abs() < 1.0 / 64.0 {
            [0.0, 1.0, 0.0]
        } else {
            [0.0, 0.0, 1.0]
        };
        let x = normalize3(cross3(reference, normal));
        let y = cross3(normal, x);
        Point3::new(
            x[0] * p.x + y[0] * p.y + normal[0] * p.z,
            x[1] * p.x + y[1] * p.y + normal[1] * p.z,
            x[2] * p.x + y[2] * p.y + normal[2] * p.z,
        )
    }

    fn project_axes(self, z: Point2, x: [f64; 3], y: [f64; 3], normal: [f64; 3]) -> (Self, Point2) {
        let project = |v: [f64; 3]| {
            Point2::new(
                self.a * v[0] + self.b * v[1] + z.x * v[2],
                self.c * v[0] + self.d * v[1] + z.y * v[2],
            )
        };
        let x = project(x);
        let y = project(y);
        (
            Self {
                a: x.x,
                b: y.x,
                c: x.y,
                d: y.y,
                ..self
            },
            project(normal),
        )
    }

    pub fn project_plane(self, z: Point2, major: Point3, ext: Point3) -> Self {
        let normal = normalize3([ext.x, ext.y, ext.z]);
        let x = normalize3([major.x, major.y, major.z]);
        self.project_axes(z, x, normalize3(cross3(normal, x)), normal)
            .0
    }

    pub fn at_height(self, z: Point2, h: f64) -> Self {
        Self {
            tx: self.tx + z.x * h,
            ty: self.ty + z.y * h,
            ..self
        }
    }

    pub fn project_point(self, z: Point2, p: Point3) -> Point2 {
        self.at_height(z, p.z).apply(p.xy())
    }

    /// Anonymous dimension graphics are in the DIMENSION's OCS, at the
    /// elevation of its text midpoint. A clone can also have a group 12 offset.
    pub(crate) fn dimension_block(self, z: Point2, midpoint: Point3, insert: Point3) -> Self {
        self.at_height(z, midpoint.z + insert.z)
            .compose(Self::translate(insert.x, insert.y))
    }

    pub fn from_ocs_extrusion(ext: Point3) -> Self {
        Self::IDENTITY.project_ocs(Point2::new(0.0, 0.0), ext).0
    }
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let m = v[0].abs().max(v[1].abs()).max(v[2].abs());
    if !m.is_finite() || m == 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let sx = v[0] / m;
    let sy = v[1] / m;
    let sz = v[2] / m;
    let l = (sx * sx + sy * sy + sz * sz).sqrt();
    if !l.is_finite() || l < 1e-12 {
        [1.0, 0.0, 0.0]
    } else {
        [sx / l, sy / l, sz / l]
    }
}

/// Convert a 3D point in OCS to WCS XY using DXF Arbitrary Axis Algorithm.
pub fn ocs_point_to_wcs_2d(p: Point3, ext: Point3) -> Point2 {
    let (tf, z) = Transform2D::IDENTITY.project_ocs(Point2::new(0.0, 0.0), ext);
    tf.project_point(z, p)
}

/// HATCH elliptical edges carry geometric angles, not ellipse parameters.
pub fn hatch_parameter(angle_deg: f64, ratio: f64) -> f64 {
    let angle = angle_deg.to_radians();
    angle.sin().atan2(ratio * angle.cos())
}

/// Tessellate a single bulge segment from `p1` to `p2` (appending points AFTER `p1`, ending at `p2`).
/// Returns `true` if the arc geometry overflowed `f64` (and had to fall back to a straight chord).
pub fn tessellate_bulge_segment(p1: Point2, p2: Point2, bulge: f64, out: &mut Vec<Point2>) -> bool {
    if !bulge.is_finite() {
        out.push(p2);
        return true;
    }
    let dx = p2.x - p1.x;
    let dy = p2.y - p1.y;
    let chord = dx.hypot(dy);
    if !chord.is_finite() {
        out.push(p2);
        return true;
    }
    if chord < 1e-12 || bulge.abs() < 1e-9 {
        out.push(p2);
        return false;
    }

    let theta = 4.0 * bulge.atan(); // signed included angle (+CCW, -CW)
    let half_d = 0.5 * chord;
    // Compute `(1 - bulge^2) / (2 * bulge)` as `0.5 / bulge - 0.5 * bulge` to avoid premature `bulge^2` overflow.
    let h = half_d * (0.5 / bulge - 0.5 * bulge);
    let mid_x = 0.5 * (p1.x + p2.x);
    let mid_y = 0.5 * (p1.y + p2.y);
    // Unit left perpendicular to p1 -> p2
    let nx = -dy / chord;
    let ny = dx / chord;
    let cx = mid_x + nx * h;
    let cy = mid_y + ny * h;
    let r = (p1.x - cx).hypot(p1.y - cy);
    if !h.is_finite() || !cx.is_finite() || !cy.is_finite() || !r.is_finite() {
        out.push(p2);
        return true;
    }
    if r < 1e-12 {
        out.push(p2);
        return false;
    }

    let start_angle = (p1.y - cy).atan2(p1.x - cx);
    let steps = ((theta.abs() / (PI / 24.0)).ceil() as usize).clamp(4, 128);
    let mut overflowed = false;
    for i in 1..steps {
        let frac = (i as f64) / (steps as f64);
        let ang = start_angle + theta * frac;
        let (s, c) = ang.sin_cos();
        let pt = Point2::new(cx + r * c, cy + r * s);
        if pt.is_finite() {
            out.push(pt);
        } else {
            overflowed = true;
        }
    }
    out.push(p2);
    overflowed
}

/// Sample a full circle into `segments` vertices (closed loop: first == last).
pub fn tessellate_circle(center: Point2, radius: f64, segments: usize) -> Vec<Point2> {
    if radius <= 0.0 || !radius.is_finite() {
        return Vec::new();
    }
    let n = segments.clamp(12, 128);
    let mut pts = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let ang = TAU * (i as f64) / (n as f64);
        let (s, c) = ang.sin_cos();
        pts.push(Point2::new(center.x + radius * c, center.y + radius * s));
    }
    pts
}

/// Sample a CCW DXF circular arc (angles in degrees, standard DXF ARC convention).
pub fn tessellate_arc(
    center: Point2,
    radius: f64,
    start_deg: f64,
    end_deg: f64,
    ccw: bool,
) -> Vec<Point2> {
    if radius <= 0.0 || !radius.is_finite() {
        return Vec::new();
    }
    let s_rad = start_deg.to_radians();
    let e_rad = end_deg.to_radians();
    let mut sweep = if ccw { e_rad - s_rad } else { s_rad - e_rad };
    sweep = sweep.rem_euclid(TAU);
    if sweep < 1e-9 {
        sweep = TAU;
    }
    let signed_sweep = if ccw { sweep } else { -sweep };
    let steps = ((sweep / (PI / 24.0)).ceil() as usize).clamp(4, 128);
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let ang = s_rad + signed_sweep * (i as f64) / (steps as f64);
        let (s, c) = ang.sin_cos();
        pts.push(Point2::new(center.x + radius * c, center.y + radius * s));
    }
    pts
}

/// Sample a DXF ellipse or elliptical arc.
/// `major` is the vector from `center` to the major axis endpoint.
/// `start_param` and `end_param` are in radians (0..2pi).
pub fn tessellate_ellipse(
    center: Point2,
    major: Point2,
    ratio: f64,
    start_param: f64,
    end_param: f64,
    ccw: bool,
) -> Vec<Point2> {
    let a = major.x.hypot(major.y);
    if a < 1e-12 || !a.is_finite() || !ratio.is_finite() {
        return Vec::new();
    }
    let b = a * ratio.abs();
    let rot = major.y.atan2(major.x);
    let (sin_r, cos_r) = rot.sin_cos();

    let mut sweep = if ccw {
        end_param - start_param
    } else {
        start_param - end_param
    };
    if (end_param - start_param).abs() >= TAU - 1e-6 {
        sweep = TAU;
    } else {
        sweep = sweep.rem_euclid(TAU);
        if sweep < 1e-9 {
            sweep = TAU;
        }
    }
    let signed_sweep = if ccw { sweep } else { -sweep };
    let steps = ((sweep / (PI / 24.0)).ceil() as usize).clamp(8, 128);
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = start_param + signed_sweep * (i as f64) / (steps as f64);
        let lx = a * t.cos();
        let ly = b * t.sin();
        let wx = center.x + lx * cos_r - ly * sin_r;
        let wy = center.y + lx * sin_r + ly * cos_r;
        pts.push(Point2::new(wx, wy));
    }
    pts
}

/// Maximum B-spline degree supported by Cox-de Boor evaluation (standard CAD NURBS are degree 1..11).
pub const MAX_SPLINE_DEGREE: usize = 32;
const MAX_SPLINE_CTRL_DEGREE_PRODUCT: usize = 65_536;

/// Returns true when a B-spline exceeds safe degree/control-point evaluation bounds.
pub fn spline_exceeds_limit(degree: usize, n_ctrl: usize) -> bool {
    if n_ctrl < 2 {
        return false;
    }
    let p = degree.clamp(1, n_ctrl.saturating_sub(1));
    p > MAX_SPLINE_DEGREE || n_ctrl.saturating_mul(p) > MAX_SPLINE_CTRL_DEGREE_PRODUCT
}

/// Evaluate a DXF B-Spline / NURBS curve using Cox-de Boor.
/// Falls back to fit points if control points are missing.
pub fn tessellate_spline(
    degree: usize,
    knots: &[f64],
    control_points: &[Point2],
    weights: &[f64],
    fit_points: &[Point2],
    closed: bool,
) -> Vec<Point2> {
    if control_points.len() >= 2 {
        let n_ctrl = control_points.len();
        if spline_exceeds_limit(degree, n_ctrl) {
            return Vec::new();
        }
        let p = degree.clamp(1, n_ctrl.saturating_sub(1));
        let expected_knots = n_ctrl + p + 1;

        // Build clamped uniform knot vector if provided knot vector has unexpected length.
        let owned_knots: Vec<f64>;
        let kv: &[f64] = if knots.len() == expected_knots {
            knots
        } else {
            let mut k = Vec::with_capacity(expected_knots);
            let interior = expected_knots.saturating_sub(2 * (p + 1));
            k.extend(std::iter::repeat_n(0.0, p + 1));
            for i in 1..=interior {
                k.push((i as f64) / ((interior + 1) as f64));
            }
            k.extend(std::iter::repeat_n(1.0, p + 1));
            owned_knots = k;
            &owned_knots
        };

        // Normalize extreme knot ranges (e.g. [0, 1e308] or [-1e308, 1e308]) into [-1, 1] so
        // `t_max - t_min`, interpolation steps, and de Boor ratios never overflow `f64`.
        let norm_knots: Vec<f64>;
        let max_k = kv.iter().fold(0.0_f64, |acc, &k| acc.max(k.abs()));
        let kv: &[f64] = if max_k > 1e150 || !(kv[n_ctrl] - kv[p]).is_finite() {
            if !max_k.is_finite() || max_k <= 0.0 {
                return Vec::new();
            }
            norm_knots = kv.iter().map(|&k| k / max_k).collect();
            &norm_knots
        } else {
            kv
        };

        let t_min = kv[p];
        let t_max = kv[n_ctrl];
        if !t_min.is_finite() || !t_max.is_finite() || (t_max - t_min).abs() < 1e-12 {
            let mut out = control_points.to_vec();
            if closed && out.len() > 2 {
                out.push(out[0]);
            }
            return out;
        }

        let has_weights = weights.len() == n_ctrl;
        let samples = (n_ctrl * 12).clamp(24, 512);
        let mut pts = Vec::with_capacity(samples + 1);
        for i in 0..=samples {
            let u = (i as f64) / (samples as f64);
            let mut t = t_min + (t_max - t_min) * u;
            if i == samples {
                t = t_max;
            }
            if let Some(pt) = de_boor_eval(p, kv, control_points, weights, has_weights, t) {
                pts.push(pt);
            }
        }
        if closed && pts.len() > 2 {
            pts.push(pts[0]);
        }
        return pts;
    }

    if fit_points.len() >= 2 {
        let mut out = fit_points.to_vec();
        if closed && out.len() > 2 {
            out.push(out[0]);
        }
        return out;
    }

    Vec::new()
}

fn de_boor_eval(
    p: usize,
    knots: &[f64],
    ctrl: &[Point2],
    weights: &[f64],
    rational: bool,
    t: f64,
) -> Option<Point2> {
    let n = ctrl.len() - 1;
    // Find knot span k such that knots[k] <= t < knots[k+1]
    let mut k = p;
    if (t - knots[n + 1]).abs() <= 1e-12 || t >= knots[n + 1] {
        k = n;
    } else {
        for idx in p..=n {
            if t >= knots[idx] && t < knots[idx + 1] {
                k = idx;
                break;
            }
        }
    }

    // Homogeneous coordinates (wx, wy, w)
    let mut d: Vec<[f64; 3]> = Vec::with_capacity(p + 1);
    for j in 0..=p {
        let idx = k.saturating_sub(p) + j;
        let cp = ctrl.get(idx).copied()?;
        let w = if rational {
            weights.get(idx).copied().unwrap_or(1.0)
        } else {
            1.0
        };
        d.push([cp.x * w, cp.y * w, w]);
    }

    for r in 1..=p {
        for j in (r..=p).rev() {
            let i = k.saturating_sub(p) + j;
            let denom = knots[i + p + 1 - r] - knots[i];
            let alpha = if denom.abs() < 1e-12 {
                0.0
            } else {
                (t - knots[i]) / denom
            };
            d[j][0] = (1.0 - alpha) * d[j - 1][0] + alpha * d[j][0];
            d[j][1] = (1.0 - alpha) * d[j - 1][1] + alpha * d[j][1];
            d[j][2] = (1.0 - alpha) * d[j - 1][2] + alpha * d[j][2];
        }
    }

    let w = d[p][2];
    if w.abs() < 1e-12 {
        None
    } else {
        Some(Point2::new(d[p][0] / w, d[p][1] / w))
    }
}

/// Decode DXF TEXT control codes (`%%c`, `%%d`, `%%p`, `%%u`, `%%o`, `\U+XXXX`) into plain UTF-8.
pub fn decode_dxf_text(raw: &str) -> String {
    let step1 = decode_unicode_escapes(raw);
    let mut out = String::with_capacity(step1.len());
    let chars: Vec<char> = step1.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' && i + 2 < chars.len() && chars[i + 1] == '%' {
            match chars[i + 2].to_ascii_lowercase() {
                'c' => {
                    out.push('Ø');
                    i += 3;
                    continue;
                }
                'd' => {
                    out.push('°');
                    i += 3;
                    continue;
                }
                'p' => {
                    out.push('±');
                    i += 3;
                    continue;
                }
                'u' | 'o' | 'k' => {
                    i += 3;
                    continue;
                }
                '%' => {
                    out.push('%');
                    i += 3;
                    continue;
                }
                _ => {}
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Decode `\U+XXXX` DXF Unicode escapes.
pub(crate) fn decode_unicode_escapes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 6 < bytes.len()
            && bytes[i] == b'\\'
            && (bytes[i + 1] == b'U' || bytes[i + 1] == b'u')
            && bytes[i + 2] == b'+'
        {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 3..i + 7]) {
                if let Ok(code) = u32::from_str_radix(hex_str, 16) {
                    if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                        i += 7;
                        continue;
                    }
                }
            }
        }
        // Advance one UTF-8 char
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Strip MTEXT inline formatting codes (`\f...;`, `\H...;`, `\C...;`, `{`, `}`, `\P` -> `\n`)
/// and return clean display lines.
pub fn clean_mtext(raw: &str) -> Vec<String> {
    clean_mtext_checked(raw, false).0
}

pub(crate) fn clean_mtext_checked(raw: &str, preserve_unknown: bool) -> (Vec<String>, bool) {
    let mut unsupported = false;
    let decoded = decode_dxf_text(raw);
    let mut out = String::with_capacity(decoded.len());
    let chars: Vec<char> = decoded.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '{' || ch == '}' {
            i += 1;
            continue;
        }
        if ch == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            match next {
                'P' => {
                    out.push('\n');
                    i += 2;
                    continue;
                }
                '~' => {
                    out.push(' ');
                    i += 2;
                    continue;
                }
                '\\' | '{' | '}' => {
                    out.push(next);
                    i += 2;
                    continue;
                }
                'L' | 'l' | 'O' | 'o' | 'K' | 'k' => {
                    i += 2;
                    continue;
                }
                'S' => {
                    // Stacked fraction: \Snum^den; or \Snum/den;
                    i += 2;
                    while i < chars.len() && chars[i] != ';' {
                        if chars[i] == '^' || chars[i] == '#' {
                            out.push('/');
                        } else {
                            out.push(chars[i]);
                        }
                        i += 1;
                    }
                    if i < chars.len() && chars[i] == ';' {
                        i += 1;
                    }
                    continue;
                }
                'f' | 'F' | 'H' | 'C' | 'W' | 'T' | 'Q' | 'A' | 'p' | 'c' => {
                    // Formatting parameter terminated by ';'
                    i += 2;
                    let start = i;
                    while i < chars.len() && chars[i] != ';' {
                        i += 1;
                    }
                    if i < chars.len() && chars[i] == ';' {
                        i += 1;
                    } else if preserve_unknown {
                        unsupported = true;
                        out.extend(&chars[start - 2..]);
                    }
                    continue;
                }
                _ => {
                    if preserve_unknown {
                        unsupported = true;
                        out.push(ch);
                        out.push(next);
                    }
                    i += 2;
                    continue;
                }
            }
        }
        out.push(ch);
        i += 1;
    }
    (
        out.split('\n').map(|s| s.to_string()).collect(),
        unsupported,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulge_semicircle_midpoint() {
        let mut pts = vec![Point2::new(0.0, 0.0)];
        // Semicircle from (0,0) to (10,0) with bulge=1.0 (CCW -> dips to y=-5)
        tessellate_bulge_segment(Point2::new(0.0, 0.0), Point2::new(10.0, 0.0), 1.0, &mut pts);
        assert!(pts.len() > 5);
        let min_y = pts.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
        assert!((min_y - (-5.0)).abs() < 0.05, "min_y={min_y}");
        let last = pts.last().unwrap();
        assert!((last.x - 10.0).abs() < 1e-9 && last.y.abs() < 1e-9);
    }

    #[test]
    fn spline_endpoints() {
        let ctrl = vec![
            Point2::new(0.0, 0.0),
            Point2::new(10.0, 20.0),
            Point2::new(30.0, 20.0),
            Point2::new(40.0, 0.0),
        ];
        let knots = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
        let pts = tessellate_spline(3, &knots, &ctrl, &[], &[], false);
        assert!(pts.len() >= 25);
        assert!((pts[0].x - 0.0).abs() < 1e-6);
        assert!((pts.last().unwrap().x - 40.0).abs() < 1e-6);
    }

    #[test]
    fn mtext_and_unicode_cleanup() {
        let lines = clean_mtext(r"{\fSimSun|b0|i0;一层大厅\P%%c1200 \U+4E2D\U+6587}");
        assert_eq!(lines, vec!["一层大厅", "Ø1200 中文"]);
    }
}
