//! Coordinates are in visible PDF points, with the origin at bottom left.
use super::{Controls, Result};
use serde::Serialize;
use std::collections::HashMap;

pub(super) type Point = [f64; 2];
pub(super) type Rect = [f64; 4];
pub(super) fn distance(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(super) struct Matrix(pub [f64; 6]);

impl Matrix {
    pub const ID: Self = Self([1., 0., 0., 1., 0., 0.]);
    pub fn at(self, [x, y]: Point) -> Point {
        let [a, b, c, d, e, f] = self.0;
        [a * x + c * y + e, b * x + d * y + f]
    }
    // Apply rhs in the local space before mapping to the parent.
    pub fn compose(self, rhs: Self) -> Self {
        let [a, b, c, d, _, _] = self.0;
        let [u, v, w, z, x, y] = rhs.0;
        let [tx, ty] = self.at([x, y]);
        Self([
            a * u + c * v,
            b * u + d * v,
            a * w + c * z,
            b * w + d * z,
            tx,
            ty,
        ])
    }
    pub fn det(self) -> f64 {
        let [a, b, c, d, _, _] = self.0;
        a * d - b * c
    }
    pub fn valid(self) -> bool {
        let [a, b, c, d, _, _] = self.0;
        self.0.iter().all(|v| v.is_finite()) && self.det().abs() > 1e-12 * a.hypot(b) * c.hypot(d)
    }
    // Transform the normal offset of the original PDF stroke, including
    // its tangential component after shear or non-uniform scale.
    pub fn stroke_offset(self, start: Point, end: Point, width: f64) -> Point {
        let [a, b, c, d, _, _] = self.0;
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        let (u, v) = (d * dx - c * dy, a * dy - b * dx);
        let k = width * 0.5 / u.hypot(v);
        [(-a * v + c * u) * k, (-b * v + d * u) * k]
    }
    // The line thickness is the transformed separation normal to the
    // tangent. The geometric mean of the scale factors fails for skew.
    pub fn width(self, start: Point, end: Point, width: f64) -> f64 {
        let [a, b, c, d, _, _] = self.0;
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        width * (d * dx - c * dy).hypot(a * dy - b * dx) / dx.hypot(dy)
    }
}

#[derive(Serialize)]
pub(super) struct Fit {
    pub matrix: Matrix,
    pub scale_x: f64,
    pub scale_y: f64,
    pub determinant: f64,
    pub rms_residual_pt: f64,
    pub max_residual_pt: f64,
    pub residuals_pt: Vec<f64>,
}

pub(super) fn register(c: &Controls) -> Result<Fit> {
    let n = c.reference.len();
    if !(3..=10000).contains(&n) || n != c.generated.len() {
        return Err(
            "Provide 3 to 10000 corresponding reference and generated control points".into(),
        );
    }
    let center = |pts: &[Point]| -> Result<Point> {
        let mut s = [0., 0.];
        for p in pts {
            if !p.iter().all(|v| v.is_finite() && v.abs() <= 1e9) {
                return Err("Invalid PDF control point".into());
            }
            s[0] += p[0];
            s[1] += p[1];
        }
        Ok([s[0] / n as f64, s[1] / n as f64])
    };
    let [gx, gy] = center(&c.generated)?;
    let [rx, ry] = center(&c.reference)?;
    let (mut xx, mut xy, mut yy, mut xu, mut xv, mut yu, mut yv) = (0., 0., 0., 0., 0., 0., 0.);
    for (p, q) in c.generated.iter().zip(&c.reference) {
        let (x, y, u, v) = (p[0] - gx, p[1] - gy, q[0] - rx, q[1] - ry);
        xx += x * x;
        xy += x * y;
        yy += y * y;
        xu += x * u;
        xv += x * v;
        yu += y * u;
        yv += y * v;
    }
    let det = xx * yy - xy * xy;
    if det <= 1e-12 * (xx + yy).powi(2) {
        return Err("Collinear or ill-conditioned generated controls".into());
    }
    let (a, b, cx, d) = (
        (xu * yy - yu * xy) / det,
        (xv * yy - yv * xy) / det,
        (yu * xx - xu * xy) / det,
        (yv * xx - xv * xy) / det,
    );
    let m = Matrix([a, b, cx, d, rx - a * gx - cx * gy, ry - b * gx - d * gy]);
    if !m.valid() || m.det().abs() <= 1e-12 * (a * a + b * b + cx * cx + d * d) {
        return Err("Singular registration or collinear reference controls".into());
    }
    let residuals: Vec<_> = c
        .generated
        .iter()
        .zip(&c.reference)
        .map(|(&p, &q)| distance(m.at(p), q))
        .collect();
    let rms = (residuals.iter().map(|x| x * x).sum::<f64>() / n as f64).sqrt();
    if !rms.is_finite() {
        return Err("Non-finite registration residual".into());
    }
    Ok(Fit {
        matrix: m,
        scale_x: a.hypot(b),
        scale_y: cx.hypot(d),
        determinant: m.det(),
        rms_residual_pt: rms,
        max_residual_pt: residuals.iter().copied().fold(0., f64::max),
        residuals_pt: residuals,
    })
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub(super) enum Paint {
    Stroke,
    Fill,
    EvenOdd,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(super) struct Edge {
    pub start: Point,
    pub end: Point,
    pub paint: Paint,
    pub width_pt: f64,
}

#[derive(Serialize)]
pub(super) struct WidthDiff {
    pub reference: Edge,
    pub generated: Edge,
    pub delta_pt: f64,
}
#[derive(Default)]
pub(super) struct Comparison {
    pub missing: Vec<Edge>,
    pub extra: Vec<Edge>,
    pub common: Vec<Edge>,
    pub widths: Vec<WidthDiff>,
    pub max_width_delta: f64,
    pub compared_widths: usize,
}

// Index by midpoint regardless of drawing direction. Keep free candidates
// first, so even a stack of identical strokes is consumed in linear time.
#[derive(Default)]
struct Bin {
    ids: Vec<usize>,
    free: usize,
}

fn gap(a: Edge, b: Edge) -> f64 {
    distance(a.start, b.start)
        .max(distance(a.end, b.end))
        .min(distance(a.start, b.end).max(distance(a.end, b.start)))
}

pub(super) fn compare(
    reference: &[Edge],
    generated: &[Edge],
    tol: f64,
    wt: f64,
) -> Result<Comparison> {
    let within = tol + 1e-9;
    let cell = |e: &Edge| {
        let axis = |i: usize| ((e.start[i] + e.end[i]) / (2. * within)).floor() as i64;
        (axis(0), axis(1), e.paint)
    };
    let mut bins = HashMap::<_, Bin>::new();
    for (id, g) in generated.iter().enumerate() {
        let bin = bins.entry(cell(g)).or_default();
        bin.ids.push(id);
        bin.free += 1;
    }

    let mut picked = vec![None; reference.len()];
    let mut owner = vec![usize::MAX; generated.len()];
    let mut seen = vec![usize::MAX; reference.len()];
    let mut via = vec![0; reference.len()];
    let mut queue = Vec::new();
    let mut budget = 50_000_000usize;
    let mut remaining = generated.len();

    // First find a maximum matching satisfying both tolerances. Pair any
    // remaining geometry in a second pass to report genuine width changes.
    // Search only local bins and follow occupied edges only on conflicts.
    for strict in [true, false] {
        seen.fill(usize::MAX);
        for root in 0..reference.len() {
            if remaining == 0 {
                break;
            }
            if picked[root].is_some() {
                continue;
            }
            queue.clear();
            queue.push(root);
            seen[root] = root;
            let mut head = 0;
            while head < queue.len() {
                let mut i = queue[head];
                head += 1;
                let r = reference[i];
                let (x, y, kind) = cell(&r);
                let keys = [
                    (0, 0),
                    (-1, -1),
                    (-1, 0),
                    (-1, 1),
                    (0, -1),
                    (0, 1),
                    (1, -1),
                    (1, 0),
                    (1, 1),
                ]
                .map(|(dx, dy)| (x.saturating_add(dx), y.saturating_add(dy), kind));
                let mut best = None;
                let mut score = (true, f64::INFINITY, f64::INFINITY);
                for key in keys {
                    let Some(bin) = bins.get(&key) else {
                        continue;
                    };
                    for (j, &id) in bin.ids[..bin.free].iter().enumerate() {
                        budget = budget
                            .checked_sub(1)
                            .ok_or("Too many ambiguous matches; reduce the control tolerance")?;
                        let g = generated[id];
                        let delta = (r.width_pt - g.width_pt).abs();
                        let bad = delta > wt + 1e-9;
                        if strict && bad {
                            continue;
                        }
                        let d = gap(r, g);
                        if d <= within && (bad, d, delta) < score {
                            score = (bad, d, delta);
                            best = Some((key, j, id));
                            if d < 1e-10 && delta < 1e-10 {
                                break;
                            }
                        }
                    }
                    if score.1 < 1e-10 && score.2 < 1e-10 {
                        break;
                    }
                }
                if let Some((key, j, mut id)) = best {
                    let bin = bins.get_mut(&key).unwrap();
                    bin.free -= 1;
                    bin.ids.swap(j, bin.free);
                    remaining -= 1;
                    // Reverse the alternating path, transferring each occupied
                    // candidate to the reference segment that led us here.
                    loop {
                        owner[id] = i;
                        let Some(prev) = picked[i].replace(id) else {
                            break;
                        };
                        id = prev;
                        i = via[i];
                    }
                    break;
                }
                for key in keys {
                    let Some(bin) = bins.get(&key) else {
                        continue;
                    };
                    for &id in &bin.ids[bin.free..] {
                        budget = budget
                            .checked_sub(1)
                            .ok_or("Too many ambiguous matches; reduce the control tolerance")?;
                        let next = owner[id];
                        if seen[next] == root {
                            continue;
                        }
                        let g = generated[id];
                        if (!strict || (r.width_pt - g.width_pt).abs() <= wt + 1e-9)
                            && gap(r, g) <= within
                        {
                            seen[next] = root;
                            via[next] = i;
                            queue.push(next);
                        }
                    }
                }
            }
        }
    }
    let mut result = Comparison::default();
    for (&r, matched) in reference.iter().zip(picked) {
        let Some(id) = matched else {
            result.missing.push(r);
            continue;
        };
        if r.paint == Paint::Stroke {
            let delta = (r.width_pt - generated[id].width_pt).abs();
            result.compared_widths += 1;
            result.max_width_delta = result.max_width_delta.max(delta);
            if delta > wt + 1e-9 {
                result.widths.push(WidthDiff {
                    reference: r,
                    generated: generated[id],
                    delta_pt: delta,
                });
                continue;
            }
        }
        result.common.push(r);
    }
    result.extra = generated
        .iter()
        .zip(owner)
        .filter_map(|(e, i)| (i == usize::MAX).then_some(*e))
        .collect();
    Ok(result)
}

// Half-plane clipping works for rotated and reflected Form bounding boxes.
#[derive(Clone, Copy)]
pub(super) struct Clip([Point; 4]);
impl Clip {
    pub fn rect([x, y, r, t]: Rect, m: Matrix) -> Self {
        Self::new([[x, y], [r, y], [r, t], [x, t]].map(|p| m.at(p)))
    }
    pub fn new(mut v: [Point; 4]) -> Self {
        if side(v[0], v[1], v[2]) < 0. {
            v.reverse()
        }
        Self(v)
    }
    // A fill is a polygon, not a collection of independently clipped
    // edges. Preserve the new boundary segments created by clipping.
    pub fn polygon(&self, path: &mut Vec<Point>, complex: &mut bool) -> Result<()> {
        for i in 0..4 {
            if path.is_empty() {
                break;
            }
            let (p, q) = (self.0[i], self.0[(i + 1) % 4]);
            if path.iter().all(|&v| side(p, q, v) >= 0.) {
                continue;
            }
            let mut output = Vec::with_capacity(path.len() + 2);
            let mut a = *path.last().unwrap();
            let mut u = side(p, q, a);
            let mut crossings = 0;
            for &b in path.iter() {
                let v = side(p, q, b);
                if (u < 0.) != (v < 0.) {
                    let t = u / (u - v);
                    output.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
                    crossings += 1;
                }
                if v >= 0. {
                    output.push(b);
                }
                a = b;
                u = v;
            }
            // Disconnected pieces of a concave fill can share a synthetic
            // edge after half-plane clipping. Require visual review.
            *complex |= crossings > 2;
            if output.len() > 1_000_000 {
                return Err("Clipped PDF path limit exceeded".into());
            }
            *path = output;
        }
        Ok(())
    }
    pub fn cuts_width(&self, a: Point, b: Point, offset: Point, page: bool) -> bool {
        (0..4).any(|i| {
            let (p, q) = (self.0[i], self.0[(i + 1) % 4]);
            let margin = ((q[0] - p[0]) * offset[1] - (q[1] - p[1]) * offset[0]).abs();
            let (u, v) = (side(p, q, a), side(p, q, b));
            let eps = 1e-9 * distance(p, q);
            // A line ending on the page boundary can have an ordinary clipped
            // end cap. The normal width is still measurable on its interior.
            let page_endpoint = page && u.min(v).abs() <= eps && u.max(v) >= margin;
            !page_endpoint && u.min(v) + eps < margin
        })
    }
    pub fn trim(&self, a: &mut Point, b: &mut Point) -> bool {
        for i in 0..4 {
            let p = self.0[i];
            let q = self.0[(i + 1) % 4];
            let u = side(p, q, *a);
            let v = side(p, q, *b);
            if u < 0. && v < 0. {
                return false;
            }
            if u < 0. || v < 0. {
                let t = u / (u - v);
                let cross = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
                if u < 0. {
                    *a = cross
                } else {
                    *b = cross
                };
            }
        }
        true
    }
}
pub(super) fn side(a: Point, b: Point, c: Point) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn affine_uses_all_controls_and_rejects_degenerate_inputs() {
        let generated = vec![[0., 0.], [1., 0.], [2., 0.], [0., 1.], [1., 1.]];
        let m = Matrix([2., 0.5, -0.8, 3., 61., -2.]);
        let mut c = Controls {
            reference: generated.iter().map(|&p| m.at(p)).collect(),
            generated,
            tolerance_pt: 0.1,
            width_tolerance_pt: None,
        };
        let fit = register(&c).unwrap();
        assert!(fit.max_residual_pt < 1e-9);
        c.reference[4][0] += 1.;
        assert!(register(&c).unwrap().max_residual_pt > 0.1);
        c.reference.truncate(3);
        c.generated.truncate(3);
        assert!(register(&c).is_err());
    }
    #[test]
    fn width_is_perpendicular_to_transformed_edge() {
        let m = Matrix([2., 0., 0., 3., 0., 0.]);
        assert_eq!(m.width([0., 0.], [20., 0.], 1.), 3.);
        assert_eq!(m.width([0., 0.], [0., 30.], 1.), 2.);
    }
    #[test]
    fn matching_is_orientation_independent_and_one_to_one() {
        let r = Edge {
            start: [0., 0.],
            end: [10., 0.],
            width_pt: 1.,
            paint: Paint::Stroke,
        };
        let g = Edge {
            start: [10.001, 0.],
            end: [0., 0.],
            width_pt: 3.,
            paint: Paint::Stroke,
        };
        let d = compare(&[r, r], &[g], 0.01, 0.1).unwrap();
        assert_eq!((d.missing.len(), d.extra.len(), d.widths.len()), (1, 0, 1));
    }
}
