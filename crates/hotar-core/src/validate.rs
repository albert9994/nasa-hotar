//! Calibration report: simulated yields vs observed county yields (C5, `validation/<farm>.json`).
//!
//! `validate` never changes `meta.calib`: it only reports Pearson r, RMSE and bias (simulated minus observed, t/ha)
//! per crop over the years both series share, using each crop grown every year (its own single-crop rotation).

use crate::rotation::simulate_rotation;
use crate::{PreparedFarm, Result, RotationStep, SimOptions};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// C5 county yields: `{ "crops": { "maize": { "years": { "2002": 10.9 } } } }` (extra fields ignored).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ObservedYields {
    #[serde(default)]
    pub crops: BTreeMap<String, ObservedCrop>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ObservedCrop {
    #[serde(default)]
    pub years: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CropValidation {
    pub n: usize,
    pub r: f64,
    pub rmse: f64,
    /// Mean of (simulated - observed), t/ha.
    pub bias: f64,
    /// Mean observed / mean simulated: the calibration factor that would remove the bias (informational only).
    pub calib: f64,
    /// `[year, observed, simulated]`
    pub pairs: Vec<[f64; 3]>,
    // ---- year-to-year skill (additive): the risk engine's tails are the simulator's interannual variability ----
    /// Pearson r of the simulated yields against the *detrended* observed yields (technology trend removed by OLS).
    #[serde(default, rename = "rDetrended")]
    pub r_detrended: f64,
    /// Coefficient of variation of the detrended observed and of the simulated yields.
    #[serde(default, rename = "cvObs")]
    pub cv_obs: f64,
    #[serde(default, rename = "cvSim")]
    pub cv_sim: f64,
    /// `cvSim / cvObs`: 1 = the simulator swings as much as reality, < 1 = it understates bad years.
    #[serde(default, rename = "cvRatio")]
    pub cv_ratio: f64,
    /// The observed worst (detrended) year is among the simulator's 3 worst years.
    #[serde(default, rename = "worstHit")]
    pub worst_hit: bool,
}

/// Residuals of an OLS trend through `(x, y)` plus the mean (so the series keeps its level): quadratic when the
/// record has at least 20 years (yield trends bend: technology plateaus, the 1990s transition and the 2007 EU
/// accession in Romania), linear otherwise.
fn detrend(x: &[f64], y: &[f64]) -> Vec<f64> {
    let n = x.len();
    let nf = n as f64;
    let mx = x.iter().sum::<f64>() / nf;
    let my = y.iter().sum::<f64>() / nf;
    let t: Vec<f64> = x.iter().map(|a| a - mx).collect();
    if n >= 20 {
        // normal equations of y = b0 + b1 t + b2 t^2
        let s = |p: i32| t.iter().map(|v| v.powi(p)).sum::<f64>();
        let sy = |p: i32| t.iter().zip(y).map(|(v, c)| v.powi(p) * c).sum::<f64>();
        let m = [[nf, s(1), s(2)], [s(1), s(2), s(3)], [s(2), s(3), s(4)]];
        let r = [sy(0), sy(1), sy(2)];
        if let Some(b) = solve3(m, r) {
            return t
                .iter()
                .zip(y)
                .map(|(v, c)| c - (b[0] + b[1] * v + b[2] * v * v) + my)
                .collect();
        }
    }
    let stt: f64 = t.iter().map(|v| v * v).sum();
    let b = if stt > 1e-12 {
        t.iter().zip(y).map(|(v, c)| v * (c - my)).sum::<f64>() / stt
    } else {
        0.0
    };
    t.iter().zip(y).map(|(v, c)| c - b * v).collect()
}

/// Cramer's rule for a 3x3 system (None when singular).
fn solve3(m: [[f64; 3]; 3], r: [f64; 3]) -> Option<[f64; 3]> {
    let det = |a: [[f64; 3]; 3]| {
        a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
            - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
            + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
    };
    let d = det(m);
    if d.abs() < 1e-12 {
        return None;
    }
    let mut out = [0.0; 3];
    for (k, o) in out.iter_mut().enumerate() {
        let mut a = m;
        for i in 0..3 {
            a[i][k] = r[i];
        }
        *o = det(a) / d;
    }
    Some(out)
}

fn cv(v: &[f64]) -> f64 {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    let sd = (v.iter().map(|a| (a - m).powi(2)).sum::<f64>() / (n - 1.0).max(1.0)).sqrt();
    if m.abs() > 1e-9 {
        sd / m
    } else {
        0.0
    }
}

fn pearson(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len() as f64;
    if x.len() < 3 {
        return 0.0;
    }
    let (mx, my) = (x.iter().sum::<f64>() / n, y.iter().sum::<f64>() / n);
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (a, b) in x.iter().zip(y) {
        sxy += (a - mx) * (b - my);
        sxx += (a - mx).powi(2);
        syy += (b - my).powi(2);
    }
    if sxx <= 1e-12 || syy <= 1e-12 {
        0.0
    } else {
        sxy / (sxx.sqrt() * syy.sqrt())
    }
}

fn r3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Compares simulated yields with `observed`, per crop. Crops the engine does not know are skipped.
pub fn validate(
    farm: &PreparedFarm,
    observed: &ObservedYields,
    opts: &SimOptions,
) -> Result<BTreeMap<String, CropValidation>> {
    let mut out = BTreeMap::new();
    // every record year can be compared, not only the "today's climate" window
    let full = farm.with_full_record();
    let farm = &full;
    for (crop, obs) in &observed.crops {
        let Ok(res) =
            simulate_rotation(farm, &[RotationStep::new(crop.clone(), false)], opts, None)
        else {
            continue;
        };
        let canon = res.yield_by_crop.keys().next().cloned().unwrap_or_default();
        let Some(sim) = res.yield_by_crop.get(&canon) else {
            continue;
        };
        let (mut o, mut s, mut pairs) = (vec![], vec![], vec![]);
        for (ys, v) in &obs.years {
            let Ok(y) = ys.trim().parse::<i32>() else {
                continue;
            };
            if let Some(i) = res.years.iter().position(|&yy| yy == y) {
                if v.is_finite() {
                    o.push(*v);
                    s.push(sim[i]);
                    pairs.push([f64::from(y), *v, sim[i]]);
                }
            }
        }
        if o.is_empty() {
            continue;
        }
        let n = o.len() as f64;
        let bias = s.iter().zip(&o).map(|(a, b)| a - b).sum::<f64>() / n;
        let rmse = (s.iter().zip(&o).map(|(a, b)| (a - b).powi(2)).sum::<f64>() / n).sqrt();
        let (mo, ms) = (o.iter().sum::<f64>() / n, s.iter().sum::<f64>() / n);
        let xs: Vec<f64> = pairs.iter().map(|p| p[0]).collect();
        let od = detrend(&xs, &o);
        let (cv_obs, cv_sim) = (cv(&od), cv(&s));
        let argmin = |v: &[f64]| {
            v.iter()
                .enumerate()
                .min_by(|a, b| a.1.total_cmp(b.1))
                .map_or(0, |(i, _)| i)
        };
        let mut order: Vec<usize> = (0..s.len()).collect();
        order.sort_by(|&a, &b| s[a].total_cmp(&s[b]));
        let worst_hit = order.iter().take(3).any(|&i| i == argmin(&od));
        out.insert(
            canon,
            CropValidation {
                n: o.len(),
                r: r3(pearson(&s, &o)),
                rmse: r3(rmse),
                bias: r3(bias),
                calib: if ms > 1e-6 { r3(mo / ms) } else { 0.0 },
                pairs,
                r_detrended: r3(pearson(&s, &od)),
                cv_obs: r3(cv_obs),
                cv_sim: r3(cv_sim),
                cv_ratio: if cv_obs > 1e-9 {
                    r3(cv_sim / cv_obs)
                } else {
                    0.0
                },
                worst_hit,
            },
        );
    }
    Ok(out)
}

/// Yield-level calibration per crop (`meta.calib`): the simulator's mean yield of a crop in a neutral rotation
/// context (climatological starting soil water, no carry-over) against the observed county mean over the recent
/// technology level (`from..=to`, usually 2016-2025). The log-ratio is shrunk toward 0 with weight `n / (n + 5)`
/// (empirical-Bayes style: ten years are evidence, not certainty) and clamped to 0.5..2.0; crops with fewer than 8
/// years are left uncalibrated. `farm` must be uncalibrated (`meta.calib` empty) for the ratio to be meaningful.
pub fn level_factors(
    farm: &PreparedFarm,
    observed: &ObservedYields,
    opts: &SimOptions,
    from: i32,
    to: i32,
) -> BTreeMap<String, f64> {
    let full = farm.with_full_record();
    let mut out = BTreeMap::new();
    for (crop, obs) in &observed.crops {
        let (mut so, mut ss, mut n) = (0.0, 0.0, 0usize);
        for y in from..=to {
            let Some(v) = obs.years.get(&y.to_string()).copied() else {
                continue;
            };
            let Ok(r) = crate::season::simulate_season(&full, crop, y, opts, false) else {
                continue;
            };
            if v.is_finite() && v > 0.0 && r.yield_t_ha > 0.0 {
                so += v;
                ss += r.yield_t_ha;
                n += 1;
            }
        }
        if n >= 8 && ss > 0.0 {
            let w = n as f64 / (n as f64 + 5.0);
            let f = ((so / ss).ln() * w).exp().clamp(0.5, 2.0);
            if let Ok(id) = crate::crops::canonical_id(crop) {
                out.insert(id.to_string(), r3(f));
            }
        }
    }
    out
}

/// Farm-level yields vary more than county averages (spatial averaging): farm/county CV ratio of about 1.3-1.6 for
/// US corn and soybean (Marra & Schurle 1994; Coble, Dismukes & Thomas 2007). 1.4 is used.
pub const FARM_COUNTY_CV_RATIO: f64 = 1.4;

/// Variance-calibration factor per crop for the quant engine (`meta.yieldVar`): `cvObs x 1.4 / cvSim`, clamped to
/// 0.3..2.0, only where the comparison is informative (n >= 10 years and detrended r >= 0.2). Variance scaling is the
/// standard bias correction of an impact model's interannual variability (Teutschbein & Seibert 2012).
pub fn variance_factors(report: &BTreeMap<String, CropValidation>) -> BTreeMap<String, f64> {
    report
        .iter()
        .filter(|(_, v)| v.n >= 10 && v.r_detrended >= 0.2 && v.cv_sim > 1e-6 && v.cv_obs > 1e-6)
        .map(|(c, v)| {
            let f = (v.cv_obs * FARM_COUNTY_CV_RATIO / v.cv_sim).clamp(0.3, 2.0);
            (c.clone(), r3(f))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pearson_basics() {
        assert!((pearson(&[1.0, 2.0, 3.0, 4.0], &[2.0, 4.0, 6.0, 8.0]) - 1.0).abs() < 1e-12);
        assert!((pearson(&[1.0, 2.0, 3.0, 4.0], &[8.0, 6.0, 4.0, 2.0]) + 1.0).abs() < 1e-12);
        assert_eq!(pearson(&[1.0, 1.0, 1.0], &[1.0, 2.0, 3.0]), 0.0);
    }

    #[test]
    fn detrend_removes_a_linear_trend_and_keeps_the_level() {
        let x = [2000.0, 2001.0, 2002.0, 2003.0];
        let d = detrend(&x, &[1.0, 2.0, 3.0, 4.0]);
        assert!(d.iter().all(|v| (v - 2.5).abs() < 1e-9));
        assert!(cv(&d) < 1e-9);
    }
}
