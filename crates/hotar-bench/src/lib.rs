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
//!   Causality is verified structurally: `tests/bench.rs` re-prepares truncated packs (nothing from Y on) and
//!   requires bit-identical forecasts. The last years (`holdout_from`..) are a frozen holdout: `hotar-hybrid`'s
//!   hyper-parameters are tuned on the earlier test years only (`tune_hybrid`).
//! * **Models** (`models`): `average`, `trend`, single crop simulators (`hotar-fao56`, `hotar-canopy`), leak-free
//!   `hotar-ensemble`, and `hotar-hybrid` (cross-region Empirical-Bayes Ridge + biophysical diagnostics + LOO conformal).
//! * **Scores** (`metrics`): RMSE, NRMSE, MAPE, skill vs trend, *fair* CRPS (ensemble-size neutral), 80 % / 90 %
//!   interval coverage, Brier score of a bad year (yield below 85 % of the trend expectation); aggregate rows carry
//!   95 % year-cluster bootstrap intervals.

pub mod data;
pub mod hash;
pub mod metrics;
pub mod models;
pub mod provenance;

use data::{PriceTable, Region};
use metrics::{crps, year_resamples, Scores, Summary, BOOTSTRAP_REPLICATES, BOOTSTRAP_SEED};
use models::{fit_trend, trend_forecast, Forecast, HybridParams, Model, Task};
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
    /// First year of the frozen holdout (`holdout_from..=last_test`); hyper-parameters are tuned on the test years
    /// before it.
    pub holdout_from: i32,
    /// The tasks to score.
    pub tasks: Vec<Task>,
}

impl Default for Protocol {
    fn default() -> Self {
        Self {
            first_test: 2006,
            last_test: 2025,
            min_train: 12,
            bad_share: 0.85,
            holdout_from: 2023,
            tasks: ALL_TASKS.to_vec(),
        }
    }
}

/// Why a run was refused.
#[derive(Debug, Clone)]
pub enum RunError {
    /// The in-season task needs the county's own NDVI and soil; these regions' packs inherit them from a donor.
    InheritedLayers { regions: Vec<(String, Vec<String>)> },
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::InheritedLayers { regions } => {
                let list: Vec<String> = regions
                    .iter()
                    .map(|(id, l)| format!("{id} [{}]", l.join(", ")))
                    .collect();
                write!(
                    f,
                    "refusing the in-season task: {} region(s) carry NDVI/soil copied from a donor county \
                     (meta.inherited), so NDVI-dependent skill would be scored against another county's layers: {}. \
                     Drop the in-season task (`--tasks endOfSeason,preSeason,revenue`) or rebuild those packs from \
                     measured NDVI and soil.",
                    regions.len(),
                    list.join("; ")
                )
            }
        }
    }
}

impl std::error::Error for RunError {}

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

/// Scores of one `(region, crop, model, task)` with their per-year breakdown (kept for re-aggregation).
#[derive(Debug, Clone)]
struct Group {
    region: String,
    crop: String,
    model: String,
    task: Task,
    scores: Scores,
}

/// The full report.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub protocol: String,
    pub rows: Vec<Row>,
    /// Per model and task over every region, crop and test year, with year-cluster bootstrap intervals.
    pub overall: Vec<Row>,
    /// `overall` restricted to the test years before the holdout (the window `hotar-hybrid` was tuned on).
    pub development: Vec<Row>,
    /// `overall` restricted to the frozen holdout test years (untouched by tuning).
    pub holdout: Vec<Row>,
    #[serde(skip)]
    groups: Vec<Group>,
    #[serde(skip)]
    first_test: i32,
    #[serde(skip)]
    last_test: i32,
    #[serde(skip)]
    holdout_from: i32,
    #[serde(skip)]
    tasks: Vec<Task>,
    #[serde(skip)]
    description: String,
}

impl Report {
    fn assemble(groups: Vec<Group>, pr: &Protocol) -> Report {
        let years: Vec<i32> = (pr.first_test..=pr.last_test).collect();
        let resamples = year_resamples(&years, BOOTSTRAP_REPLICATES, BOOTSTRAP_SEED);
        let mut rows = Vec::new();
        let mut overall: BTreeMap<(String, Task), Scores> = BTreeMap::new();
        for g in &groups {
            if g.scores.n() == 0 {
                continue;
            }
            overall
                .entry((g.model.clone(), g.task))
                .or_default()
                .merge(&g.scores);
            rows.push(Row {
                region: g.region.clone(),
                crop: g.crop.clone(),
                model: g.model.clone(),
                task: g.task,
                scores: g.scores.summary(),
            });
        }
        let agg = |lo: i32, hi: i32| -> Vec<Row> {
            overall
                .iter()
                .filter_map(|((model, task), sc)| {
                    let w = if (lo, hi) == (pr.first_test, pr.last_test) {
                        sc.clone()
                    } else {
                        sc.window(lo, hi)
                    };
                    (w.n() > 0).then(|| Row {
                        region: "all".into(),
                        crop: "all".into(),
                        model: model.clone(),
                        task: *task,
                        scores: w.summary_with_ci(&resamples),
                    })
                })
                .collect()
        };
        Report {
            protocol: describe(pr),
            description: describe(pr),
            rows,
            overall: agg(pr.first_test, pr.last_test),
            development: agg(pr.first_test, pr.holdout_from - 1),
            holdout: agg(pr.holdout_from, pr.last_test),
            groups,
            first_test: pr.first_test,
            last_test: pr.last_test,
            holdout_from: pr.holdout_from,
            tasks: pr.tasks.clone(),
        }
    }

    /// The same report restricted to some crops (all models scored on the same cases), re-aggregated from the
    /// per-group scores without re-running anything.
    pub fn subset(&self, crops: &[&str]) -> Report {
        let pr = Protocol {
            first_test: self.first_test,
            last_test: self.last_test,
            holdout_from: self.holdout_from,
            tasks: self.tasks.clone(),
            ..Protocol::default()
        };
        let groups = self
            .groups
            .iter()
            .filter(|g| crops.contains(&g.crop.as_str()))
            .cloned()
            .collect();
        let mut rep = Report::assemble(groups, &pr);
        rep.protocol = self.protocol.clone();
        rep.description = self.description.clone();
        rep
    }

    /// Unrounded pooled `Scores` of one model and task over every group (used by the tuning criterion).
    fn pooled(&self, model: &str, task: Task) -> Scores {
        let mut s = Scores::default();
        for g in self
            .groups
            .iter()
            .filter(|g| g.model == model && g.task == task)
        {
            s.merge(&g.scores);
        }
        s
    }
}

fn describe(pr: &Protocol) -> String {
    format!(
        "walk-forward {}-{}, >= {} training years, bad year < {:.0} % of trend; fair CRPS; frozen holdout {}-{}; \
         95 % year-cluster bootstrap (B = {})",
        pr.first_test,
        pr.last_test,
        pr.min_train,
        pr.bad_share * 100.0,
        pr.holdout_from,
        pr.last_test,
        BOOTSTRAP_REPLICATES
    )
}

/// Refuses an in-season run on regions whose NDVI or soil layer is not their own.
fn check_inherited(regions: &[Region], pr: &Protocol) -> Result<(), RunError> {
    if !pr.tasks.contains(&Task::InSeason) {
        return Ok(());
    }
    let bad: Vec<(String, Vec<String>)> = regions
        .iter()
        .filter_map(|r| {
            let l = r.inherits_ndvi_or_soil();
            (!l.is_empty()).then(|| (r.id.clone(), l.iter().map(|s| (*s).to_string()).collect()))
        })
        .collect();
    if bad.is_empty() {
        Ok(())
    } else {
        Err(RunError::InheritedLayers { regions: bad })
    }
}

fn run_groups(
    regions: &[Region],
    models: &[Model],
    prices: &PriceTable,
    pr: &Protocol,
) -> Result<Vec<Group>, RunError> {
    check_inherited(regions, pr)?;
    let jobs: Vec<(usize, String)> = regions
        .iter()
        .enumerate()
        .flat_map(|(i, r)| r.observed.keys().map(move |c| (i, c.clone())))
        .collect();
    let scored: Vec<Vec<(String, Task, Scores)>> = jobs
        .par_iter()
        .map(|(ri, crop)| score_group(&regions[*ri], crop, models, prices, pr, regions))
        .collect();
    let mut groups = Vec::new();
    for ((ri, crop), g) in jobs.iter().zip(scored) {
        for (model, task, scores) in g {
            groups.push(Group {
                region: regions[*ri].id.clone(),
                crop: crop.clone(),
                model,
                task,
                scores,
            });
        }
    }
    Ok(groups)
}

/// Runs every model on every region, crop and test year.
pub fn run(
    regions: &[Region],
    models: &[Model],
    prices: &PriceTable,
    pr: &Protocol,
) -> Result<Report, RunError> {
    Ok(Report::assemble(
        run_groups(regions, models, prices, pr)?,
        pr,
    ))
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
    let tasks = &pr.tasks;
    let mut out: Vec<(String, Task, Scores)> = Vec::new();
    for m in models {
        for task in tasks {
            out.push((m.name().to_string(), *task, Scores::default()));
        }
    }
    let nt = tasks.len();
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
        // the trend baseline's ensemble, scored once per case: the reference of every CRPS difference
        let trend_f = trend_forecast(&trend, y);
        let ref_crps = crps(&trend_f.members, truth);
        // revenue references (trend yield x the same price ensemble), when the case has a price outcome
        let revenue_case = match (price.as_ref(), prices.actual(crop, y)) {
            (Some(pf), Some(p_true)) => {
                let price_sum = pf.iter().sum::<f64>();
                let price_n = pf.len() as f64;
                let ref_rev = ref_point * price_sum / price_n;
                let rev_members = revenue_members(&trend_f.members, pf);
                Some((
                    pf,
                    p_true,
                    (price_sum, price_n),
                    ref_rev,
                    crps(&rev_members, truth * p_true),
                ))
            }
            _ => None,
        };
        for (mi, m) in models.iter().enumerate() {
            // the pre-season forecast is also the revenue task's yield forecast: compute it once
            let mut pre: Option<Option<Forecast>> = None;
            for (ti, task) in tasks.iter().copied().enumerate() {
                let slot = &mut out[mi * nt + ti].2;
                match task {
                    Task::EndOfSeason | Task::InSeason | Task::PreSeason => {
                        let f = if task == Task::PreSeason {
                            pre.get_or_insert_with(|| {
                                m.forecast(region, crop, &train, &trend, y, task, all_regions)
                            })
                            .clone()
                        } else {
                            m.forecast(region, crop, &train, &trend, y, task, all_regions)
                        };
                        let Some(f) = f else { continue };
                        let p_bad = f.members.iter().filter(|v| **v < bad_line).count() as f64
                            / f.members.len().max(1) as f64;
                        slot.add(
                            y,
                            f.point,
                            Some(&f.members),
                            truth,
                            ref_point,
                            Some(ref_crps),
                            Some((p_bad, bad)),
                        );
                    }
                    Task::Revenue => {
                        let f = pre
                            .get_or_insert_with(|| {
                                m.forecast(
                                    region,
                                    crop,
                                    &train,
                                    &trend,
                                    y,
                                    Task::PreSeason,
                                    all_regions,
                                )
                            })
                            .clone();
                        let (
                            Some(f),
                            Some((pf, p_true, (price_sum, price_n), ref_rev, ref_rev_crps)),
                        ) = (f, revenue_case.as_ref())
                        else {
                            continue;
                        };
                        let rev = revenue_members(&f.members, pf);
                        let point = f.point * price_sum / price_n;
                        slot.add(
                            y,
                            point,
                            Some(&rev),
                            truth * p_true,
                            *ref_rev,
                            Some(*ref_rev_crps),
                            None,
                        );
                    }
                }
            }
        }
    }
    out
}

/// Gross-revenue ensemble: every yield member times every price member.
fn revenue_members(yields: &[f64], prices: &[f64]) -> Vec<f64> {
    let mut rev = Vec::with_capacity(yields.len() * prices.len());
    for a in yields {
        for b in prices {
            rev.push(a * b);
        }
    }
    rev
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

/// One configuration of the `hotar-hybrid` tuning grid.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TuningRow {
    pub params: HybridParams,
    /// Mean fair CRPS of the end-of-season forecasts over the tuning window, t/ha (the selection criterion).
    pub crps: f64,
    pub coverage80: f64,
}

/// Outcome of the nested hyper-parameter selection of `hotar-hybrid`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tuning {
    pub criterion: String,
    /// Test years the selection saw (`[first_test, holdout_from - 1]`); the holdout is never scored here.
    pub tuning_years: [i32; 2],
    pub selected: HybridParams,
    /// The constants the model carried before tuning, for comparison on the same window.
    pub previous: TuningRow,
    pub best: TuningRow,
    pub grid: Vec<TuningRow>,
}

/// The grid searched by [`tune_hybrid`].
pub fn tuning_grid() -> Vec<HybridParams> {
    let mut g = Vec::new();
    for alpha_pool in [5.0, 10.0, 20.0, 40.0, 80.0, 160.0] {
        for alpha_reg in [8.0, 14.0, 24.0, 40.0, 80.0] {
            // c >= 0: the interval is never narrower than the Seber-Lee out-of-sample inflation
            for k_eos_c in [0.0, 1.1, 2.2] {
                g.push(HybridParams {
                    alpha_pool,
                    alpha_reg,
                    k_eos_c,
                });
            }
        }
    }
    g
}

/// Selects `alpha_pool`, `alpha_reg` and the end-of-season interval constant of `hotar-hybrid` by the mean fair CRPS
/// of its end-of-season walk-forward forecasts over the test years **before** `pr.holdout_from` only; the holdout
/// years are never touched. Deterministic (ties keep the earlier grid point).
pub fn tune_hybrid(
    regions: &[Region],
    prices: &PriceTable,
    pr: &Protocol,
) -> Result<Tuning, RunError> {
    let inner = Protocol {
        last_test: pr.holdout_from - 1,
        holdout_from: pr.holdout_from,
        tasks: vec![Task::EndOfSeason],
        ..pr.clone()
    };
    let base = Model::hybrid("hotar-hybrid");
    let mut rows = Vec::new();
    for params in tuning_grid() {
        let m = base.hybrid_sharing(params).expect("hybrid");
        let groups = run_groups(regions, &[m], prices, &inner)?;
        let rep = Report::assemble(groups, &inner);
        let sc = rep.pooled("hotar-hybrid", Task::EndOfSeason);
        let s = sc.summary();
        rows.push(TuningRow {
            params,
            crps: sc.mean_crps(),
            coverage80: s.coverage80.unwrap_or(f64::NAN),
        });
    }
    let mut best = 0;
    for (i, r) in rows.iter().enumerate() {
        if r.crps < rows[best].crps {
            best = i;
        }
    }
    let previous = rows
        .iter()
        .find(|r| r.params == HybridParams::default())
        .cloned()
        .unwrap_or_else(|| rows[best].clone());
    Ok(Tuning {
        criterion: "mean fair CRPS (t/ha), hotar-hybrid end-of-season, all regions and crops"
            .into(),
        tuning_years: [pr.first_test, pr.holdout_from - 1],
        selected: rows[best].params,
        previous,
        best: rows[best].clone(),
        grid: rows,
    })
}

fn ci_text(ci: Option<[f64; 2]>) -> String {
    ci.map_or(String::new(), |c| format!(" [{}, {}]", c[0], c[1]))
}

fn table(rows: &[Row], task: Task) -> String {
    let mut s = String::new();
    s.push_str("| model | n | NRMSE % | skill vs trend [95 % CI] | CRPS % | CRPS vs trend, pp [95 % CI] | cover 80 % [95 % CI] | cover 90 % | Brier (bad year) |\n");
    s.push_str("|---|---:|---:|---:|---:|---:|---:|---:|---:|\n");
    for r in rows.iter().filter(|r| r.task == task) {
        let o = |v: Option<f64>| v.map_or("-".to_string(), |x| format!("{x}"));
        let ci = r.scores.ci.as_ref();
        s.push_str(&format!(
            "| {} | {} | {} | {}{} | {} | {}{} | {}{} | {} | {} |\n",
            r.model,
            r.scores.n,
            r.scores.nrmse_pct,
            r.scores.skill_vs_trend,
            ci_text(ci.map(|c| c.skill_vs_trend)),
            o(r.scores.crps_pct),
            o(r.scores.crps_diff_pct),
            ci_text(ci.and_then(|c| c.crps_diff_pct)),
            o(r.scores.coverage80),
            ci_text(ci.and_then(|c| c.coverage80)),
            o(r.scores.coverage90),
            if task == Task::Revenue {
                "-".into()
            } else {
                o(r.scores.brier_bad_year)
            }
        ));
    }
    s.push('\n');
    s
}

/// Markdown summary of a report: the full window, then the development window and the frozen holdout.
pub fn markdown(rep: &Report) -> String {
    let mut s = String::new();
    s.push_str(&format!("Protocol: {}.\n\n", rep.protocol));
    for task in ALL_TASKS {
        if !rep.overall.iter().any(|r| r.task == task) {
            continue;
        }
        s.push_str(&format!("### {}\n\n", task.title()));
        s.push_str(&table(&rep.overall, task));
    }
    for (title, rows) in [
        (
            format!("Development window (test years before {})", rep.holdout_from),
            &rep.development,
        ),
        (
            format!(
                "Frozen holdout (test years {}-{}; {} year-clusters, intervals are indicative only)",
                rep.holdout_from, rep.last_test, rep.last_test - rep.holdout_from + 1
            ),
            &rep.holdout,
        ),
    ] {
        s.push_str(&format!("### {title}\n\n"));
        for task in ALL_TASKS {
            if !rows.iter().any(|r| r.task == task) {
                continue;
            }
            s.push_str(&format!("#### {}\n\n", task.title()));
            s.push_str(&table(rows, task));
        }
    }
    s
}
