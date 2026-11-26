//! `cargo run --release -p hotar-bench --bin hotar-outlook` -> `apps/web/public/data/outlook/<region>.json`
//!
//! The harvest outlook the app shows farmers, made by **exactly the models the benchmark scores** (`docs/BACKTEST.md`):
//!
//! * **this season** (the first year without an official yield): if the season's weather is in
//!   (`layers/<id>/weather_current.json`, `pipeline/outlook/fetch_current.py`) the cross-region hybrid as an
//!   end-of-season estimate (all weather to day 300 known) or an in-season forecast (weather to the crop's mid-season
//!   cutoff known); before the cutoff, nothing (the pre-season forecast is the honest answer, see below);
//! * **next season**: the pre-season forecast of `hotar-fao56` (trend + simulated weather anomalies of past years;
//!   it has no skill over the trend, but its 80 % band is calibrated: 77.6 % of outcomes on 123 regions);
//! * **track record**: the same model and task re-run walk-forward on every past year 2006- of *this* region, so the
//!   app can say how often the real yield landed in the band and how far off the estimate typically was, next to the
//!   trend's typical miss.
//!
//! The hybrid's hyper-parameters are the ones the 123-region benchmark selected (`docs/backtest_all.json` ->
//! `tuning.selected`). A partial current year never enters a farm pack: it is padded here, in memory, with the previous
//! year's days (only days after the last observed one, which no estimate of this season reads; see `estimate_task`).

use hotar_bench::data::{build_region, LoadReport, Region};
use hotar_bench::models::{Model, SimFn, Task};
use hotar_core::forecast::{fit_trend, in_season_cutoff, Forecast, HybridParams};
use hotar_core::season::simulate_season;
use hotar_core::{PreparedFarm, SimOptions};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FIRST_TRACK: i32 = 2006;
const MIN_TRAIN: usize = 12;
const BAD_SHARE: f64 = 0.85;
/// Day-of-year count after which every crop of the benchmark is harvested: the season's weather is complete.
const SEASON_COMPLETE: usize = 300;
const HISTORY_YEARS: i32 = 20;

fn fao56(farm: &PreparedFarm, crop: &str, year: i32, dt: f64) -> Option<f64> {
    let o = SimOptions {
        d_t: dt,
        ..SimOptions::default()
    };
    simulate_season(farm, crop, year, &o, false)
        .ok()
        .map(|r| r.yield_t_ha)
}

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("error: {msg}");
    std::process::exit(2);
}

fn read(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Pads this year's partial weather to a full calendar year with the previous year's days and inserts it into the
/// pack document. Returns the number of observed days.
fn insert_current(pack: &mut Value, cur: &Value) -> Option<(i32, usize)> {
    let year = i32::try_from(cur["year"].as_i64()?).ok()?;
    let days = usize::try_from(cur["days"].as_u64()?).ok()?;
    let prev = pack["weather"][(year - 1).to_string()].as_object()?.clone();
    let n = if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
        366
    } else {
        365
    };
    let mut out = serde_json::Map::new();
    for (k, pv) in &prev {
        let p = pv.as_array()?;
        let c = cur["weather"][k].as_array()?;
        if c.len() < days || p.len() < 365 {
            return None;
        }
        let mut v: Vec<Value> = c[..days].to_vec();
        for d in days..n {
            v.push(p[d.min(p.len() - 1)].clone());
        }
        out.insert(k.clone(), Value::Array(v));
    }
    pack["weather"][year.to_string()] = Value::Object(out);
    Some((year, days))
}

struct Loaded {
    region: Region,
    meta: Value,
    current: Option<(i32, usize, String)>,
}

fn load(data: &Path) -> Vec<Loaded> {
    let mut ids: Vec<String> = std::fs::read_dir(data.join("validation"))
        .unwrap_or_else(|e| fail(e))
        .filter_map(|e| {
            e.ok()?
                .file_name()
                .into_string()
                .ok()?
                .strip_suffix(".json")
                .map(str::to_string)
        })
        .filter(|id| data.join(format!("farms/{id}.json")).exists())
        .collect();
    ids.sort();
    let mut report = LoadReport::default();
    ids.iter()
        .filter_map(|id| {
            let mut pack = read(&data.join(format!("farms/{id}.json")))?;
            let val = read(&data.join(format!("validation/{id}.json")))?;
            let cur = read(&data.join(format!("layers/{id}/weather_current.json")));
            let current = cur.as_ref().and_then(|c| {
                let (y, d) = insert_current(&mut pack, c)?;
                Some((y, d, c["through"].as_str().unwrap_or("").to_string()))
            });
            let meta = pack["meta"].clone();
            let region = build_region(id, pack, &val, &mut report)
                .map_err(|e| eprintln!("{id}: {e}"))
                .ok()?;
            Some(Loaded {
                region,
                meta,
                current,
            })
        })
        .collect()
}

fn quantile(sorted: &[f64], q: f64) -> f64 {
    let pos = q * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(sorted.len() - 1);
    sorted[lo] + (pos - lo as f64) * (sorted[hi] - sorted[lo])
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// p10 / p50 / p90, the point, the trend ("normal") and the probability of a bad year (< 85 % of normal).
fn summarise(f: &Forecast, normal: f64) -> Value {
    let mut m = f.members.clone();
    m.retain(|v| v.is_finite());
    m.sort_by(f64::total_cmp);
    let bad = m.iter().filter(|&&v| v < BAD_SHARE * normal).count() as f64 / m.len() as f64;
    json!({
        "p10": r2(quantile(&m, 0.1)), "p50": r2(quantile(&m, 0.5)), "p90": r2(quantile(&m, 0.9)),
        "point": r2(f.point), "normal": r2(normal), "pBad": r2(bad),
    })
}

fn forecast_at(
    model: &Model,
    r: &Region,
    crop: &str,
    year: i32,
    task: Task,
    all: &[Region],
) -> Option<(Forecast, f64)> {
    let obs = r.observed.get(crop)?;
    let train: BTreeMap<i32, f64> = obs.range(..year).map(|(k, v)| (*k, *v)).collect();
    if train.len() < MIN_TRAIN {
        return None;
    }
    let trend = fit_trend(&train, year);
    let f = model.forecast(r, crop, &train, &trend, year, task, all)?;
    (f.point.is_finite() && !f.members.is_empty()).then_some((f, trend.at(year)))
}

/// Walk-forward track record of `model` on `task` over this region's past years: how often the outcome landed in the
/// 80 % band, the mean miss of the estimate and of the trend alone, in % of the normal yield.
fn track(model: &Model, r: &Region, crop: &str, task: Task, all: &[Region]) -> Value {
    let obs = &r.observed[crop];
    let (mut n, mut hit, mut err, mut err_trend) = (0usize, 0usize, 0.0, 0.0);
    let mut years = Vec::new();
    for (&y, &truth) in obs.range(FIRST_TRACK..) {
        let Some((f, normal)) = forecast_at(model, r, crop, y, task, all) else {
            continue;
        };
        let mut m = f.members.clone();
        m.sort_by(f64::total_cmp);
        let (lo, hi) = (quantile(&m, 0.1), quantile(&m, 0.9));
        n += 1;
        hit += usize::from(truth >= lo && truth <= hi);
        // misses relative to the normal (trend) yield: relative to the outcome they explode in drought years
        err += (f.point - truth).abs() / normal;
        err_trend += (normal - truth).abs() / normal;
        years.push(json!({"year": y, "actual": r2(truth), "estimate": r2(f.point), "p10": r2(lo), "p90": r2(hi)}));
    }
    if n == 0 {
        return Value::Null;
    }
    json!({
        "n": n, "inBand": hit, "meanMissPct": (err / n as f64 * 1000.0).round() / 10.0,
        "trendMissPct": (err_trend / n as f64 * 1000.0).round() / 10.0, "years": years,
    })
}

/// What is known of this season: the whole season (end of season), up to the crop's mid-season cutoff (in season),
/// or not enough (none).
fn estimate_task(crop: &str, days: usize) -> Option<Task> {
    if days >= SEASON_COMPLETE {
        Some(Task::EndOfSeason)
    } else if days >= in_season_cutoff(crop) {
        Some(Task::InSeason)
    } else {
        None
    }
}

fn main() {
    let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let data = root.join("apps/web/public/data");
    let bench = read(&root.join("docs/backtest_all.json"))
        .unwrap_or_else(|| fail("docs/backtest_all.json"));
    let sel = &bench["tuning"]["selected"];
    let params = HybridParams {
        alpha_pool: sel["alphaPool"]
            .as_f64()
            .unwrap_or_else(|| fail("tuning.selected")),
        alpha_reg: sel["alphaReg"]
            .as_f64()
            .unwrap_or_else(|| fail("tuning.selected")),
        k_eos_c: sel["kEosC"]
            .as_f64()
            .unwrap_or_else(|| fail("tuning.selected")),
    };
    let bench_git = bench["provenance"]["gitSha"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let t0 = std::time::Instant::now();
    let loaded = load(&data);
    let regions: Vec<Region> = loaded.iter().map(|l| l.region.clone()).collect();
    eprintln!("{} regions loaded in {:.1?}", regions.len(), t0.elapsed());
    let hybrid = Model::hybrid_with("hotar-hybrid", params);
    let fao: SimFn = Arc::new(fao56);
    let fao_model = Model::sim("hotar-fao56", fao);

    let jobs: Vec<(usize, String)> = regions
        .iter()
        .enumerate()
        .flat_map(|(i, r)| r.observed.keys().map(move |c| (i, c.clone())))
        .filter(|(i, c)| regions[*i].observed[c].len() >= MIN_TRAIN)
        .collect();
    let results: Vec<(usize, String, Value)> = jobs
        .par_iter()
        .map(|(i, crop)| {
            let r = &regions[*i];
            let obs = &r.observed[crop];
            let last = *obs.keys().next_back().expect("observed");
            let cur = loaded[*i].current.as_ref();
            // this season: the first year without an official yield, when its weather is in
            let season = cur.filter(|(y, _, _)| *y > last).and_then(|(y, days, through)| {
                let task = estimate_task(crop, *days)?;
                let (f, normal) = forecast_at(&hybrid, r, crop, *y, task, &regions)?;
                let mut v = summarise(&f, normal);
                v["year"] = json!(y);
                v["stage"] = json!(if task == Task::EndOfSeason { "endOfSeason" } else { "inSeason" });
                v["weatherThrough"] = json!(through);
                v["track"] = track(&hybrid, r, crop, task, &regions);
                Some(v)
            });
            let next_year = cur.map_or(last + 1, |(y, _, _)| (*y).max(last) + 1);
            let next = forecast_at(&fao_model, r, crop, next_year, Task::PreSeason, &regions).map(|(f, normal)| {
                let mut v = summarise(&f, normal);
                v["year"] = json!(next_year);
                v["stage"] = json!("preSeason");
                v["track"] = track(&fao_model, r, crop, Task::PreSeason, &regions);
                v
            });
            let hist_trend = fit_trend(obs, last + 1);
            let history: Vec<Value> = obs
                .range(last - HISTORY_YEARS + 1..)
                .map(|(y, v)| json!({"year": y, "yield": r2(*v), "normal": r2(hist_trend.at(*y))}))
                .collect();
            (*i, crop.clone(), json!({"lastOfficialYear": last, "history": history, "season": season, "next": next}))
        })
        .collect();

    let out_dir = data.join("outlook");
    std::fs::create_dir_all(&out_dir).unwrap_or_else(|e| fail(e));
    let mut by_region: BTreeMap<usize, serde_json::Map<String, Value>> = BTreeMap::new();
    for (i, crop, v) in results {
        by_region.entry(i).or_default().insert(crop, v);
    }
    let mut index = Vec::new();
    for (i, crops) in by_region {
        let l = &loaded[i];
        let m = &l.meta;
        let doc = json!({
            "schemaVersion": 1,
            "region": l.region.id,
            "name": m["name"], "nameRo": m["nameRo"], "country": m["country"], "lat": m["lat"], "lon": m["lon"],
            "models": {
                "season": "hotar-hybrid (cross-region ridge on simulated-season diagnostics; docs/BACKTEST.md)",
                "next": "hotar-fao56 pre-season (trend + simulated anomalies of past weather years)",
                "params": sel, "benchmarkGit": bench_git,
            },
            "crops": crops,
        });
        let body = serde_json::to_string(&doc).unwrap_or_else(|e| fail(e)); // compact, as pipeline.common writes it
        std::fs::write(out_dir.join(format!("{}.json", l.region.id)), body)
            .unwrap_or_else(|e| fail(e));
        index.push(json!({
            "id": l.region.id, "name": m["name"], "nameRo": m["nameRo"], "country": m["country"],
            "lat": m["lat"], "lon": m["lon"], "crops": doc["crops"].as_object().map(|c| c.keys().cloned().collect::<Vec<_>>()),
        }));
    }
    let body = serde_json::to_string_pretty(&json!({"schemaVersion": 1, "regions": index}))
        .unwrap_or_else(|e| fail(e))
        + "\n";
    std::fs::write(out_dir.join("index.json"), body).unwrap_or_else(|e| fail(e));
    eprintln!(
        "{} outlooks written to {} in {:.1?}",
        index.len(),
        out_dir.display(),
        t0.elapsed()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_partial_year_is_padded_with_last_years_days_after_the_observed_ones() {
        let prev: Vec<f64> = (0..365).map(f64::from).collect();
        let mut pack = json!({"weather": {"2025": {"tmax": prev, "prcp": prev}}});
        let cur = json!({"year": 2026, "days": 3, "weather": {"tmax": [-1.0, -2.0, -3.0, 99.0], "prcp": [0.5, 0.5, 0.5]}});
        assert_eq!(insert_current(&mut pack, &cur), Some((2026, 3)));
        let t = pack["weather"]["2026"]["tmax"].as_array().unwrap();
        assert_eq!(t.len(), 365);
        assert_eq!(t[2], json!(-3.0)); // observed
        assert_eq!(t[3], json!(3.0)); // previous year's day 3, not the 4th value of the partial file
        assert_eq!(t[364], json!(364.0));
    }

    #[test]
    fn a_partial_year_without_last_year_is_not_inserted() {
        let mut pack = json!({"weather": {}});
        let cur = json!({"year": 2026, "days": 1, "weather": {"tmax": [1.0]}});
        assert_eq!(insert_current(&mut pack, &cur), None);
        assert!(pack["weather"].get("2026").is_none());
    }

    #[test]
    fn the_stage_follows_what_is_known_of_the_season() {
        assert_eq!(estimate_task("maize", 320), Some(Task::EndOfSeason));
        assert_eq!(estimate_task("maize", 210), Some(Task::InSeason));
        assert_eq!(estimate_task("maize", 180), None);
        assert_eq!(estimate_task("wheat", 180), Some(Task::InSeason));
    }
}
