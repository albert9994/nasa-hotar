//! **hotar-bench**: Hotar's own yield and income benchmark (built from primary public sources and our own
//! walk-forward protocol).
//!
//! * **Data** (`data`): every region with observed sub-national yields (`validation/<farm>.json`: INS TEMPO for
//!   Romanian counties, USDA NASS for US counties), its weather record, MODIS NDVI, and soil (the farm pack, *with
//!   its yield calibration removed* so nothing fitted on the test years leaks in), and World Bank Pink Sheet prices.
//! * **Tasks**:
//!   * `endOfSeason` - estimate the yield of year Y knowing Y's weather;
//!   * `inSeason` - mid-season forecast using observed weather & MODIS NDVI up to cutoff DOY + ESP weather ensemble;
//!   * `preSeason` - a probabilistic forecast of Y with no weather of Y (what Hotar's futures do);
//!   * `revenue` - pre-season forecast of gross revenue (yield x real price), with price uncertainty.
//! * **Protocol**: walk-forward. For each test year Y, models see only observed yields of years < Y (at least
//!   `min_train`), pre-season models only weather of years < Y, and in-season models only weather/NDVI <= cutoff DOY.
//! * **Models** (`models`): `average`, `trend`, single crop simulators (`hotar-fao56`, `hotar-canopy`), leak-free
//!   `hotar-ensemble`, and `hotar-hybrid` (cross-region Empirical-Bayes Ridge + biophysical diagnostics + LOO conformal).
//! * **Scores** (`metrics`): RMSE, NRMSE, MAPE, skill vs trend, CRPS, 80 % / 90 % interval coverage, Brier score of
//!   a bad year (yield below 85 % of the trend expectation).

pub mod data;
pub mod metrics;
pub mod models;

use data::{PriceTable, Region};
use metrics::{Scores, Summary};
use models::{fit_trend, Model, Task};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::BTreeMap;

/// All four tasks scored by the benchmark.
pub const ALL_TASKS: [Task; 4] = [
    Task::EndOfSeason,
    Task::InSeason,
    Task::PreSeason,
    Task::Revenue,
];

/// Benchmark settings.
#[derive(Debug, Clone)]
pub struct Protocol {
    /// First test year.
    pub first_test: i32,
    pub last_test: i32,
    /// Minimum number of observed training years.
    pub min_train: usize,
    /// A bad year: yield below this share of the trend expectation.
    pub bad_share: f64,
}

impl Default for Protocol {
    fn default() -> Self {
        Self {
            first_test: 2006,
            last_test: 2025,
            min_train: 12,
            bad_share: 0.85,
        }
    }
}

/// One scored group.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub region: String,
    pub crop: String,
    pub model: String,
    pub task: Task,
    pub scores: Summary,
}

/// The full report.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub protocol: String,
    pub rows: Vec<Row>,
    /// Per model and task over every region and crop.
    pub overall: Vec<Row>,
}

/// Runs every model on every region, crop and test year.
pub fn run(regions: &[Region], models: &[Model], prices: &PriceTable, pr: &Protocol) -> Report {
    let jobs: Vec<(usize, String)> = regions
        .iter()
        .enumerate()
        .flat_map(|(i, r)| r.observed.keys().map(move |c| (i, c.clone())))
        .collect();
    let groups: Vec<Vec<(String, Task, Scores)>> = jobs
        .par_iter()
        .map(|(ri, crop)| score_group(&regions[*ri], crop, models, prices, pr, regions))
        .collect();

    let mut rows = Vec::new();
    let mut overall: BTreeMap<(String, Task), Scores> = BTreeMap::new();
    for ((ri, crop), g) in jobs.iter().zip(groups) {
        for (model, task, sc) in g {
            if sc.n == 0 {
                continue;
            }
            overall.entry((model.clone(), task)).or_default().merge(&sc);
            rows.push(Row {
                region: regions[*ri].id.clone(),
                crop: crop.clone(),
                model,
                task,
                scores: sc.summary(),
            });
        }
    }
    Report {
        protocol: format!(
            "walk-forward {}-{}, >= {} training years, bad year < {:.0} % of trend",
            pr.first_test,
            pr.last_test,
            pr.min_train,
            pr.bad_share * 100.0
        ),
        rows,
        overall: overall
            .into_iter()
            .map(|((model, task), sc)| Row {
                region: "all".into(),
                crop: "all".into(),
                model,
                task,
                scores: sc.summary(),
            })
            .collect(),
    }
}

fn score_group(
    region: &Region,
    crop: &str,
    models: &[Model],
    prices: &PriceTable,
    pr: &Protocol,
    all_regions: &[Region],
) -> Vec<(String, Task, Scores)> {
    let obs = &region.observed[crop];
    let mut out: Vec<(String, Task, Scores)> = Vec::new();
    for m in models {
        for task in ALL_TASKS {
            out.push((m.name().to_string(), task, Scores::default()));
        }
    }
    let nt = ALL_TASKS.len();
    for y in pr.first_test..=pr.last_test {
        let Some(&truth) = obs.get(&y) else { continue };
        let train: BTreeMap<i32, f64> = obs.range(..y).map(|(k, v)| (*k, *v)).collect();
        if train.len() < pr.min_train {
            continue;
        }
        let trend = fit_trend(&train, y);
        let ref_point = trend.at(y);
        let bad_line = pr.bad_share * ref_point;
        let bad = truth < bad_line;
        let price = prices.forecast(crop, y);
        for (mi, m) in models.iter().enumerate() {
            for (ti, task) in ALL_TASKS.into_iter().enumerate() {
                let slot = &mut out[mi * nt + ti].2;
                match task {
                    Task::EndOfSeason | Task::InSeason | Task::PreSeason => {
                        let Some(f) = m.forecast(region, crop, &train, &trend, y, task, all_regions)
                        else {
                            continue;
                        };
                        let p_bad = f.members.iter().filter(|v| **v < bad_line).count() as f64
                            / f.members.len().max(1) as f64;
                        slot.add(
                            f.point,
                            Some(&f.members),
                            truth,
                            ref_point,
                            Some((p_bad, bad)),
                        );
                    }
                    Task::Revenue => {
                        let (Some(f), Some(pf)) = (
                            m.forecast(
                                region,
                                crop,
                                &train,
                                &trend,
                                y,
                                Task::PreSeason,
                                all_regions,
                            ),
                            price.as_ref(),
                        ) else {
                            continue;
                        };
                        let Some(p_true) = prices.actual(crop, y) else {
                            continue;
                        };
                        let mut rev = Vec::with_capacity(f.members.len() * pf.len());
                        for a in &f.members {
                            for b in pf {
                                rev.push(a * b);
                            }
                        }
                        let point = f.point * pf.iter().sum::<f64>() / pf.len() as f64;
                        let ref_rev = ref_point * pf.iter().sum::<f64>() / pf.len() as f64;
                        slot.add(point, Some(&rev), truth * p_true, ref_rev, None);
                    }
                }
            }
        }
    }
    out
}

/// The regions with only the given crops' observations (to compare models on the same cases).
pub fn restrict(regions: &[Region], crops: &[&str]) -> Vec<Region> {
    regions
        .iter()
        .map(|r| {
            let mut r = r.clone();
            r.observed.retain(|c, _| crops.contains(&c.as_str()));
            r
        })
        .filter(|r| !r.observed.is_empty())
        .collect()
}

/// Markdown summary of a report.
pub fn markdown(rep: &Report) -> String {
    let mut s = String::new();
    s.push_str(&format!("Protocol: {}.\n\n", rep.protocol));
    for task in ALL_TASKS {
        s.push_str(&format!("### {}\n\n", task.title()));
        s.push_str("| model | n | NRMSE % | skill vs trend | CRPS % | cover 80 % | cover 90 % | Brier (bad year) |\n");
        s.push_str("|---|---:|---:|---:|---:|---:|---:|---:|\n");
        for r in rep.overall.iter().filter(|r| r.task == task) {
            let o = |v: Option<f64>| v.map_or("-".to_string(), |x| format!("{x}"));
            s.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                r.model,
                r.scores.n,
                r.scores.nrmse_pct,
                r.scores.skill_vs_trend,
                o(r.scores.crps_pct),
                o(r.scores.coverage80),
                o(r.scores.coverage90),
                if task == Task::Revenue {
                    "-".into()
                } else {
                    o(r.scores.brier_bad_year)
                }
            ));
        }
        s.push('\n');
    }
    s
}
