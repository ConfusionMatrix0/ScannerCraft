//! Curve spline (negative spec §5.5): interpolating cubic spline in moment form with
//! phantom end points and the spec's boundary row, solved by a Thomas sweep.
//! 32-bit float throughout, as specified. Not monotonicity-preserving.

/// Sample the spline through `pts` (sorted by x, n ≥ 2) at `samples` evenly spaced x
/// values from the first to the last point; each output is `k · clamp(y, 0, 1)`.
pub fn sample(pts: &[(f32, f32)], samples: usize, k: f32) -> Vec<f32> {
    let n = pts.len();
    assert!(n >= 2, "spline needs at least 2 points");
    assert!(samples >= 2, "spline needs at least 2 samples");

    // Arrays indexed 0..=n+1; points are 1..=n.
    let mut x = vec![0f32; n + 2];
    let mut y = vec![0f32; n + 2];
    for (i, &(px, py)) in pts.iter().enumerate() {
        x[i + 1] = px;
        y[i + 1] = py;
    }
    // 1. phantom end points
    x[0] = 2.0 * x[1] - x[2];
    y[0] = 2.0 * y[1] - y[2];
    x[n + 1] = 2.0 * x[n] - x[n - 1];
    y[n + 1] = 2.0 * y[n] - y[n - 1];

    // 2. system rows 1..=n
    let mut h = vec![0f32; n + 2];
    let mut d = vec![0f32; n + 2];
    let mut r = vec![0f32; n + 2];
    for i in 1..=n {
        h[i] = x[i + 1] - x[i];
        d[i] = 2.0 * (x[i + 1] - x[i - 1]);
        r[i] = 6.0 * ((y[i + 1] - y[i]) / h[i] - (y[i] - y[i - 1]) / (x[i] - x[i - 1]));
    }
    // overrides, taken literally
    d[0] = d[2];
    h[0] = h[1];
    r[0] = 0.0;
    r[n] = 0.0;

    // 3. forward sweep
    for k in 0..n {
        let m = h[k] / d[k];
        r[k + 1] -= m * r[k];
        d[k + 1] -= m * h[k];
    }
    // 4. back substitution
    let mut mo = vec![0f32; n + 2];
    mo[n + 1] = r[n] / d[n];
    for k in (0..=n).rev() {
        mo[k] = (r[k] - h[k] * mo[k + 1]) / d[k];
    }

    // 5. sampling
    let (x1, xn) = (x[1], x[n]);
    let step = (xn - x1) / (samples - 1) as f32;
    let mut out = Vec::with_capacity(samples);
    let mut j = 1usize;
    for s in 0..samples {
        let xs = x1 + s as f32 * step;
        let yv = if xs >= xn {
            y[n]
        } else if xs <= x[0] {
            y[1]
        } else {
            while j + 1 < n && x[j + 1] <= xs {
                j += 1;
            }
            let hh = x[j + 1] - x[j];
            let dl = xs - x[j];
            y[j] + dl
                * ((y[j + 1] - y[j]) / hh - hh * (2.0 * mo[j] + mo[j + 1]) / 6.0
                    + dl * (mo[j] / 2.0 + dl * (mo[j + 1] - mo[j]) / (6.0 * hh)))
        };
        out.push(k * yv.clamp(0.0, 1.0));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_through_its_points() {
        let pts = [(0.0, 0.0), (0.25, 0.4), (0.5, 0.6), (0.75, 0.8), (1.0, 1.0)];
        let s = sample(&pts, 5, 1.0);
        for (v, p) in s.iter().zip(pts) {
            assert!((v - p.1).abs() < 1e-5, "{v} vs {}", p.1);
        }
    }

    #[test]
    fn straight_line_stays_straight() {
        let pts = [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)];
        let s = sample(&pts, 101, 1.0);
        for (i, v) in s.iter().enumerate() {
            assert!((v - i as f32 / 100.0).abs() < 1e-5);
        }
    }

    #[test]
    fn output_is_clamped_and_scaled() {
        let pts = [(0.0, 0.0), (0.1, 0.9), (0.2, 1.0), (1.0, 1.0)];
        let s = sample(&pts, 50, 2.0);
        assert!(s.iter().all(|&v| (0.0..=2.0).contains(&v)));
    }
}
