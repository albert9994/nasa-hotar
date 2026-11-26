//! `hotar-hybrid`: cross-region scale-invariant Empirical-Bayes ridge stacking of FAO-56 + canopy yields and
//! biophysical diagnostics, with exact leave-one-out conformal residual intervals.

use super::climate::{replicate_counts, AnalogParams, ClimateIndices};
use super::conformal::{dot, fit_ridge, loo_residuals};
use super::features::{
    extract_features, in_season_cutoff, ndvi_up_to, splice_farm, warming_slope, BioFeatures,
    NdviSeries, RegionNorm, N_FEAT,
};
use super::seasonal::{observed_season, seasonal_weights, SeasonalForecast};
use super::trend::{fit_trend, inflation, Forecast, Trend};
use crate::PreparedFarm;
use serde::Serialize;
use std::collections::BTreeMap;

/// Hyper-parameters of the hybrid.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HybridParams {
    /// Ridge strength of the pooled cross-region prior.
    pub alpha_pool: f64,
    /// Ridge strength of the regional fit shrunk toward the pooled prior.
    pub alpha_reg: f64,
    /// End-of-season interval width: `k_eos = inflation(n, 3) * (1 + c / n)`.
    pub k_eos_c: f64,
}

impl Default for HybridParams {
    /// The constants the model shipped with before nested tuning (selected while looking at the whole 2006-2025
    /// window).
    fn default() -> Self {
        Self {
            alpha_pool: 10.0,
            alpha_reg: 14.0,
            k_eos_c: 1.1,
        }
    }
}

/// What the forecaster knows of the target year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForecastTask {
    /// Diagnostic: the weather of the target year is known.
    EndOfSeason,
    /// Weather and NDVI of the target year up to the crop's cutoff day, historical weather after it.
    InSeason,
    /// No weather of the target year (also the yield forecast behind the revenue task).
    PreSeason,
}

/// What is forecast: the crop, the year and what is known of that year.
#[derive(Debug, Clone, Copy)]
pub struct Query<'a> {
    pub crop: &'a str,
    pub year: i32,
    pub task: ForecastTask,
    /// Pre-season only: weight the analog years by their end-of-year climate state (ENSO, NAO, IOD) known before
    /// `year` ([`super::climate`]). `None` keeps equal weights.
    pub climate: Option<(&'a ClimateIndices, AnalogParams)>,
    /// Pre-season only: weight the analog years by the SEAS5 forecast of the target's growing season
    /// ([`super::seasonal`]; information of 1 March). Takes precedence over `climate`. `None` keeps equal weights.
    pub seasonal: Option<&'a SeasonalForecast>,
}

/// One region's data as the forecaster sees it.
#[derive(Clone, Copy)]
pub struct Series<'a> {
    pub id: &'a str,
    pub farm: &'a PreparedFarm,
    /// Observed yields of the crop, year -> t/ha (any years; only those before the forecast year are read).
    pub observed: &'a BTreeMap<i32, f64>,
    pub ndvi: &'a NdviSeries,
}

/// Where biophysical features of a simulated `(series, crop, year, dT)` come from. A pure computation
/// ([`ComputeFeatures`]) or a memo of it: the value of a key never changes.
pub trait FeatureSource: Sync {
    fn features(&self, series: &Series, crop: &str, year: i32, dt: f64) -> Option<BioFeatures>;
}

/// Computes every feature bundle from scratch.
pub struct ComputeFeatures;

impl FeatureSource for ComputeFeatures {
    fn features(&self, series: &Series, crop: &str, year: i32, dt: f64) -> Option<BioFeatures> {
        extract_features(series.farm, crop, year, dt)
    }
}

/// Bounds of the predicted relative anomaly.
const YHAT_MIN: f64 = -0.85;
const YHAT_MAX: f64 = 1.5;

/// The hybrid forecast of `crop` yield in `year` for `target`, learning from `target`'s own observed yields before
/// `query.year` (`trend` is fitted on exactly those) and from every series in `peers` (which includes `target`) that has
/// at least 8 observed years before `year`.
///
/// A pure function: nothing but the arguments is read, and nothing of `year` or later enters except what `task`
/// documents. `Revenue` forecasts use the `PreSeason` task.
pub fn forecast_hybrid(
    feats: &dyn FeatureSource,
    params: &HybridParams,
    target: &Series,
    peers: &[Series],
    trend: &Trend,
    query: Query,
) -> Option<Forecast> {
    let Query {
        crop,
        year,
        task,
        climate,
        seasonal,
    } = query;
    // 1. Extract target region's training years (< year) strictly from `trend.ratios` (aligned with current climate)
    let train_years: Vec<i32> = trend.ratios.keys().copied().collect();
    let target_raw: Vec<(i32, BioFeatures)> = train_years
        .iter()
        .filter_map(|&y| Some((y, feats.features(target, crop, y, 0.0)?)))
        .collect();
    if target_raw.len() < 8 {
        return None;
    }
    let target_feats: Vec<BioFeatures> = target_raw.iter().map(|(_, f)| *f).collect();
    let norm = RegionNorm::fit(&target_feats)?;
    let x_reg: Vec<[f64; N_FEAT]> = target_feats.iter().map(|&f| norm.transform(f)).collect();
    let y_reg_rel: Vec<f64> = target_raw.iter().map(|(y, _)| trend.ratios[y]).collect();
    let n_r = y_reg_rel.len() as f64;
    let sy_reg = (y_reg_rel.iter().map(|v| v * v).sum::<f64>() / n_r)
        .sqrt()
        .max(0.05);
    let y_reg_z: Vec<f64> = y_reg_rel.iter().map(|v| v / sy_reg).collect();

    // 2. Build scale-invariant pooled cross-region training set strictly for years < year
    let mut x_pool: Vec<[f64; N_FEAT]> = Vec::new();
    let mut y_pool: Vec<f64> = Vec::new();
    for peer in peers {
        let peer_train: BTreeMap<i32, f64> =
            peer.observed.range(..year).map(|(k, v)| (*k, *v)).collect();
        if peer_train.len() < 8 {
            continue;
        }
        let peer_trend = fit_trend(&peer_train, year);
        let peer_raw: Vec<(i32, BioFeatures)> = peer_trend
            .ratios
            .keys()
            .filter_map(|&y| Some((y, feats.features(peer, crop, y, 0.0)?)))
            .collect();
        if peer_raw.len() < 6 {
            continue;
        }
        let pf: Vec<BioFeatures> = peer_raw.iter().map(|(_, f)| *f).collect();
        let Some(pnorm) = RegionNorm::fit(&pf) else {
            continue;
        };
        let py_rel: Vec<f64> = peer_raw.iter().map(|(y, _)| peer_trend.ratios[y]).collect();
        let psy = (py_rel.iter().map(|v| v * v).sum::<f64>() / py_rel.len() as f64)
            .sqrt()
            .max(0.05);
        for ((_, f), yr) in peer_raw.into_iter().zip(py_rel) {
            x_pool.push(pnorm.transform(f));
            y_pool.push(yr / psy);
        }
    }

    // 3. Step A: Pooled Ridge prior `w_pool` in unit-variance z-score space
    let (mut w_pool, _) = fit_ridge(&x_pool, &y_pool, params.alpha_pool, [0.0; N_FEAT])?;
    w_pool[0] = w_pool[0].max(0.0);
    w_pool[1] = w_pool[1].max(0.0);

    // 4. Step B: Empirical-Bayes regional shrinkage toward `w_pool` (higher shrinkage cuts small-n variance)
    let (w_reg, a_inv) = fit_ridge(&x_reg, &y_reg_z, params.alpha_reg, w_pool)?;

    // 5. Exact closed-form Leave-One-Out conformal residuals (Allen PRESS / Jackknife+ style)
    let loo_res = loo_residuals(&x_reg, &y_reg_z, &w_reg, &a_inv, sy_reg);
    let k_eos = inflation(loo_res.len(), 3) * (1.0 + params.k_eos_c / loo_res.len().max(4) as f64);
    let k_prob = inflation(loo_res.len(), 2);
    let t = trend.at(year);

    match task {
        ForecastTask::EndOfSeason => {
            let fy = feats.features(target, crop, year, 0.0)?;
            let xy = norm.transform(fy);
            let yhat = (sy_reg * dot(&w_reg, &xy)).clamp(YHAT_MIN, YHAT_MAX);
            let point = (t * (1.0 + yhat)).max(0.0);
            let members = loo_res
                .iter()
                .map(|ei| (t * (1.0 + yhat + k_eos * ei)).max(0.0))
                .collect();
            Some(Forecast { point, members })
        }
        ForecastTask::InSeason => {
            let slope = warming_slope(target.farm, year);
            let d_cut = in_season_cutoff(crop);
            let w_rel = w_reg.map(|v| v * sy_reg);
            let ndvi_adj = ndvi_residual_adjustment(
                target.ndvi,
                crop,
                &target_raw,
                &x_reg,
                &y_reg_rel,
                &w_rel,
                year,
                d_cut,
            );
            let mut members = Vec::with_capacity(target_raw.len() * loo_res.len());
            for &(h, _) in &target_raw {
                let sf = splice_farm(target.farm, year, h, d_cut, slope * f64::from(year - h))?;
                let fh = extract_features(&sf, crop, year, 0.0)?;
                let xh = norm.transform(fh);
                let yhat = (sy_reg * dot(&w_reg, &xh) + ndvi_adj).clamp(YHAT_MIN, YHAT_MAX);
                for ei in &loo_res {
                    members.push((t * (1.0 + yhat + k_prob * ei)).max(0.0));
                }
            }
            let point = members.iter().sum::<f64>() / members.len().max(1) as f64;
            Some(Forecast { point, members })
        }
        ForecastTask::PreSeason => {
            let slope = warming_slope(target.farm, year);
            let analogs: Vec<i32> = target_raw.iter().map(|(h, _)| *h).collect();
            // copies of each analog's block: 1 each (equal weights) or ~4 per analog spread by climate similarity
            let by_seas5 = seasonal.and_then(|sf| {
                let members = sf.recentred(year)?;
                let states: Option<Vec<[f64; 2]>> = analogs
                    .iter()
                    .map(|&h| observed_season(target.farm, h, slope * f64::from(year - h)))
                    .collect();
                seasonal_weights(&states?, &members, &AnalogParams::default())
            });
            let copies: Vec<usize> = by_seas5
                .or_else(|| climate.and_then(|(ci, p)| ci.analog_weights(year, &analogs, &p)))
                .map_or_else(|| vec![1; analogs.len()], |w| replicate_counts(&w, 4));
            let mut members = Vec::with_capacity(copies.iter().sum::<usize>() * loo_res.len());
            for (&h, &c) in analogs.iter().zip(&copies) {
                let fh = feats.features(target, crop, h, slope * f64::from(year - h))?;
                let xh = norm.transform(fh);
                let yhat = (sy_reg * dot(&w_reg, &xh)).clamp(YHAT_MIN, YHAT_MAX);
                for _ in 0..c {
                    for ei in &loo_res {
                        members.push((t * (1.0 + yhat + k_prob * ei)).max(0.0));
                    }
                }
            }
            let point = members.iter().sum::<f64>() / members.len().max(1) as f64;
            Some(Forecast { point, members })
        }
    }
}

/// Strictly causal 1-feature Ridge update from MODIS NDVI up to `d_cut` on training residuals (`y - w^T x`),
/// shrunk heavily (`alpha = 1.5`) so single-pixel crop-rotation noise cannot degrade county forecasts.
#[allow(clippy::too_many_arguments)]
fn ndvi_residual_adjustment(
    ndvi: &NdviSeries,
    crop: &str,
    target_raw: &[(i32, BioFeatures)],
    x_reg: &[[f64; N_FEAT]],
    y_reg: &[f64],
    w_reg: &[f64; N_FEAT],
    year: i32,
    d_cut: usize,
) -> f64 {
    let Some(cur_ndvi) = ndvi_up_to(ndvi, year, crop, d_cut) else {
        return 0.0;
    };
    let mut pairs: Vec<(f64, f64)> = Vec::new();
    for ((y, _), (x, &obs_r)) in target_raw.iter().zip(x_reg.iter().zip(y_reg)) {
        if let Some(nv) = ndvi_up_to(ndvi, *y, crop, d_cut) {
            pairs.push((nv, obs_r - dot(w_reg, x)));
        }
    }
    if pairs.len() < 8 {
        return 0.0;
    }
    let m_nv = pairs.iter().map(|p| p.0).sum::<f64>() / pairs.len() as f64;
    if m_nv <= 0.05 {
        return 0.0;
    }
    let (mut sxx, mut sxy) = (0.0, 0.0);
    for (nv, res) in &pairs {
        let a = (nv / m_nv - 1.0).clamp(-0.6, 0.6);
        sxx += a * a;
        sxy += a * res;
    }
    // Heavily damped non-negative weight (higher greenness => higher yield, never inverted)
    let beta = (sxy / (sxx + 1.5)).clamp(0.0, 0.5);
    let cur_anom = (cur_ndvi / m_nv - 1.0).clamp(-0.6, 0.6);
    (beta * cur_anom).clamp(-0.15, 0.15)
}
