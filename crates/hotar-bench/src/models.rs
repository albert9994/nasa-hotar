//! Benchmark models: `average`, `trend`, and any crop simulator wrapped as trend + simulated anomaly.

use crate::data::Region;
use hotar_core::PreparedFarm;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Task {
    EndOfSeason,
    PreSeason,
    Revenue,
}

impl Task {
    pub fn title(self) -> &'static str {
        match self {
            Task::EndOfSeason => "End of season (weather of the year known)",
            Task::PreSeason => "Pre-season (probabilistic, no weather of the year)",
            Task::Revenue => "Pre-season gross revenue (yield x real price)",
        }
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

pub enum Model {
    Average,
    Trend,
    /// Trend + simulated anomaly (JRC MARS style) around a crop simulator.
    Sim {
        name: String,
        sim: SimFn,
        cache: Arc<SimCache>,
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

    pub fn name(&self) -> &str {
        match self {
            Model::Average => "average",
            Model::Trend => "trend",
            Model::Sim { name, .. } => name,
        }
    }

    pub fn forecast(
        &self,
        region: &Region,
        crop: &str,
        train: &BTreeMap<i32, f64>,
        trend: &Trend,
        year: i32,
        task: Task,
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
                let run = |y: i32, dt: f64| -> Option<f64> {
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
                };
                // simulated and observed relative anomalies over the trend window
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
                // how much of a simulated anomaly shows up in the county yield, fitted on training years only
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
                    Task::PreSeason | Task::Revenue => {
                        // past weather years brought to the target year's climate with the observed warming trend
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
        }
    }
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
