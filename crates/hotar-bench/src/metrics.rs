//! Scores of point and probabilistic forecasts.

use serde::Serialize;

/// Continuous ranked probability score of an ensemble against the outcome `y` (lower is better):
/// `E|X - y| - 1/2 E|X - X'|` (Gneiting & Raftery 2007), computed exactly in O(n log n).
pub fn crps(members: &[f64], y: f64) -> f64 {
    let n = members.len();
    if n == 0 {
        return f64::NAN;
    }
    let mut x = members.to_vec();
    x.sort_unstable_by(f64::total_cmp);
    let nf = n as f64;
    let e1 = x.iter().map(|v| (v - y).abs()).sum::<f64>() / nf;
    // E|X - X'| = 2 / n^2 * sum_i (2i - n - 1) x_(i), i = 1..n
    let e2 = 2.0
        * x.iter()
            .enumerate()
            .map(|(i, v)| (2.0 * (i as f64 + 1.0) - nf - 1.0) * v)
            .sum::<f64>()
        / (nf * nf);
    e1 - 0.5 * e2
}

/// Empirical quantile (linear interpolation between order statistics).
pub fn quantile(members: &[f64], q: f64) -> f64 {
    let mut x = members.to_vec();
    x.sort_unstable_by(f64::total_cmp);
    if x.is_empty() {
        return f64::NAN;
    }
    let pos = q.clamp(0.0, 1.0) * (x.len() - 1) as f64;
    let i = pos.floor() as usize;
    let f = pos - i as f64;
    if i + 1 < x.len() {
        x[i] + f * (x[i + 1] - x[i])
    } else {
        x[i]
    }
}

/// Whether `y` falls inside the central `level` interval of the ensemble.
pub fn covered(members: &[f64], y: f64, level: f64) -> bool {
    let a = (1.0 - level) / 2.0;
    y >= quantile(members, a) && y <= quantile(members, 1.0 - a)
}

/// Running scores of one model on one task (and their aggregate).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scores {
    pub n: usize,
    sum_sq: f64,
    sum_abs: f64,
    sum_ape: f64,
    sum_obs: f64,
    sum_crps: f64,
    n_prob: usize,
    cover80: usize,
    cover90: usize,
    sum_brier: f64,
    /// squared error of the trend baseline on the same cases (for the skill score)
    sum_sq_ref: f64,
}

impl Scores {
    /// Adds one forecast: point estimate, optional ensemble, the outcome, the reference (trend) point and the
    /// forecast probability of a bad year with its outcome.
    pub fn add(
        &mut self,
        point: f64,
        members: Option<&[f64]>,
        y: f64,
        ref_point: f64,
        bad: Option<(f64, bool)>,
    ) {
        self.n += 1;
        let e = point - y;
        self.sum_sq += e * e;
        self.sum_abs += e.abs();
        if y.abs() > 1e-9 {
            self.sum_ape += (e / y).abs();
        }
        self.sum_obs += y;
        let er = ref_point - y;
        self.sum_sq_ref += er * er;
        if let Some(m) = members.filter(|m| !m.is_empty()) {
            self.n_prob += 1;
            self.sum_crps += crps(m, y);
            self.cover80 += usize::from(covered(m, y, 0.8));
            self.cover90 += usize::from(covered(m, y, 0.9));
        }
        if let Some((p, o)) = bad {
            let d = p - f64::from(u8::from(o));
            self.sum_brier += d * d;
        }
    }

    pub fn merge(&mut self, o: &Scores) {
        self.n += o.n;
        self.sum_sq += o.sum_sq;
        self.sum_abs += o.sum_abs;
        self.sum_ape += o.sum_ape;
        self.sum_obs += o.sum_obs;
        self.sum_crps += o.sum_crps;
        self.n_prob += o.n_prob;
        self.cover80 += o.cover80;
        self.cover90 += o.cover90;
        self.sum_brier += o.sum_brier;
        self.sum_sq_ref += o.sum_sq_ref;
    }

    pub fn summary(&self) -> Summary {
        let n = self.n.max(1) as f64;
        let np = self.n_prob.max(1) as f64;
        let rmse = (self.sum_sq / n).sqrt();
        let mean_obs = self.sum_obs / n;
        Summary {
            n: self.n,
            rmse: r3(rmse),
            nrmse_pct: r1(100.0 * rmse / mean_obs.abs().max(1e-9)),
            mape_pct: r1(100.0 * self.sum_ape / n),
            skill_vs_trend: r3(1.0 - self.sum_sq / self.sum_sq_ref.max(1e-12)),
            crps: (self.n_prob > 0).then(|| r3(self.sum_crps / np)),
            crps_pct: (self.n_prob > 0)
                .then(|| r1(100.0 * self.sum_crps / np / mean_obs.abs().max(1e-9))),
            coverage80: (self.n_prob > 0).then(|| r3(self.cover80 as f64 / np)),
            coverage90: (self.n_prob > 0).then(|| r3(self.cover90 as f64 / np)),
            brier_bad_year: (self.n_prob > 0).then(|| r3(self.sum_brier / np)),
        }
    }
}

/// Final scores. `skillVsTrend` = 1 - MSE / MSE(trend): > 0 beats the trend baseline.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub n: usize,
    pub rmse: f64,
    pub nrmse_pct: f64,
    pub mape_pct: f64,
    pub skill_vs_trend: f64,
    pub crps: Option<f64>,
    pub crps_pct: Option<f64>,
    pub coverage80: Option<f64>,
    pub coverage90: Option<f64>,
    pub brier_bad_year: Option<f64>,
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0 + 0.0
}
fn r3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0 + 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crps_of_a_point_ensemble_is_the_absolute_error() {
        assert!((crps(&[3.0], 5.0) - 2.0).abs() < 1e-12);
        assert!((crps(&[5.0, 5.0], 5.0)).abs() < 1e-12);
    }

    #[test]
    fn crps_matches_the_pairwise_definition() {
        let m: [f64; 5] = [1.0, 4.0, 2.5, 7.0, 3.0];
        let y: f64 = 3.3;
        let n = m.len() as f64;
        let e1 = m.iter().map(|v| (v - y).abs()).sum::<f64>() / n;
        let mut e2 = 0.0;
        for a in &m {
            for b in &m {
                e2 += (a - b).abs();
            }
        }
        e2 /= n * n;
        assert!((crps(&m, y) - (e1 - 0.5 * e2)).abs() < 1e-12);
    }

    #[test]
    fn coverage_and_quantiles() {
        let m: Vec<f64> = (0..=100).map(f64::from).collect();
        assert_eq!(quantile(&m, 0.5), 50.0);
        assert!(covered(&m, 50.0, 0.8));
        assert!(!covered(&m, 95.0, 0.8));
        assert!(covered(&m, 94.0, 0.9));
    }

    #[test]
    fn skill_is_positive_when_better_than_the_reference() {
        let mut s = Scores::default();
        s.add(10.0, None, 10.5, 12.0, None);
        s.add(9.0, None, 8.8, 11.0, None);
        assert!(s.summary().skill_vs_trend > 0.5);
    }
}
