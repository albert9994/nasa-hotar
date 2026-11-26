//! Benchmark models: `average`, `trend`, single crop simulators, leak-free `hotar-ensemble`, and
//! `hotar-hybrid` (cross-region Empirical-Bayes Ridge stacking + biophysical diagnostics + LOO conformal intervals).

use crate::data::Region;
pub use hotar_core::forecast::{
    extract_features, fit_trend, in_season_cutoff, inflation, splice_farm, trend_forecast,
    warming_slope, widen, BioFeatures, Forecast, HybridParams, Trend, NDVI_COMPOSITE_SPAN,
    TREND_WINDOW,
};
use hotar_core::forecast::{
    forecast_hybrid, AnalogParams, ClimateIndices, FeatureSource, ForecastTask, Query, Series,
};
use hotar_core::PreparedFarm;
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

/// Mean MODIS NDVI of the region's `year` over the composites that are complete by `d_cut` (see
/// `hotar_core::forecast::ndvi_up_to`).
pub fn ndvi_up_to(region: &Region, year: i32, crop: &str, d_cut: usize) -> Option<f64> {
    hotar_core::forecast::ndvi_up_to(&region.ndvi, year, crop, d_cut)
}

/// A crop simulator: `(farm, crop, year, ΔT °C) -> yield t/ha`.
pub type SimFn = Arc<dyn Fn(&PreparedFarm, &str, i32, f64) -> Option<f64> + Send + Sync>;

type SimCacheMap = Mutex<HashMap<(String, String, i32, i32), Option<f64>>>;

/// Memo of one crop simulator's results, shareable by every model that uses that simulator (`hotar-fao56`,
/// `hotar-ensemble`, ...): `(region, crop, year, dT)` for the plain runs and `(region, crop, test year, history
/// year)` for the in-season spliced runs (the splice's cutoff and warming shift are functions of those and the
/// crop). Results are deterministic functions of their key, so sharing never changes a number.
#[derive(Default)]
pub struct SimCache {
    plain: SimCacheMap,
    spliced: SimCacheMap,
}

impl SimCache {
    pub fn shared() -> Arc<SimCache> {
        Arc::new(SimCache::default())
    }
}

type FeatCache = Mutex<HashMap<(String, String, i32, i32), Option<BioFeatures>>>;

pub enum Model {
    Average,
    Trend,
    /// Trend + simulated anomaly around one crop simulator, or around the equal-weight relative-anomaly ensemble of
    /// several (each member's mean is computed strictly on the training years `< Y`).
    Anomaly {
        name: String,
        members: Vec<(SimFn, Arc<SimCache>)>,
    },
    /// Cross-region Empirical-Bayes Ridge stacking of FAO-56 + Canopy + biophysical diagnostics
    /// with closed-form LOO conformal residual intervals.
    Hybrid {
        name: String,
        feat_cache: Arc<FeatCache>,
        params: HybridParams,
        /// Pre-season analog weighting by the end-of-year climate state (`None`: equal weights).
        climate: Option<Arc<ClimateIndices>>,
        /// Pre-season analog weighting by the region's SEAS5 forecast (1 March information).
        seas5: bool,
    },
}

impl Model {
    pub fn sim(name: &str, sim: SimFn) -> Model {
        Model::anomaly(name, vec![sim])
    }

    pub fn ensemble(name: &str, a: SimFn, b: SimFn) -> Model {
        Model::anomaly(name, vec![a, b])
    }

    /// Like [`Model::sim`], reading and filling a memo shared with other models of the same simulator.
    pub fn sim_shared(name: &str, sim: SimFn, cache: &Arc<SimCache>) -> Model {
        Model::anomaly_shared(name, vec![(sim, cache.clone())])
    }

    /// Like [`Model::ensemble`] with shared simulator memos.
    pub fn ensemble_shared(
        name: &str,
        a: (SimFn, &Arc<SimCache>),
        b: (SimFn, &Arc<SimCache>),
    ) -> Model {
        Model::anomaly_shared(name, vec![(a.0, a.1.clone()), (b.0, b.1.clone())])
    }

    pub fn anomaly_shared(name: &str, members: Vec<(SimFn, Arc<SimCache>)>) -> Model {
        Model::Anomaly {
            name: name.to_string(),
            members,
        }
    }

    /// Trend + anomaly of the equal-weight mean of the simulators' relative anomalies (one member = a single
    /// simulator).
    pub fn anomaly(name: &str, sims: Vec<SimFn>) -> Model {
        Model::Anomaly {
            name: name.to_string(),
            members: sims.into_iter().map(|f| (f, SimCache::shared())).collect(),
        }
    }

    pub fn hybrid(name: &str) -> Model {
        Model::hybrid_with(name, HybridParams::default())
    }

    pub fn hybrid_with(name: &str, params: HybridParams) -> Model {
        Model::Hybrid {
            name: name.to_string(),
            feat_cache: Arc::new(Mutex::new(HashMap::new())),
            params,
            climate: None,
            seas5: false,
        }
    }

    /// A copy of a hybrid under another name that weights its pre-season analog years by the region's SEAS5
    /// forecast (sharing the feature memo).
    pub fn hybrid_with_seas5(&self, name: &str) -> Option<Model> {
        match self {
            Model::Hybrid {
                feat_cache, params, ..
            } => Some(Model::Hybrid {
                name: name.to_string(),
                feat_cache: feat_cache.clone(),
                params: *params,
                climate: None,
                seas5: true,
            }),
            _ => None,
        }
    }

    /// A copy of a hybrid under another name that weights its pre-season analog years by the climate state
    /// (sharing the feature memo).
    pub fn hybrid_with_climate(&self, name: &str, ci: Arc<ClimateIndices>) -> Option<Model> {
        match self {
            Model::Hybrid {
                feat_cache, params, ..
            } => Some(Model::Hybrid {
                name: name.to_string(),
                feat_cache: feat_cache.clone(),
                params: *params,
                climate: Some(ci),
                seas5: false,
            }),
            _ => None,
        }
    }

    /// A hybrid that shares the biophysical-feature cache of another one (the features do not depend on the
    /// hyper-parameters, so a tuning grid computes every simulated season once).
    pub fn hybrid_sharing(&self, params: HybridParams) -> Option<Model> {
        match self {
            Model::Hybrid {
                name,
                feat_cache,
                climate,
                seas5,
                ..
            } => Some(Model::Hybrid {
                name: name.clone(),
                feat_cache: feat_cache.clone(),
                params,
                climate: climate.clone(),
                seas5: *seas5,
            }),
            _ => None,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Model::Average => "average",
            Model::Trend => "trend",
            Model::Anomaly { name, .. } | Model::Hybrid { name, .. } => name,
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
            Model::Trend => Some(trend_forecast(trend, year)),
            Model::Anomaly { members, .. } => {
                forecast_anomaly(members, region, crop, trend, year, task)
            }
            Model::Hybrid {
                feat_cache,
                params,
                climate,
                seas5,
                ..
            } => {
                let task = match task {
                    Task::EndOfSeason => ForecastTask::EndOfSeason,
                    Task::InSeason => ForecastTask::InSeason,
                    Task::PreSeason | Task::Revenue => ForecastTask::PreSeason,
                };
                run_hybrid(
                    feat_cache,
                    params,
                    region,
                    all_regions,
                    trend,
                    Query {
                        crop,
                        year,
                        task,
                        climate: climate.as_deref().map(|c| (c, AnalogParams::default())),
                        seasonal: (*seas5 && !region.seas5.by_year.is_empty())
                            .then_some(&region.seas5),
                    },
                )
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
    if let Some(v) = cache.plain.lock().ok()?.get(&key) {
        return *v;
    }
    let v = sim(&region.farm, crop, y, dt);
    cache.plain.lock().ok()?.insert(key, v);
    v
}

/// The simulator on the in-season spliced farm of test year `y` and history year `h` (observed weather up to
/// `d_cut`, the weather of `h` after it, warming-shifted by `dt`), memoised per `(region, crop, y, h)`.
#[allow(clippy::too_many_arguments)]
fn cached_spliced_sim(
    sim: &SimFn,
    cache: &SimCache,
    region: &Region,
    crop: &str,
    y: i32,
    h: i32,
    d_cut: usize,
    dt: f64,
) -> Option<f64> {
    let key = (region.id.clone(), crop.to_string(), y, h);
    if let Some(v) = cache.spliced.lock().ok()?.get(&key) {
        return *v;
    }
    let v = splice_farm(&region.farm, y, h, d_cut, dt).and_then(|sf| sim(&sf, crop, y, 0.0));
    cache.spliced.lock().ok()?.insert(key, v);
    v
}

/// The biophysical features of the hybrid, memoised per `(region, crop, year, dT)`.
struct CachedFeatures<'a>(&'a FeatCache);

impl FeatureSource for CachedFeatures<'_> {
    fn features(&self, series: &Series, crop: &str, year: i32, dt: f64) -> Option<BioFeatures> {
        let key = (
            series.id.to_string(),
            crop.to_string(),
            year,
            (dt * 100.0).round() as i32,
        );
        if let Some(v) = self.0.lock().ok()?.get(&key) {
            return *v;
        }
        let v = extract_features(series.farm, crop, year, dt);
        self.0.lock().ok()?.insert(key, v);
        v
    }
}

fn series_of<'a>(r: &'a Region, crop: &str) -> Option<Series<'a>> {
    Some(Series {
        id: &r.id,
        farm: &r.farm,
        observed: r.observed.get(crop)?,
        ndvi: &r.ndvi,
    })
}

/// The hybrid forecast of `region` through the core's pure `forecast_hybrid`, with every region that observed
/// `crop` as the cross-region pool.
fn run_hybrid(
    cache: &FeatCache,
    params: &HybridParams,
    region: &Region,
    all_regions: &[Region],
    trend: &Trend,
    query: Query,
) -> Option<Forecast> {
    let target = series_of(region, query.crop)?;
    let peers: Vec<Series> = all_regions
        .iter()
        .filter_map(|r| series_of(r, query.crop))
        .collect();
    forecast_hybrid(
        &CachedFeatures(cache),
        params,
        &target,
        &peers,
        trend,
        query,
    )
}

/// Trend + simulated anomaly. For every training year the simulators' yields are normalised by their own mean over
/// the training years (strictly `< year`), the anomaly is their average minus one, and the relative residuals of
/// the trend are regressed on it (`lam`, clamped to `0..=3`); the ensemble is the trend scaled by the anomaly of
/// every historical weather year (pre-season, with the observed warming trend added) or of the spliced weather
/// (in-season), plus the residual spread. One member = a single simulator, two = the equal-weight ensemble.
fn forecast_anomaly(
    sims: &[(SimFn, Arc<SimCache>)],
    region: &Region,
    crop: &str,
    trend: &Trend,
    year: i32,
    task: Task,
) -> Option<Forecast> {
    let k = sims.len() as f64;
    let run = |m: usize, y: i32, dt: f64| cached_sim(&sims[m].0, &sims[m].1, region, crop, y, dt);
    let run_all =
        |y: i32, dt: f64| -> Option<Vec<f64>> { (0..sims.len()).map(|m| run(m, y, dt)).collect() };
    let years: Vec<i32> = trend.ratios.keys().copied().collect();
    let rows: Vec<(i32, Vec<f64>)> = years
        .iter()
        .filter_map(|&y| Some((y, run_all(y, 0.0)?)))
        .collect();
    if rows.len() < 8 {
        return None;
    }
    // strict walk-forward normalisation: means computed ONLY on training years `< year`
    let means: Vec<f64> = (0..sims.len())
        .map(|m| rows.iter().map(|r| r.1[m]).sum::<f64>() / rows.len() as f64)
        .collect();
    if means.iter().any(|&m| m <= 1e-6) {
        return None;
    }
    let anomaly = |vals: &[f64]| -> f64 {
        vals.iter().zip(&means).map(|(v, m)| v / m).sum::<f64>() / k - 1.0
    };
    let a: Vec<f64> = rows.iter().map(|r| anomaly(&r.1)).collect();
    let r: Vec<f64> = rows.iter().map(|r| trend.ratios[&r.0]).collect();
    let saa: f64 = a.iter().map(|x| x * x).sum();
    let lam = if saa > 1e-9 {
        (a.iter().zip(&r).map(|(x, y)| x * y).sum::<f64>() / saa).clamp(0.0, ANOMALY_LAM_MAX)
    } else {
        0.0
    };
    let e: Vec<f64> = a.iter().zip(&r).map(|(x, y)| y - lam * x).collect();
    let t = trend.at(year);
    let mut members = Vec::with_capacity(rows.len() * e.len());
    let spread = inflation(e.len(), 3);
    match task {
        Task::EndOfSeason => {
            let ay = anomaly(&run_all(year, 0.0)?);
            let point = (t * (1.0 + lam * ay)).max(0.0);
            let members = e
                .iter()
                .map(|ei| (t * (1.0 + lam * ay + ei)).max(0.0))
                .collect();
            Some(Forecast {
                point,
                members: widen(point, members, spread),
            })
        }
        Task::InSeason | Task::PreSeason | Task::Revenue => {
            let slope = warming_slope(&region.farm, year);
            let d_cut = in_season_cutoff(crop);
            for (h, _) in &rows {
                let dt = slope * f64::from(year - h);
                let vals = if task == Task::InSeason {
                    sims.iter()
                        .map(|(f, c)| cached_spliced_sim(f, c, region, crop, year, *h, d_cut, dt))
                        .collect::<Option<Vec<f64>>>()?
                } else {
                    run_all(*h, dt)?
                };
                let ah = anomaly(&vals);
                for ei in &e {
                    members.push((t * (1.0 + lam * ah + ei)).max(0.0));
                }
            }
            let point = members.iter().sum::<f64>() / members.len().max(1) as f64;
            Some(Forecast {
                point,
                members: widen(point, members, spread),
            })
        }
    }
}

/// Upper clamp of the anomaly loading `lam`.
const ANOMALY_LAM_MAX: f64 = 3.0;
