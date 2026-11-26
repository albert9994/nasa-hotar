//! Causal biophysical features of a simulated season, in-season weather splicing and the NDVI window.

use crate::canopy::{self, CanopyOptions};
use crate::et0::DEW_SHIFT;
use crate::season::simulate_season;
use crate::{PreparedFarm, SimOptions, WeatherYear};
use std::collections::{BTreeMap, HashMap};

/// Number of features of the hybrid regression.
pub const N_FEAT: usize = 5;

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

/// Extracts the 5 causal biophysical diagnostics for one simulated year.
pub fn extract_features(
    farm: &PreparedFarm,
    crop: &str,
    year: i32,
    dt: f64,
) -> Option<BioFeatures> {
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

/// Mid-season forecast cutoff day-of-year (1-based, inclusive):
/// winter and early-spring crops at DOY 165 (~June 14, mid grain fill);
/// summer crops at DOY 205 (~July 24, flowering / silking).
pub fn in_season_cutoff(crop: &str) -> usize {
    match crop {
        "wheat" | "barley" | "rapeseed" | "pea" => 165,
        _ => 205,
    }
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
        gwet_normals: farm.gwet_normals.clone(),
        has_ndvi: farm.has_ndvi,
        has_scenarios: false,
        scenarios_raw: None,
        imputed_values: 0,
    })
}

/// Days a MODIS MOD13Q1 composite spans: its label is the first day of a 16-day period (`modis_date` `A<yyyy><ddd>`
/// in `pipeline/ndvi/fetch_ndvi.py`), so a composite labelled `d` contains observations up to day `d + 15`.
pub const NDVI_COMPOSITE_SPAN: usize = 15;

/// MODIS NDVI of one farm: year -> sorted `(doy, ndvi)` composites.
pub type NdviSeries = BTreeMap<i32, Vec<(usize, f64)>>;

/// Mean MODIS NDVI of `year` over the composites that are complete by `d_cut` (inclusive): label day in the active
/// window and `label + 15 <= d_cut` (a composite straddling the cutoff already contains later observations).
pub fn ndvi_up_to(ndvi: &NdviSeries, year: i32, crop: &str, d_cut: usize) -> Option<f64> {
    let pts = ndvi.get(&year)?;
    let d_lo = match crop {
        "wheat" | "barley" | "rapeseed" | "pea" => 90,
        _ => 135,
    };
    let vals: Vec<f64> = pts
        .iter()
        .filter(|&&(d, _)| d >= d_lo && d + NDVI_COMPOSITE_SPAN <= d_cut)
        .map(|&(_, v)| v)
        .collect();
    if vals.len() < 2 {
        return None;
    }
    Some(vals.iter().sum::<f64>() / vals.len() as f64)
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

/// Per-region z-score normalization parameters fitted strictly on training years `< Y`.
pub struct RegionNorm {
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
    pub fn fit(feats: &[BioFeatures]) -> Option<Self> {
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

    pub fn transform(&self, f: BioFeatures) -> [f64; N_FEAT] {
        [
            ((f.fao_y - self.m_fao) / self.sd_fao).clamp(-3.0, 3.0),
            ((f.can_y - self.m_can) / self.sd_can).clamp(-3.0, 3.0),
            ((f.tra_ratio - self.m_tra) / self.sd_tra).clamp(-3.0, 3.0),
            ((f.flower_vpd - self.m_vpd) / self.sd_vpd).clamp(-3.0, 3.0),
            ((f.excess_water - self.m_wet) / self.sd_wet).clamp(-3.0, 3.0),
        ]
    }
}
