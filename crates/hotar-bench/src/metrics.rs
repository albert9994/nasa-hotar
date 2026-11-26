//! Scores of point and probabilistic forecasts, with year-cluster bootstrap intervals.

use serde::Serialize;
use std::collections::BTreeMap;

/// Fair continuous ranked probability score of an ensemble against the outcome `y` (lower is better):
/// `E|X - y| - 1/2 E|X - X'|` with `E|X - X'|` estimated over the `n (n - 1)` *distinct* pairs (Ferro 2014,
/// "Fair scores for ensemble forecasts"). For exchangeable members the expectation does not depend on the ensemble
/// size, so a 15-member trend baseline and a 225-member simulator ensemble are scored on the same scale (the plug-in
/// estimator, [`crps_empirical`], is inflated by `E|X - X'| / (2 n)`). Computed exactly in O(n log n). A single
/// member falls back to its absolute error.
pub fn crps(members: &[f64], y: f64) -> f64 {
    let n = members.len();
    if n < 2 {
        return crps_empirical(members, y);
    }
    let x = sorted(members);
    let nf = n as f64;
    let e1 = x.iter().map(|v| (v - y).abs()).sum::<f64>() / nf;
    e1 - 0.5 * pair_spread(&x) / (nf * (nf - 1.0))
}

/// The plug-in CRPS of the empirical distribution of the ensemble (`1 / n^2` pair normaliser). Kept for reference:
/// it is the exact CRPS of the n-point distribution but biased upward as an estimate of the underlying forecast's.
pub fn crps_empirical(members: &[f64], y: f64) -> f64 {
    let n = members.len();
    if n == 0 {
        return f64::NAN;
    }
    let x = sorted(members);
    let nf = n as f64;
    let e1 = x.iter().map(|v| (v - y).abs()).sum::<f64>() / nf;
    e1 - 0.5 * pair_spread(&x) / (nf * nf)
}

fn sorted(members: &[f64]) -> Vec<f64> {
    let mut x = members.to_vec();
    x.sort_unstable_by(f64::total_cmp);
    x
}

/// `sum_{i,j} |x_i - x_j| = 2 * sum_i (2i - n - 1) x_(i)`, i = 1..n, for sorted `x`.
fn pair_spread(x: &[f64]) -> f64 {
    let nf = x.len() as f64;
    2.0 * x
        .iter()
        .enumerate()
        .map(|(i, v)| (2.0 * (i as f64 + 1.0) - nf - 1.0) * v)
        .sum::<f64>()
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

/// Additive sums of one set of forecast cases (one model, one task); every statistic is a function of these.
#[derive(Debug, Clone, Default)]
pub struct Acc {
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
    /// fair CRPS of the trend baseline on the cases where this model also has an ensemble
    sum_crps_ref: f64,
}

impl Acc {
    fn merge(&mut self, o: &Acc) {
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
        self.sum_crps_ref += o.sum_crps_ref;
    }

    fn skill(&self) -> f64 {
        1.0 - self.sum_sq / self.sum_sq_ref.max(1e-12)
    }

    /// `100 * (CRPS_model - CRPS_trend) / mean yield`; negative = better than the trend baseline.
    fn crps_diff_pct(&self) -> Option<f64> {
        (self.n_prob > 0).then(|| {
            let np = self.n_prob as f64;
            let mean_obs = (self.sum_obs / self.n.max(1) as f64).abs().max(1e-9);
            100.0 * (self.sum_crps - self.sum_crps_ref) / np / mean_obs
        })
    }

    fn coverage80(&self) -> Option<f64> {
        (self.n_prob > 0).then(|| self.cover80 as f64 / self.n_prob as f64)
    }
}

/// Running scores of one model on one task (and their aggregate), kept per test year so that whole years can be
/// resampled together (cases of one year share weather and market years and are not independent).
#[derive(Debug, Clone, Default)]
pub struct Scores {
    total: Acc,
    by_year: BTreeMap<i32, Acc>,
}

impl Scores {
    pub fn n(&self) -> usize {
        self.total.n
    }

    /// Adds one forecast for test `year`: point estimate, optional ensemble, the outcome, the reference (trend) point
    /// and ensemble CRPS, and the forecast probability of a bad year with its outcome.
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        year: i32,
        point: f64,
        members: Option<&[f64]>,
        y: f64,
        ref_point: f64,
        ref_crps: Option<f64>,
        bad: Option<(f64, bool)>,
    ) {
        let mut a = Acc {
            n: 1,
            ..Acc::default()
        };
        let e = point - y;
        a.sum_sq = e * e;
        a.sum_abs = e.abs();
        if y.abs() > 1e-9 {
            a.sum_ape = (e / y).abs();
        }
        a.sum_obs = y;
        let er = ref_point - y;
        a.sum_sq_ref = er * er;
        if let Some(m) = members.filter(|m| !m.is_empty()) {
            a.n_prob = 1;
            a.sum_crps = crps(m, y);
            a.sum_crps_ref = ref_crps.unwrap_or(a.sum_crps);
            a.cover80 = usize::from(covered(m, y, 0.8));
            a.cover90 = usize::from(covered(m, y, 0.9));
        }
        if let Some((p, o)) = bad {
            let d = p - f64::from(u8::from(o));
            a.sum_brier = d * d;
        }
        self.total.merge(&a);
        self.by_year.entry(year).or_default().merge(&a);
    }

    pub fn merge(&mut self, o: &Scores) {
        self.total.merge(&o.total);
        for (y, a) in &o.by_year {
            self.by_year.entry(*y).or_default().merge(a);
        }
    }

    /// The same scores restricted to test years in `lo..=hi` (a sub-window of the protocol).
    pub fn window(&self, lo: i32, hi: i32) -> Scores {
        let mut out = Scores::default();
        if lo > hi {
            return out;
        }
        for (y, a) in self.by_year.range(lo..=hi) {
            out.total.merge(a);
            out.by_year.insert(*y, a.clone());
        }
        out
    }

    pub fn years(&self) -> usize {
        self.by_year.len()
    }

    pub fn summary(&self) -> Summary {
        summarize(&self.total)
    }

    /// Unrounded mean fair CRPS over the cases that have an ensemble (t/ha).
    pub fn mean_crps(&self) -> f64 {
        self.total.sum_crps / self.total.n_prob.max(1) as f64
    }

    /// `summary()` plus year-cluster bootstrap 95 % intervals (percentile method) over the given resamples of the
    /// test years (see [`year_resamples`]).
    pub fn summary_with_ci(&self, resamples: &[Vec<i32>]) -> Summary {
        let mut s = summarize(&self.total);
        if self.by_year.is_empty() || resamples.is_empty() {
            return s;
        }
        let mut skill = Vec::with_capacity(resamples.len());
        let mut diff = Vec::with_capacity(resamples.len());
        let mut cov = Vec::with_capacity(resamples.len());
        for rs in resamples {
            let mut a = Acc::default();
            for y in rs {
                if let Some(ya) = self.by_year.get(y) {
                    a.merge(ya);
                }
            }
            if a.n == 0 {
                continue;
            }
            skill.push(a.skill());
            if let Some(d) = a.crps_diff_pct() {
                diff.push(d);
            }
            if let Some(c) = a.coverage80() {
                cov.push(c);
            }
        }
        let band = |mut v: Vec<f64>| -> Option<[f64; 2]> {
            if v.is_empty() {
                return None;
            }
            v.sort_unstable_by(f64::total_cmp);
            Some([r3(percentile(&v, 0.025)), r3(percentile(&v, 0.975))])
        };
        s.ci = Some(Ci {
            clusters: self.by_year.len(),
            replicates: resamples.len(),
            skill_vs_trend: band(skill).unwrap_or([0.0, 0.0]),
            crps_diff_pct: band(diff),
            coverage80: band(cov),
        });
        s
    }
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    let pos = q * (sorted.len() - 1) as f64;
    let i = pos.floor() as usize;
    let f = pos - i as f64;
    if i + 1 < sorted.len() {
        sorted[i] + f * (sorted[i + 1] - sorted[i])
    } else {
        sorted[i]
    }
}

fn summarize(a: &Acc) -> Summary {
    let n = a.n.max(1) as f64;
    let np = a.n_prob.max(1) as f64;
    let rmse = (a.sum_sq / n).sqrt();
    let mean_obs = a.sum_obs / n;
    Summary {
        n: a.n,
        rmse: r3(rmse),
        nrmse_pct: r1(100.0 * rmse / mean_obs.abs().max(1e-9)),
        mape_pct: r1(100.0 * a.sum_ape / n),
        skill_vs_trend: r3(a.skill()),
        crps: (a.n_prob > 0).then(|| r3(a.sum_crps / np)),
        crps_pct: (a.n_prob > 0).then(|| r1(100.0 * a.sum_crps / np / mean_obs.abs().max(1e-9))),
        crps_diff_pct: a.crps_diff_pct().map(r3),
        coverage80: a.coverage80().map(r3),
        coverage90: (a.n_prob > 0).then(|| r3(a.cover90 as f64 / np)),
        brier_bad_year: (a.n_prob > 0).then(|| r3(a.sum_brier / np)),
        ci: None,
    }
}

/// Number of bootstrap replicates.
pub const BOOTSTRAP_REPLICATES: usize = 2000;
/// Seed of the bootstrap resamples (fixed: the report is deterministic).
pub const BOOTSTRAP_SEED: u64 = 0x486f_7461_725f_4231;

/// `replicates` resamples (with replacement) of the test `years`; a resample is the list of drawn years, so every
/// model and task is resampled with the same draws (paired). Seeded splitmix64.
pub fn year_resamples(years: &[i32], replicates: usize, seed: u64) -> Vec<Vec<i32>> {
    if years.is_empty() {
        return Vec::new();
    }
    let mut state = seed;
    let mut next = move || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    (0..replicates)
        .map(|_| {
            (0..years.len())
                .map(|_| years[(next() % years.len() as u64) as usize])
                .collect()
        })
        .collect()
}

/// 95 % year-cluster bootstrap interval of the skill, CRPS difference vs trend and 80 % coverage.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ci {
    /// Number of test years (clusters) resampled.
    pub clusters: usize,
    pub replicates: usize,
    pub skill_vs_trend: [f64; 2],
    pub crps_diff_pct: Option<[f64; 2]>,
    pub coverage80: Option<[f64; 2]>,
}

/// Final scores. `skillVsTrend` = 1 - MSE / MSE(trend): > 0 beats the trend baseline. `crpsDiffPct` is the paired
/// CRPS difference to the trend baseline (% of the mean yield; negative = better).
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
    pub crps_diff_pct: Option<f64>,
    pub coverage80: Option<f64>,
    pub coverage90: Option<f64>,
    pub brier_bad_year: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ci: Option<Ci>,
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

    /// Deterministic standard-normal draws (Box-Muller over splitmix64).
    fn normals(seed: u64, n: usize) -> Vec<f64> {
        let mut s = seed;
        let mut u = || {
            s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
        };
        (0..n)
            .map(|_| {
                let (a, b) = (u().max(1e-12), u());
                (-2.0 * a.ln()).sqrt() * (2.0 * std::f64::consts::PI * b).cos()
            })
            .collect()
    }

    #[test]
    fn crps_of_a_point_ensemble_is_the_absolute_error() {
        assert!((crps(&[3.0], 5.0) - 2.0).abs() < 1e-12);
        assert!((crps(&[5.0, 5.0], 5.0)).abs() < 1e-12);
        assert!((crps_empirical(&[3.0], 5.0) - 2.0).abs() < 1e-12);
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
        // the fair estimator averages over the n (n - 1) distinct pairs, the plug-in one over n^2
        assert!((crps(&m, y) - (e1 - 0.5 * e2 / (n * (n - 1.0)))).abs() < 1e-12);
        assert!((crps_empirical(&m, y) - (e1 - 0.5 * e2 / (n * n))).abs() < 1e-12);
    }

    /// Exchangeability: for members iid from the forecast distribution the *fair* CRPS has the same expectation at
    /// every ensemble size, the plug-in one does not (it is larger for small ensembles by about E|X-X'| / (2 n)).
    #[test]
    fn fair_crps_is_ensemble_size_neutral() {
        let mean_over = |n: usize, fair: bool| -> f64 {
            let trials = 8000;
            let draws = normals(11 + n as u64, trials * (n + 1));
            let mut sum = 0.0;
            for t in 0..trials {
                let chunk = &draws[t * (n + 1)..(t + 1) * (n + 1)];
                let (members, y) = (&chunk[..n], chunk[n]);
                sum += if fair {
                    crps(members, y)
                } else {
                    crps_empirical(members, y)
                };
            }
            sum / trials as f64
        };
        // N(0,1) forecast, N(0,1) outcome: CRPS = 1 / sqrt(pi) = 0.5642
        let truth = 1.0 / std::f64::consts::PI.sqrt();
        for n in [15, 225] {
            let fair = mean_over(n, true);
            assert!((fair - truth).abs() < 0.012, "fair n={n}: {fair}");
        }
        let (small, large) = (mean_over(15, false), mean_over(225, false));
        assert!(small - large > 0.015, "plug-in bias: {small} vs {large}");
        assert!((mean_over(15, true) - mean_over(225, true)).abs() < 0.012);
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
        s.add(2010, 10.0, None, 10.5, 12.0, None, None);
        s.add(2011, 9.0, None, 8.8, 11.0, None, None);
        assert!(s.summary().skill_vs_trend > 0.5);
    }

    #[test]
    fn a_model_identical_to_the_trend_has_a_zero_skill_interval() {
        let mut s = Scores::default();
        for y in 2006..2026 {
            let members = [9.0, 10.0, 11.0, 12.0];
            let truth = 10.0 + f64::from(y % 3);
            let c = crps(&members, truth);
            s.add(y, 10.5, Some(&members), truth, 10.5, Some(c), None);
        }
        let years: Vec<i32> = (2006..2026).collect();
        let rs = year_resamples(&years, 200, 1);
        let ci = s.summary_with_ci(&rs).ci.unwrap();
        assert_eq!(ci.skill_vs_trend, [0.0, 0.0]);
        assert_eq!(ci.crps_diff_pct, Some([0.0, 0.0]));
        assert_eq!(ci.clusters, 20);
    }

    #[test]
    fn the_cluster_bootstrap_interval_brackets_a_real_gain_and_is_deterministic() {
        let mut s = Scores::default();
        let noise = normals(5, 40);
        for (i, y) in (2006..2026).enumerate() {
            for k in 0..2 {
                let truth = 10.0 + noise[2 * i + k];
                // the model is 0.3 off, the trend 1.2 off, with year-dependent sign
                let sgn = if y % 2 == 0 { 1.0 } else { -1.0 };
                s.add(
                    y,
                    truth + 0.3 * sgn,
                    None,
                    truth,
                    truth + 1.2 * sgn,
                    None,
                    None,
                );
            }
        }
        let years: Vec<i32> = (2006..2026).collect();
        let a = s
            .summary_with_ci(&year_resamples(&years, 500, 7))
            .ci
            .unwrap();
        let b = s
            .summary_with_ci(&year_resamples(&years, 500, 7))
            .ci
            .unwrap();
        assert_eq!(a.skill_vs_trend, b.skill_vs_trend);
        let point = s.summary().skill_vs_trend;
        assert!(
            a.skill_vs_trend[0] > 0.8
                && a.skill_vs_trend[0] <= point
                && point <= a.skill_vs_trend[1]
        );
        // a window keeps only its own years
        assert_eq!(s.window(2023, 2025).n(), 6);
        assert_eq!(s.window(2023, 2025).years(), 3);
    }
}
