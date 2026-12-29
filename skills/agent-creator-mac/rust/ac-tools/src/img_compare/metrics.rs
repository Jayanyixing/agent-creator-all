//! Binary masks on the comparison canvas. All area thresholds affect counts only.
use super::Size;
use rayon::prelude::*;
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Default, Serialize)]
struct Stats {
    area_px: usize,
    bbox_xyxy: Option<[usize; 4]>,
    centroid_xy: Option<[f64; 2]>,
    components: usize,
    enclosed_holes: usize,
}

fn describe(mask: &[u8], [w, h]: Size, minimum: usize) -> Stats {
    // Flood whole scanline runs. Background uses 4-neighbors, foreground 8.
    // Every background region touching an edge joins the exterior via padding.
    let mut todo = mask.to_vec();
    let mut seeds = Vec::new();
    let mut stats = Stats::default();
    let (mut sx, mut sy) = (0u64, 0u64);
    let [mut x0, mut y0, mut x1, mut y1] = [w, h, 0, 0];
    for first in 0..todo.len() {
        let kind = todo[first];
        if kind == 2 {
            continue;
        }
        seeds.push(first);
        let (mut area, mut exterior) = (0, false);
        while let Some(p) = seeds.pop() {
            if todo[p] != kind {
                continue;
            }
            let y = p / w;
            let offset = y * w;
            let mut a = p - offset;
            let mut b = a + 1;
            while a > 0 && todo[offset + a - 1] == kind {
                a -= 1;
            }
            while b < w && todo[offset + b] == kind {
                b += 1;
            }
            todo[offset + a..offset + b].fill(2);
            let len = b - a;
            area += len;
            if kind == 1 {
                sx += (a + b - 1) as u64 * len as u64 / 2;
                sy += y as u64 * len as u64;
                x0 = x0.min(a);
                x1 = x1.max(b);
                y0 = y0.min(y);
                y1 = y1.max(y + 1);
                a = a.saturating_sub(1);
                b = (b + 1).min(w);
            } else {
                exterior |= a == 0 || b == w || y == 0 || y + 1 == h;
            }
            for row in [y.wrapping_sub(1), y + 1] {
                if row >= h {
                    continue;
                }
                let mut prev = false;
                for (i, &v) in todo[row * w + a..row * w + b].iter().enumerate() {
                    if v == kind && !prev {
                        seeds.push(row * w + a + i);
                    }
                    prev = v == kind;
                }
            }
        }
        if kind == 1 {
            stats.area_px += area;
            stats.components += usize::from(area >= minimum);
        } else if !exterior && area >= minimum {
            stats.enclosed_holes += 1;
        }
    }
    if stats.area_px != 0 {
        stats.centroid_xy = Some([
            sx as f64 / stats.area_px as f64,
            sy as f64 / stats.area_px as f64,
        ]);
        stats.bbox_xyxy = Some([x0, y0, x1, y1]);
    }
    stats
}

// RETR_LIST, one-pixel stroke, including inner contours and image borders.
pub(super) fn edges(mask: &[u8], [w, h]: Size) -> Vec<u8> {
    let mut out = vec![0; mask.len()];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let offset = y * w;
        if y == 0 || y + 1 == h {
            row.copy_from_slice(&mask[offset..offset + w]);
            return;
        }
        for (x, dst) in row.iter_mut().enumerate() {
            let i = offset + x;
            *dst = u8::from(
                mask[i] != 0
                    && (x == 0
                        || x + 1 == w
                        || mask[i - 1] & mask[i + 1] & mask[i - w] & mask[i + w] == 0),
            );
        }
    });
    out
}

// Felzenszwalb–Huttenlocher lower envelope, restricted to the requested
// sample positions. Each parabola is inserted once and removed at most once.
fn sample_row(
    vertical: &[u32],
    target: &[u8],
    hull: &mut Vec<(i64, i64, f64)>,
    out: &mut Vec<f32>,
) {
    if !target.contains(&1) {
        return;
    }
    hull.clear();
    for (x, &dy) in vertical.iter().enumerate() {
        if dy == u32::MAX {
            continue;
        }
        let q = x as i64;
        let c = q * q + (dy as i64).pow(2);
        let mut cut = f64::NEG_INFINITY;
        while let Some(&(p, cp, start)) = hull.last() {
            cut = (c - cp) as f64 / (2 * (q - p)) as f64;
            if cut > start {
                break;
            }
            hull.pop();
        }
        hull.push((q, c, cut));
    }
    let mut k = 0;
    for (x, &sample) in target.iter().enumerate() {
        if sample == 0 {
            continue;
        }
        while k + 1 < hull.len() && hull[k + 1].2 < x as f64 {
            k += 1;
        }
        let (q, c, _) = hull[k];
        let x = x as i64;
        out.push(((c + x * x - 2 * x * q) as f32).sqrt());
    }
}

fn directed(source: &[u8], target: &[u8], [w, h]: Size) -> Vec<f32> {
    // For a binary feature set the column pass reduces to two linear scans.
    let mut vertical = vec![u32::MAX; source.len()];
    for (i, &is_edge) in source.iter().enumerate() {
        if is_edge != 0 {
            vertical[i] = 0;
        } else if i >= w {
            vertical[i] = vertical[i - w].saturating_add(1);
        }
    }
    for y in (0..h - 1).rev() {
        let (above, below) = vertical.split_at_mut((y + 1) * w);
        for (a, b) in above[y * w..].iter_mut().zip(&below[..w]) {
            *a = (*a).min(b.saturating_add(1));
        }
    }
    // Blocks amortize allocations, and preserve raster order for reproducibility.
    let block = w * 32;
    let partial: Vec<_> = vertical
        .par_chunks(block)
        .zip(target.par_chunks(block))
        .map(|(v, t)| {
            let mut hull = Vec::new();
            let mut samples = Vec::new();
            for (row, tr) in v.chunks(w).zip(t.chunks(w)) {
                sample_row(row, tr, &mut hull, &mut samples);
            }
            samples
        })
        .collect();
    partial.into_iter().flatten().collect()
}

// Match NumPy's float32 contour sample reductions. Fixed-size pairwise
// blocks also make these values independent of Rayon scheduling.
fn pairwise(a: &[f32]) -> f32 {
    if a.len() < 8 {
        return a.iter().sum();
    }
    if a.len() > 128 {
        let (l, r) = a.split_at(a.len() / 16 * 8);
        return pairwise(l) + pairwise(r);
    }
    let (chunks, tail) = a.as_chunks::<8>();
    let mut s = chunks[0];
    for v in &chunks[1..] {
        for i in 0..8 {
            s[i] += v[i];
        }
    }
    let sum = ((s[0] + s[1]) + (s[2] + s[3])) + ((s[4] + s[5]) + (s[6] + s[7]));
    tail.iter().fold(sum, |a, b| a + b)
}

// Sample counts can exceed the largest consecutive integer in f32. Keep
// both the order statistic and interpolation weight in double precision.
fn percentile_rank(len: usize) -> (usize, f64) {
    let rank = (len - 1) as f64 * 0.95;
    (rank as usize, rank.fract())
}

fn p95(samples: &mut [f32]) -> f64 {
    let (index, t) = percentile_rank(samples.len());
    let (_, lo, upper) = samples.select_nth_unstable_by(index, f32::total_cmp);
    let hi = f64::from(upper.iter().copied().reduce(f32::min).unwrap_or(*lo));
    let lo = f64::from(*lo);
    if t >= 0.5 {
        hi - (hi - lo) * (1. - t)
    } else {
        lo + (hi - lo) * t
    }
}

fn distances(a: &[u8], b: &[u8], size: Size) -> (f64, f64) {
    if a == b {
        return (0., 0.);
    }
    let (ea, eb) = rayon::join(|| edges(a, size), || edges(b, size));
    let (mut samples, other) =
        rayon::join(|| directed(&ea, &eb, size), || directed(&eb, &ea, size));
    samples.extend(other);
    let mean = samples.chunks(8192).map(pairwise).sum::<f32>() / samples.len() as f32;
    (mean as f64, p95(&mut samples))
}

pub(super) fn compare(a: Option<&[u8]>, b: Option<&[u8]>, size: Size, minimum: usize) -> Value {
    let (left, right) = rayon::join(
        || a.map(|m| describe(m, size, minimum)),
        || b.map(|m| describe(m, size, minimum)),
    );
    let mut result = json!({
        "status":"unavailable_segmentation","reference":left,"candidate":right,
        "silhouette_iou":null,"symmetric_contour_distance_px":{"mean":null,"p95":null},
        "centroid_delta_xy":null,"component_count_delta":null,"enclosed_hole_count_delta":null,
        "count_min_area_px":minimum
    });
    let (Some(a), Some(b), Some(l), Some(r)) = (a, b, left, right) else {
        return result;
    };
    result["component_count_delta"] = json!(r.components as i64 - l.components as i64);
    result["enclosed_hole_count_delta"] = json!(r.enclosed_holes as i64 - l.enclosed_holes as i64);
    let both = a
        .iter()
        .zip(b)
        .map(|(p, q)| (p & q) as usize)
        .sum::<usize>();
    let union = l.area_px + r.area_px - both;
    if union != 0 {
        result["silhouette_iou"] = json!(both as f64 / union as f64);
    }
    result["status"] = json!(match (l.centroid_xy, r.centroid_xy) {
        (Some(pa), Some(pb)) => {
            let (mean, p95) = distances(a, b, size);
            result["symmetric_contour_distance_px"] = json!({"mean":mean,"p95":p95});
            result["centroid_delta_xy"] = json!([pb[0] - pa[0], pb[1] - pa[1]]);
            "measured"
        }
        (None, None) => "empty_both",
        (None, _) => "empty_reference",
        _ => "empty_candidate",
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percentile_uses_double_precision_even_above_float32_integer_range() {
        // Compare the virtual index directly, without a large sample allocation.
        let (i, t) = percentile_rank((1 << 24) + 2);
        assert_eq!(i, 15_938_356);
        assert!((t - 0.15).abs() < 2e-9);
        assert_eq!(percentile_rank(200_000_000).0, 189_999_999);
        assert!((p95(&mut [7., 1., 1.]) - 6.4).abs() < 1e-12);
        assert_eq!(p95(&mut [5.]), 5.);
    }

    #[test]
    fn edt_agrees_with_all_pairs() {
        for [w, h] in [[1, 9], [9, 1], [7, 8], [23, 19]] {
            for seed in 0..20 {
                let mut features: Vec<_> = (0..w * h)
                    .map(|i| u8::from((i * 7 + seed * 19) % 31 < 4))
                    .collect();
                features[seed % (w * h)] = 1;
                let d = directed(&features, &vec![1; w * h], [w, h]);
                for (i, &v) in d.iter().enumerate() {
                    let best = features
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| **p == 1)
                        .map(|(j, _)| {
                            (i % w).abs_diff(j % w).pow(2) + (i / w).abs_diff(j / w).pow(2)
                        })
                        .min()
                        .unwrap();
                    assert_eq!(v, (best as f32).sqrt());
                }
            }
        }
    }
}
