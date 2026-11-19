//! Benchmark models: `average`, `trend`, single crop simulators, leak-free `hotar-ensemble`, and
//! `hotar-hybrid` (cross-region Empirical-Bayes Ridge stacking + biophysical diagnostics + LOO conformal intervals).

use crate::data::Region;
use hotar_core::canopy::{self, CanopyOptions};
use hotar_core::et0::DEW_SHIFT;
use hotar_core::season::simulate_season;
use hotar_core::{PreparedFarm, SimOptions, WeatherYear};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Task {
    EndOfSeason,
    InSeason,
    PreSeason,
    Revenue,
}

impl Task {
    pub fn title(self) -> &'static str {
        match self {
            Task::EndOfSeason => "End of season (weather of the year known)",
            Task::InSeason => "In-season (weather & NDVI up to mid-season cutoff)",
            Task::PreSeason => "Pre-season (probabilistic, no weather of the year)",
            Task::Revenue => "Pre-season gross revenue (yield x real price)",
        }
    }
}

/// Mid-season forecast cutoff day-of-year (1-based, inclusive):
/// winter and early-spring crops at DOY 165 (~June 14, mid grain fill);
/// summer crops at DOY 205 (~July 24, flowering / silking).
pub fn in_season_cutoff(crop: &str) -> usize {
    match crop {
        "wheat" | "barley" | "rapeseed" | "pea" => 165,
        _ => 205,
    }
}

/// Years used by the trend (the most recent ones: technology trends bend over decades).
pub const TREND_WINDOW: usize = 15;

/// Linear trend of the last `TREND_WINDOW` training years, with the relative residuals of those years.
#[derive(Debug, Clone)]
pub struct Trend {
    a: f64,
    b: f64,
    t0: f64,
    /// year -> observed / trend - 1
    pub ratios: BTreeMap<i32, f64>,
}

impl Trend {
    pub fn at(&self, year: i32) -> f64 {
        (self.a + self.b * (f64::from(year) - self.t0)).max(0.05)
    }
}

pub fn fit_trend(train: &BTreeMap<i32, f64>, _target: i32) -> Trend {
    let pts: Vec<(i32, f64)> = train
        .iter()
        .rev()
        .take(TREND_WINDOW)
        .map(|(y, v)| (*y, *v))
        .collect();
    let n = pts.len() as f64;
    let t0 = pts.iter().map(|p| f64::from(p.0)).sum::<f64>() / n;
    let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let sxx: f64 = pts.iter().map(|p| (f64::from(p.0) - t0).powi(2)).sum();
    let b = if sxx > 0.0 {
        pts.iter()
            .map(|p| (f64::from(p.0) - t0) * (p.1 - my))
            .sum::<f64>()
            / sxx
    } else {
        0.0
    };
    let mut tr = Trend {
        a: my,
        b,
        t0,
        ratios: BTreeMap::new(),
    };
    for (y, v) in pts {
        let t = tr.at(y);
        tr.ratios.insert(y, v / t - 1.0);
    }
    tr
}

/// Predictive spread inflation for an ensemble of `n` in-sample residuals of a model with `p` fitted parameters:
/// `sqrt((n + 1) / (n - p))`, the factor between in-sample residual variance and out-of-sample prediction variance
/// of a linear model (Seber & Lee 2003). 15 residuals and a trend (p = 2): x1.11.
pub fn inflation(n: usize, p: usize) -> f64 {
    let n = n as f64;
    let p = p as f64;
    if n - p < 1.0 {
        return 1.5;
    }
    ((n + 1.0) / (n - p)).sqrt()
}

fn widen(point: f64, members: Vec<f64>, k: f64) -> Vec<f64> {
    members
        .into_iter()
        .map(|m| (point + k * (m - point)).max(0.0))
        .collect()
}

/// A forecast: point and ensemble members (t/ha).
#[derive(Debug, Clone)]
pub struct Forecast {
    pub point: f64,
    pub members: Vec<f64>,
}

/// A crop simulator: `(farm, crop, year, ΔT °C) -> yield t/ha`.
pub type SimFn = Arc<dyn Fn(&PreparedFarm, &str, i32, f64) -> Option<f64> + Send + Sync>;

type SimCache = Mutex<HashMap<(String, String, i32, i32), Option<f64>>>;

/// Raw biophysical feature bundle extracted for a single `(farm, crop, year, dt)` run.
#[derive(Debug, Clone, Copy)]
pub struct BioFeatures {
    /// Concave (square-root) FAO-56 yield: linearises county-level saturation vs single-field collapses.
    pub fao_y: f64,
    /// Concave (square-root) Hotar Canopy yield.
    pub can_y: f64,
    /// Combined evapotranspiration / transpiration satisfaction ratio (0..1).
    pub tra_ratio: f64,
    /// Flowering-window vapour pressure deficit (kPa) — atmospheric drought stress.
    pub flower_vpd: f64,
    /// Square-root of cumulative excess water (runoff + deep drainage, mm) — waterlogging / flood stress.
    pub excess_water: f64,
}

type FeatCache = Mutex<HashMap<(String, String, i32, i32), Option<BioFeatures>>>;

/// Extracts the 5 causal biophysical diagnostics for one simulated year.
pub fn extract_features(farm: &PreparedFarm, crop: &str, year: i32, dt: f64) -> Option<BioFeatures> {
    let fao = simulate_season(
        farm,
        crop,
        year,
        &SimOptions {
            d_t: dt,
            ..SimOptions::default()
        },
        false,
    )
    .ok()?;
    let can = canopy::simulate(
        farm,
        crop,
        year,
        &CanopyOptions {
            d_t: dt,
            ..CanopyOptions::default()
        },
    )
    .ok()?;
    let fao_eta_ratio = if fao.etp > 1.0 {
        (fao.eta / fao.etp).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let can_tra_ratio = if can.potential_transpiration > 1.0 {
        (can.transpiration / can.potential_transpiration).clamp(0.0, 1.0)
    } else {
        1.0
    };
    Some(BioFeatures {
        fao_y: fao.yield_t_ha.max(0.0).sqrt(),
        can_y: can.yield_t_ha.max(0.0).sqrt(),
        tra_ratio: 0.5 * (fao_eta_ratio + can_tra_ratio),
        flower_vpd: can.flower_vpd_kpa,
        excess_water: can.excess_water_mm.max(0.0).sqrt(),
    })
}

/// Constructs a minimal leak-free `PreparedFarm` for mid-season ESP simulation:
/// * `target_year - 1` (if present) is copied unchanged (fully in the past);
/// * `target_year` uses observed weather on days `0..d_cut` (1-based `1..=d_cut`) and warming-shifted
///   `hist_year` weather on days `d_cut..` (never touching observed weather of `target_year` after `d_cut`).
pub fn splice_farm(
    farm: &PreparedFarm,
    target_year: i32,
    hist_year: i32,
    d_cut: usize,
    dt_future: f64,
) -> Option<PreparedFarm> {
    let wy_y = farm.weather_by_year.get(&target_year)?;
    let wy_h = farm.weather_by_year.get(&hist_year)?;
    let n = wy_h.days().min(wy_y.days());
    let cut = d_cut.min(n);
    let splice = |a: &[f64], b: &[f64], shift: f64| -> Vec<f64> {
        if a.len() < n || b.len() < n {
            return Vec::new();
        }
        let mut v = Vec::with_capacity(n);
        v.extend_from_slice(&a[..cut]);
        for &x in &b[cut..n] {
            v.push(x + shift);
        }
        v
    };
    let mut prcp = Vec::with_capacity(n);
    prcp.extend_from_slice(&wy_y.prcp[..cut]);
    prcp.extend_from_slice(&wy_h.prcp[cut..n]);
    let mut gwet = Vec::with_capacity(n);
    gwet.extend_from_slice(&wy_y.gwet[..cut]);
    gwet.extend_from_slice(&wy_h.gwet[cut..n]);
    let mut rad = Vec::with_capacity(n);
    rad.extend_from_slice(&wy_y.rad[..cut]);
    rad.extend_from_slice(&wy_h.rad[cut..n]);
    let spliced = WeatherYear {
        year: target_year,
        tmax: splice(&wy_y.tmax, &wy_h.tmax, dt_future),
        tmin: splice(&wy_y.tmin, &wy_h.tmin, dt_future),
        prcp,
        gwet,
        rad,
        rh: splice(&wy_y.rh, &wy_h.rh, 0.0),
        wind: splice(&wy_y.wind, &wy_h.wind, 0.0),
        tdew: splice(&wy_y.tdew, &wy_h.tdew, DEW_SHIFT * dt_future),
        head: Vec::new(),
    };
    let mut weather_by_year = HashMap::with_capacity(2);
    if let Some(prev) = farm.weather_by_year.get(&(target_year - 1)) {
        weather_by_year.insert(target_year - 1, prev.clone());
    }
    weather_by_year.insert(target_year, spliced);
    Some(PreparedFarm {
        meta: farm.meta.clone(),
        soil: farm.soil.clone(),
        years: vec![target_year],
        record_years: vec![target_year],
        weather_by_year,
        mean_gwet: farm.mean_gwet,
        has_ndvi: farm.has_ndvi,
        has_scenarios: false,
        scenarios_raw: None,
    })
}

/// Mean MODIS NDVI of `year` over observations in the active window up to `d_cut` (inclusive).
fn ndvi_up_to(region: &Region, year: i32, crop: &str, d_cut: usize) -> Option<f64> {
    let pts = region.ndvi.get(&year)?;
    let d_lo = match crop {
        "wheat" | "barley" | "rapeseed" | "pea" => 90,
        _ => 135,
    };
    let vals: Vec<f64> = pts
        .iter()
        .filter(|&&(d, _)| d >= d_lo && d <= d_cut)
        .map(|&(_, v)| v)
        .collect();
    if vals.len() < 2 {
        return None;
    }
    Some(vals.iter().sum::<f64>() / vals.len() as f64)
}

const N_FEAT: usize = 5;

/// Per-region z-score normalization parameters fitted strictly on training years `< Y`.
struct RegionNorm {
    m_fao: f64,
    sd_fao: f64,
    m_can: f64,
    sd_can: f64,
    m_tra: f64,
    sd_tra: f64,
    m_vpd: f64,
    sd_vpd: f64,
    m_wet: f64,
    sd_wet: f64,
}

impl RegionNorm {
    fn fit(feats: &[BioFeatures]) -> Option<Self> {
        let n = feats.len() as f64;
        if feats.len() < 6 {
            return None;
        }
        let mean_sd = |vals: Vec<f64>, min_sd: f64| -> (f64, f64) {
            let m = vals.iter().sum::<f64>() / n;
            let sd = (vals.iter().map(|v| (v - m).powi(2)).sum::<f64>() / n)
                .sqrt()
                .max(min_sd);
            (m, sd)
        };
        let m_fao_raw = feats.iter().map(|f| f.fao_y).sum::<f64>() / n;
        let m_can_raw = feats.iter().map(|f| f.can_y).sum::<f64>() / n;
        if m_fao_raw <= 1e-6 || m_can_raw <= 1e-6 {
            return None;
        }
        let (m_fao, sd_fao) = mean_sd(feats.iter().map(|f| f.fao_y).collect(), 0.05 * m_fao_raw);
        let (m_can, sd_can) = mean_sd(feats.iter().map(|f| f.can_y).collect(), 0.05 * m_can_raw);
        let (m_tra, sd_tra) = mean_sd(feats.iter().map(|f| f.tra_ratio).collect(), 0.04);
        let (m_vpd, sd_vpd) = mean_sd(feats.iter().map(|f| f.flower_vpd).collect(), 0.20);
        let (m_wet, sd_wet) = mean_sd(feats.iter().map(|f| f.excess_water).collect(), 2.5);
        Some(Self {
            m_fao,
            sd_fao,
            m_can,
            sd_can,
            m_tra,
            sd_tra,
            m_vpd,
            sd_vpd,
            m_wet,
            sd_wet,
        })
    }

    fn transform(&self, f: BioFeatures) -> [f64; N_FEAT] {
        [
            ((f.fao_y - self.m_fao) / self.sd_fao).clamp(-3.0, 3.0),
            ((f.can_y - self.m_can) / self.sd_can).clamp(-3.0, 3.0),
            ((f.tra_ratio - self.m_tra) / self.sd_tra).clamp(-3.0, 3.0),
            ((f.flower_vpd - self.m_vpd) / self.sd_vpd).clamp(-3.0, 3.0),
            ((f.excess_water - self.m_wet) / self.sd_wet).clamp(-3.0, 3.0),
        ]
    }
}

/// Solves `(A) x = b` and returns `(x, A^{-1})` for a small SPD matrix via Gauss-Jordan elimination.
fn solve_and_invert<const D: usize>(
    a: [[f64; D]; D],
    b: [f64; D],
) -> Option<([f64; D], [[f64; D]; D])> {
    let mut aug = [[0.0_f64; D]; D];
    let mut inv = [[0.0_f64; D]; D];
    for i in 0..D {
        aug[i] = a[i];
        inv[i][i] = 1.0;
    }
    for col in 0..D {
        let mut piv = col;
        let mut best = aug[col][col].abs();
        for (row, r_vals) in aug.iter().enumerate().skip(col + 1) {
            if r_vals[col].abs() > best {
                best = r_vals[col].abs();
                piv = row;
            }
        }
        if best < 1e-12 {
            return None;
        }
        aug.swap(col, piv);
        inv.swap(col, piv);
        let diag = aug[col][col];
        for j in 0..D {
            aug[col][j] /= diag;
            inv[col][j] /= diag;
        }
        for row in 0..D {
            if row == col {
                continue;
            }
            let f = aug[row][col];
            if f.abs() < 1e-15 {
                continue;
            }
            for j in 0..D {
                aug[row][j] -= f * aug[col][j];
                inv[row][j] -= f * inv[col][j];
            }
        }
    }
    let mut x = [0.0_f64; D];
    for i in 0..D {
        let mut s = 0.0;
        for j in 0..D {
            s += inv[i][j] * b[j];
        }
        x[i] = s;
    }
    Some((x, inv))
}

/// Fits Ridge regression `(X^T X + alpha I) w = X^T y + alpha prior`, returning `(w, (X^T X + alpha I)^{-1})`.
fn fit_ridge<const D: usize>(
    xs: &[[f64; D]],
    ys: &[f64],
    alpha: f64,
    prior: [f64; D],
) -> Option<([f64; D], [[f64; D]; D])> {
    let mut xtx = [[0.0_f64; D]; D];
    let mut xty = [0.0_f64; D];
    for i in 0..D {
        xtx[i][i] = alpha;
        xty[i] = alpha * prior[i];
    }
    for (x, &y) in xs.iter().zip(ys) {
        for i in 0..D {
            xty[i] += x[i] * y;
            for j in 0..D {
                xtx[i][j] += x[i] * x[j];
            }
        }
    }
    solve_and_invert(xtx, xty)
}

#[inline]
fn dot<const D: usize>(a: &[f64; D], b: &[f64; D]) -> f64 {
    let mut s = 0.0;
    for i in 0..D {
        s += a[i] * b[i];
    }
    s
}

#[inline]
fn quad<const D: usize>(x: &[f64; D], m: &[[f64; D]; D]) -> f64 {
    let mut s = 0.0;
    for i in 0..D {
        let mut row = 0.0;
        for j in 0..D {
            row += m[i][j] * x[j];
        }
        s += x[i] * row;
    }
    s
}

pub enum Model {
    Average,
    Trend,
    /// Trend + simulated anomaly around a single crop simulator.
    Sim {
        name: String,
        sim: SimFn,
        cache: Arc<SimCache>,
    },
    /// Leak-free 50/50 relative-anomaly ensemble of two simulators (means computed strictly on `< Y`).
    Ensemble {
        name: String,
        a: SimFn,
        b: SimFn,
        cache_a: Arc<SimCache>,
        cache_b: Arc<SimCache>,
    },
    /// Cross-region Empirical-Bayes Ridge stacking of FAO-56 + Canopy + biophysical diagnostics
    /// with closed-form LOO conformal residual intervals.
    Hybrid {
        name: String,
        feat_cache: Arc<FeatCache>,
    },
}

impl Model {
    pub fn sim(name: &str, sim: SimFn) -> Model {
        Model::Sim {
            name: name.to_string(),
            sim,
            cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn ensemble(name: &str, a: SimFn, b: SimFn) -> Model {
        Model::Ensemble {
            name: name.to_string(),
            a,
            b,
            cache_a: Arc::new(Mutex::new(HashMap::new())),
            cache_b: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn hybrid(name: &str) -> Model {
        Model::Hybrid {
            name: name.to_string(),
            feat_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Model::Average => "average",
            Model::Trend => "trend",
            Model::Sim { name, .. }
            | Model::Ensemble { name, .. }
            | Model::Hybrid { name, .. } => name,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn forecast(
        &self,
        region: &Region,
        crop: &str,
        train: &BTreeMap<i32, f64>,
        trend: &Trend,
        year: i32,
        task: Task,
        all_regions: &[Region],
    ) -> Option<Forecast> {
        match self {
            Model::Average => {
                let v: Vec<f64> = train.values().rev().take(TREND_WINDOW).copied().collect();
                let m = v.iter().sum::<f64>() / v.len() as f64;
                let k = inflation(v.len(), 1);
                Some(Forecast {
                    point: m,
                    members: widen(m, v, k),
                })
            }
            Model::Trend => {
                let t = trend.at(year);
                let members: Vec<f64> = trend
                    .ratios
                    .values()
                    .map(|r| (t * (1.0 + r)).max(0.0))
                    .collect();
                let k = inflation(members.len(), 2);
                Some(Forecast {
                    point: t,
                    members: widen(t, members, k),
                })
            }
            Model::Sim { sim, cache, .. } => {
                forecast_sim(sim, cache, region, crop, trend, year, task)
            }
            Model::Ensemble {
                a,
                b,
                cache_a,
                cache_b,
                ..
            } => forecast_ensemble(a, b, cache_a, cache_b, region, crop, trend, year, task),
            Model::Hybrid { feat_cache, .. } => {
                forecast_hybrid(feat_cache, region, crop, trend, year, task, all_regions)
            }
        }
    }
}

fn cached_sim(
    sim: &SimFn,
    cache: &SimCache,
    region: &Region,
    crop: &str,
    y: i32,
    dt: f64,
) -> Option<f64> {
    let key = (
        region.id.clone(),
        crop.to_string(),
        y,
        (dt * 100.0).round() as i32,
    );
    if let Some(v) = cache.lock().ok()?.get(&key) {
        return *v;
    }
    let v = sim(&region.farm, crop, y, dt);
    cache.lock().ok()?.insert(key, v);
    v
}

fn cached_feat(
    cache: &FeatCache,
    region: &Region,
    crop: &str,
    y: i32,
    dt: f64,
) -> Option<BioFeatures> {
    let key = (
        region.id.clone(),
        crop.to_string(),
        y,
        (dt * 100.0).round() as i32,
    );
    if let Some(v) = cache.lock().ok()?.get(&key) {
        return *v;
    }
    let v = extract_features(&region.farm, crop, y, dt);
    cache.lock().ok()?.insert(key, v);
    v
}

fn forecast_sim(
    sim: &SimFn,
    cache: &SimCache,
    region: &Region,
    crop: &str,
    trend: &Trend,
    year: i32,
    task: Task,
) -> Option<Forecast> {
    let run = |y: i32, dt: f64| cached_sim(sim, cache, region, crop, y, dt);
    let years: Vec<i32> = trend.ratios.keys().copied().collect();
    let sims: Vec<(i32, f64)> = years
        .iter()
        .filter_map(|&y| Some((y, run(y, 0.0)?)))
        .collect();
    if sims.len() < 8 {
        return None;
    }
    let ms = sims.iter().map(|s| s.1).sum::<f64>() / sims.len() as f64;
    if ms <= 1e-6 {
        return None;
    }
    let a: Vec<f64> = sims.iter().map(|s| s.1 / ms - 1.0).collect();
    let r: Vec<f64> = sims.iter().map(|s| trend.ratios[&s.0]).collect();
    let saa: f64 = a.iter().map(|x| x * x).sum();
    let lam = if saa > 1e-9 {
        (a.iter().zip(&r).map(|(x, y)| x * y).sum::<f64>() / saa).clamp(0.0, 3.0)
    } else {
        0.0
    };
    let e: Vec<f64> = a.iter().zip(&r).map(|(x, y)| y - lam * x).collect();
    let t = trend.at(year);
    match task {
        Task::EndOfSeason => {
            let ay = run(year, 0.0)? / ms - 1.0;
            let point = (t * (1.0 + lam * ay)).max(0.0);
            let members = e
                .iter()
                .map(|ei| (t * (1.0 + lam * ay + ei)).max(0.0))
                .collect();
            let k = inflation(e.len(), 3);
            Some(Forecast {
                point,
                members: widen(point, members, k),
            })
        }
        Task::InSeason => {
            let slope = warming_slope(&region.farm, year);
            let d_cut = in_season_cutoff(crop);
            let mut members = Vec::with_capacity(sims.len() * e.len());
            for (h, _) in &sims {
                let sf = splice_farm(&region.farm, year, *h, d_cut, slope * f64::from(year - h))?;
                let s = sim(&sf, crop, year, 0.0)?;
                let ah = s / ms - 1.0;
                for ei in &e {
                    members.push((t * (1.0 + lam * ah + ei)).max(0.0));
                }
            }
            let point = members.iter().sum::<f64>() / members.len().max(1) as f64;
            let k = inflation(e.len(), 3);
            Some(Forecast {
                point,
                members: widen(point, members, k),
            })
        }
        Task::PreSeason | Task::Revenue => {
            let slope = warming_slope(&region.farm, year);
            let mut members = Vec::with_capacity(sims.len() * e.len());
            for (h, _) in &sims {
                let s = run(*h, slope * f64::from(year - h))?;
                let ah = s / ms - 1.0;
                for ei in &e {
                    members.push((t * (1.0 + lam * ah + ei)).max(0.0));
                }
            }
            let point = members.iter().sum::<f64>() / members.len() as f64;
            let k = inflation(e.len(), 3);
            Some(Forecast {
                point,
                members: widen(point, members, k),
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn forecast_ensemble(
    sim_a: &SimFn,
    sim_b: &SimFn,
    cache_a: &SimCache,
    cache_b: &SimCache,
    region: &Region,
    crop: &str,
    trend: &Trend,
    year: i32,
    task: Task,
) -> Option<Forecast> {
    let run_a = |y: i32, dt: f64| cached_sim(sim_a, cache_a, region, crop, y, dt);
    let run_b = |y: i32, dt: f64| cached_sim(sim_b, cache_b, region, crop, y, dt);
    let years: Vec<i32> = trend.ratios.keys().copied().collect();
    let pairs: Vec<(i32, f64, f64)> = years
        .iter()
        .filter_map(|&y| Some((y, run_a(y, 0.0)?, run_b(y, 0.0)?)))
        .collect();
    if pairs.len() < 8 {
        return None;
    }
    // Strict walk-forward normalization: means computed ONLY on training years `< year`!
    let ma = pairs.iter().map(|p| p.1).sum::<f64>() / pairs.len() as f64;
    let mb = pairs.iter().map(|p| p.2).sum::<f64>() / pairs.len() as f64;
    if ma <= 1e-6 || mb <= 1e-6 {
        return None;
    }
    let a: Vec<f64> = pairs
        .iter()
        .map(|p| 0.5 * (p.1 / ma + p.2 / mb) - 1.0)
        .collect();
    let r: Vec<f64> = pairs.iter().map(|p| trend.ratios[&p.0]).collect();
    let saa: f64 = a.iter().map(|x| x * x).sum();
    let lam = if saa > 1e-9 {
        (a.iter().zip(&r).map(|(x, y)| x * y).sum::<f64>() / saa).clamp(0.0, 3.0)
    } else {
        0.0
    };
    let e: Vec<f64> = a.iter().zip(&r).map(|(x, y)| y - lam * x).collect();
    let t = trend.at(year);
    match task {
        Task::EndOfSeason => {
            let ay = 0.5 * (run_a(year, 0.0)? / ma + run_b(year, 0.0)? / mb) - 1.0;
            let point = (t * (1.0 + lam * ay)).max(0.0);
            let members = e
                .iter()
                .map(|ei| (t * (1.0 + lam * ay + ei)).max(0.0))
                .collect();
            let k = inflation(e.len(), 3);
            Some(Forecast {
                point,
                members: widen(point, members, k),
            })
        }
        Task::InSeason => {
            let slope = warming_slope(&region.farm, year);
            let d_cut = in_season_cutoff(crop);
            let mut members = Vec::with_capacity(pairs.len() * e.len());
            for (h, _, _) in &pairs {
                let sf = splice_farm(&region.farm, year, *h, d_cut, slope * f64::from(year - h))?;
                let (va, vb) = (sim_a(&sf, crop, year, 0.0)?, sim_b(&sf, crop, year, 0.0)?);
                let ah = 0.5 * (va / ma + vb / mb) - 1.0;
                for ei in &e {
                    members.push((t * (1.0 + lam * ah + ei)).max(0.0));
                }
            }
            let point = members.iter().sum::<f64>() / members.len().max(1) as f64;
            let k = inflation(e.len(), 3);
            Some(Forecast {
                point,
                members: widen(point, members, k),
            })
        }
        Task::PreSeason | Task::Revenue => {
            let slope = warming_slope(&region.farm, year);
            let mut members = Vec::with_capacity(pairs.len() * e.len());
            for (h, _, _) in &pairs {
                let dt = slope * f64::from(year - h);
                let (va, vb) = (run_a(*h, dt)?, run_b(*h, dt)?);
                let ah = 0.5 * (va / ma + vb / mb) - 1.0;
                for ei in &e {
                    members.push((t * (1.0 + lam * ah + ei)).max(0.0));
                }
            }
            let point = members.iter().sum::<f64>() / members.len() as f64;
            let k = inflation(e.len(), 3);
            Some(Forecast {
                point,
                members: widen(point, members, k),
            })
        }
    }
}

/// Cross-region scale-invariant Empirical-Bayes Ridge stacking + biophysical features + LOO conformal intervals.
fn forecast_hybrid(
    cache: &FeatCache,
    region: &Region,
    crop: &str,
    trend: &Trend,
    year: i32,
    task: Task,
    all_regions: &[Region],
) -> Option<Forecast> {
    // 1. Extract target region's training years (< year) strictly from `trend.ratios` (aligned with current climate)
    let train_years: Vec<i32> = trend.ratios.keys().copied().collect();
    let target_raw: Vec<(i32, BioFeatures)> = train_years
        .iter()
        .filter_map(|&y| Some((y, cached_feat(cache, region, crop, y, 0.0)?)))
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
    for peer in all_regions {
        let Some(obs) = peer.observed.get(crop) else {
            continue;
        };
        let peer_train: BTreeMap<i32, f64> = obs.range(..year).map(|(k, v)| (*k, *v)).collect();
        if peer_train.len() < 8 {
            continue;
        }
        let peer_trend = fit_trend(&peer_train, year);
        let peer_raw: Vec<(i32, BioFeatures)> = peer_trend
            .ratios
            .keys()
            .filter_map(|&y| Some((y, cached_feat(cache, peer, crop, y, 0.0)?)))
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
    let alpha_pool = 10.0;
    let (mut w_pool, _) = fit_ridge(&x_pool, &y_pool, alpha_pool, [0.0; N_FEAT])?;
    w_pool[0] = w_pool[0].max(0.0);
    w_pool[1] = w_pool[1].max(0.0);

    // 4. Step B: Empirical-Bayes regional shrinkage toward `w_pool` (higher shrinkage cuts small-n variance)
    let alpha_reg = 14.0;
    let (w_reg, a_inv) = fit_ridge(&x_reg, &y_reg_z, alpha_reg, w_pool)?;

    // 5. Exact closed-form Leave-One-Out conformal residuals (Allen PRESS / Jackknife+ style)
    let mut loo_res: Vec<f64> = Vec::with_capacity(x_reg.len());
    for (x, &y_z) in x_reg.iter().zip(&y_reg_z) {
        let pred_z = dot(&w_reg, x);
        let h_ii = quad(x, &a_inv).clamp(0.0, 0.65);
        loo_res.push(sy_reg * (y_z - pred_z) / (1.0 - h_ii));
    }
    let r_mean = loo_res.iter().sum::<f64>() / loo_res.len().max(1) as f64;
    for r in &mut loo_res {
        *r -= r_mean;
    }
    let k_eos = inflation(loo_res.len(), 3) * (1.0 + 1.1 / loo_res.len().max(4) as f64);
    let k_prob = inflation(loo_res.len(), 2);
    let t = trend.at(year);

    match task {
        Task::EndOfSeason => {
            let fy = cached_feat(cache, region, crop, year, 0.0)?;
            let xy = norm.transform(fy);
            let yhat = (sy_reg * dot(&w_reg, &xy)).clamp(-0.85, 1.5);
            let point = (t * (1.0 + yhat)).max(0.0);
            let members = loo_res
                .iter()
                .map(|ei| (t * (1.0 + yhat + k_eos * ei)).max(0.0))
                .collect();
            Some(Forecast { point, members })
        }
        Task::InSeason => {
            let slope = warming_slope(&region.farm, year);
            let d_cut = in_season_cutoff(crop);
            let w_rel = w_reg.map(|v| v * sy_reg);
            let ndvi_adj = ndvi_residual_adjustment(
                region,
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
                let sf = splice_farm(&region.farm, year, h, d_cut, slope * f64::from(year - h))?;
                let fh = extract_features(&sf, crop, year, 0.0)?;
                let xh = norm.transform(fh);
                let yhat = (sy_reg * dot(&w_reg, &xh) + ndvi_adj).clamp(-0.85, 1.5);
                for ei in &loo_res {
                    members.push((t * (1.0 + yhat + k_prob * ei)).max(0.0));
                }
            }
            let point = members.iter().sum::<f64>() / members.len().max(1) as f64;
            Some(Forecast { point, members })
        }
        Task::PreSeason | Task::Revenue => {
            let slope = warming_slope(&region.farm, year);
            let mut members = Vec::with_capacity(target_raw.len() * loo_res.len());
            for &(h, _) in &target_raw {
                let fh = cached_feat(cache, region, crop, h, slope * f64::from(year - h))?;
                let xh = norm.transform(fh);
                let yhat = (sy_reg * dot(&w_reg, &xh)).clamp(-0.85, 1.5);
                for ei in &loo_res {
                    members.push((t * (1.0 + yhat + k_prob * ei)).max(0.0));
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
    region: &Region,
    crop: &str,
    target_raw: &[(i32, BioFeatures)],
    x_reg: &[[f64; N_FEAT]],
    y_reg: &[f64],
    w_reg: &[f64; N_FEAT],
    year: i32,
    d_cut: usize,
) -> f64 {
    let Some(cur_ndvi) = ndvi_up_to(region, year, crop, d_cut) else {
        return 0.0;
    };
    let mut pairs: Vec<(f64, f64)> = Vec::new();
    for ((y, _), (x, &obs_r)) in target_raw.iter().zip(x_reg.iter().zip(y_reg)) {
        if let Some(nv) = ndvi_up_to(region, *y, crop, d_cut) {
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

/// Observed warming trend (°C/yr) of the growing-season (Apr-Sep) mean temperature, from the weather years before
/// `year` only.
pub fn warming_slope(farm: &PreparedFarm, year: i32) -> f64 {
    let pts: Vec<(f64, f64)> = farm
        .record_years
        .iter()
        .filter(|&&y| y < year)
        .filter_map(|y| {
            let w = farm.weather_by_year.get(y)?;
            let n = w.days().min(273);
            let t = (90..n).map(|d| 0.5 * (w.tmax[d] + w.tmin[d])).sum::<f64>()
                / (n - 90).max(1) as f64;
            Some((f64::from(*y), t))
        })
        .collect();
    if pts.len() < 10 {
        return 0.0;
    }
    let n = pts.len() as f64;
    let (mx, my) = (
        pts.iter().map(|p| p.0).sum::<f64>() / n,
        pts.iter().map(|p| p.1).sum::<f64>() / n,
    );
    let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
    (pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>() / sxx).clamp(-0.05, 0.15)
}
