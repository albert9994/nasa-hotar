use hotar_bench::data::{
    build_region, load_regions, truncate_documents, LoadReport, PriceTable, Region,
};
use hotar_bench::models::{
    fit_trend, in_season_cutoff, ndvi_up_to, Forecast, Model, Task, NDVI_COMPOSITE_SPAN,
};
use hotar_bench::{run, tune_hybrid, Protocol, RunError};
use hotar_core::season::simulate_season;
use hotar_core::SimOptions;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn root() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn data() -> PathBuf {
    root().join("apps/web/public/data")
}

fn regions() -> Vec<Region> {
    load_regions(&data()).expect("canonical regions load").0
}

fn prices() -> PriceTable {
    PriceTable::load(&root().join("pipeline/quant/data/pinksheet_annual.json"))
        .expect("price table loads")
        .0
}

fn fao() -> Model {
    Model::sim(
        "hotar-fao56",
        Arc::new(|farm, crop, year, dt| {
            let o = SimOptions {
                d_t: dt,
                ..SimOptions::default()
            };
            simulate_season(farm, crop, year, &o, false)
                .ok()
                .map(|r| r.yield_t_ha)
        }),
    )
}

#[test]
fn regions_load_without_their_fitted_calibration() {
    let regions = regions();
    assert_eq!(regions.len(), 6);
    for r in &regions {
        assert!(
            r.farm.meta.calib.is_empty() && r.farm.meta.yield_var.is_empty(),
            "{}",
            r.id
        );
        assert_eq!(r.farm.years, r.farm.record_years);
        assert!(!r.observed.is_empty());
    }
}

#[test]
fn a_forecast_never_sees_the_future() {
    // Changing every observed yield from the test year on (across ALL regions) and weather > test year
    // must not change the forecast for that year (for both single models and cross-region hotar-hybrid).
    let regions = regions();
    let idx = regions.iter().position(|r| r.id == "baragan").unwrap();
    let crop = "wheat";
    let y = 2014;
    let mut tampered = regions.clone();
    for r in &mut tampered {
        for obs in r.observed.values_mut() {
            for (yy, v) in obs.iter_mut() {
                if *yy >= y {
                    *v *= 3.0;
                }
            }
        }
        for (&wy, w) in r.farm.weather_by_year.iter_mut() {
            if wy > y {
                for t in &mut w.tmax {
                    *t += 15.0;
                }
            }
        }
    }

    for (model_a, model_b) in [
        (fao(), fao()),
        (Model::hybrid("hotar-hybrid"), Model::hybrid("hotar-hybrid")),
    ] {
        for task in [Task::PreSeason, Task::EndOfSeason] {
            let run_one = |regs: &[hotar_bench::data::Region], m: &Model| {
                let r = &regs[idx];
                let train = r.observed[crop].range(..y).map(|(k, v)| (*k, *v)).collect();
                let tr = fit_trend(&train, y);
                m.forecast(r, crop, &train, &tr, y, task, regs)
                    .unwrap()
                    .point
            };
            assert_eq!(
                run_one(&regions, &model_a),
                run_one(&tampered, &model_b),
                "leak detected for {} on {:?}",
                model_a.name(),
                task
            );
        }
    }
}

#[test]
fn in_season_never_sees_weather_or_ndvi_after_cutoff() {
    let regions = regions();
    let idx = regions.iter().position(|r| r.id == "baragan").unwrap();
    let crop = "maize";
    let y = 2016;
    let d_cut = in_season_cutoff(crop);
    let mut tampered = regions.clone();
    if let Some(w) = tampered[idx].farm.weather_by_year.get_mut(&y) {
        for d in d_cut..w.tmax.len() {
            w.tmax[d] += 25.0;
            w.prcp[d] = 0.0;
        }
    }
    if let Some(pts) = tampered[idx].ndvi.get_mut(&y) {
        for (d, v) in pts.iter_mut() {
            if *d > d_cut {
                *v = 0.01;
            }
        }
    }
    let m1 = Model::hybrid("hotar-hybrid");
    let m2 = Model::hybrid("hotar-hybrid");
    let run_one = |regs: &[hotar_bench::data::Region], m: &Model| {
        let r = &regs[idx];
        let train = r.observed[crop].range(..y).map(|(k, v)| (*k, *v)).collect();
        let tr = fit_trend(&train, y);
        m.forecast(r, crop, &train, &tr, y, Task::InSeason, regs)
            .unwrap()
            .point
    };
    assert_eq!(run_one(&regions, &m1), run_one(&tampered, &m2));
}

fn read_docs(id: &str) -> (serde_json::Value, serde_json::Value) {
    let read = |p: PathBuf| -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap()
    };
    (
        read(data().join(format!("farms/{id}.json"))),
        read(data().join(format!("validation/{id}.json"))),
    )
}

/// The regions rebuilt by re-running `prepare_farm` on packs truncated to what a forecaster before `y` may know.
/// `legacy` keeps the whole-record `mean_gwet` normal (the pre-fix behaviour) on both sides.
fn truncated_regions(
    ids: &[&str],
    y: i32,
    cutoff: Option<usize>,
    include_year: bool,
    legacy: bool,
) -> Vec<Region> {
    ids.iter()
        .map(|id| {
            let (pack, val) = read_docs(id);
            let (pack, val) = truncate_documents(&pack, &val, y, cutoff, include_year);
            let mut r = build_region(id, pack, &val, &mut LoadReport::default()).unwrap();
            if legacy {
                r.farm.gwet_normals = None;
            }
            r
        })
        .collect()
}

fn forecast(m: &Model, regs: &[Region], ri: usize, crop: &str, y: i32, task: Task) -> Forecast {
    let r = &regs[ri];
    let train: BTreeMap<i32, f64> = r.observed[crop].range(..y).map(|(k, v)| (*k, *v)).collect();
    let tr = fit_trend(&train, y);
    m.forecast(r, crop, &train, &tr, y, task, regs)
        .unwrap_or_else(|| panic!("no forecast {} {crop} {y} {task:?}", r.id))
}

/// Re-prepares truncated packs and compares every forecast bit for bit with the full-pack run. Returns the
/// `(region, crop, year, task, model)` of every mismatch.
fn differential(legacy: bool, years: &[i32], ids: &[&str], crops: &[&str]) -> Vec<String> {
    let mut full = regions_for(ids);
    if legacy {
        for r in &mut full {
            r.farm.gwet_normals = None;
        }
    }
    let mut bad = Vec::new();
    for &y in years {
        // (task, cutoff-by-crop, keeps the weather of the test year?)
        for task in [Task::PreSeason, Task::InSeason, Task::EndOfSeason] {
            for crop in crops {
                let (cutoff, include) = match task {
                    Task::InSeason => (Some(in_season_cutoff(crop)), false),
                    Task::EndOfSeason => (None, true),
                    _ => (None, false),
                };
                let trunc = truncated_regions(ids, y, cutoff, include, legacy);
                for (name, mk) in [
                    ("fao56", fao as fn() -> Model),
                    ("hybrid", || Model::hybrid("hotar-hybrid")),
                ] {
                    let (mf, mt) = (mk(), mk());
                    for ri in 0..full.len() {
                        if !full[ri].observed.contains_key(*crop)
                            || full[ri].observed[*crop].range(..y).count() < 12
                            || !full[ri].observed[*crop].contains_key(&y)
                        {
                            continue;
                        }
                        let (a, b) = (
                            forecast(&mf, &full, ri, crop, y, task),
                            forecast(&mt, &trunc, ri, crop, y, task),
                        );
                        if a.point != b.point || a.members != b.members {
                            bad.push(format!("{} {crop} {y} {task:?} {name}", full[ri].id));
                        }
                    }
                }
            }
        }
    }
    bad
}

fn regions_for(ids: &[&str]) -> Vec<Region> {
    regions()
        .into_iter()
        .filter(|r| ids.contains(&r.id.as_str()))
        .collect()
}

const HARNESS_IDS: [&str; 3] = ["baragan", "vaslui", "iowa"];

/// Structural causality: a pack cut to the years before Y (re-prepared, not mutated after load) must produce
/// bit-identical forecasts, for every model, task, region and crop in the sample. Unlike the tamper tests this sees
/// load-time derived state such as the groundwater-wetness normal.
#[test]
fn forecasts_from_a_truncated_pack_are_bit_identical() {
    let bad = differential(false, &[2012, 2022], &HARNESS_IDS, &["wheat", "maize"]);
    assert!(
        bad.is_empty(),
        "look-ahead through load-time state: {bad:?}"
    );
}

/// The harness has power: with the old whole-record `mean_gwet` normal it must flag mismatches (this is the
/// look-ahead the truncated-pack harness was written to expose).
#[test]
fn the_harness_detects_the_whole_record_gwet_normal() {
    let bad = differential(true, &[2012], &["baragan"], &["wheat"]);
    assert!(
        !bad.is_empty(),
        "whole-record mean_gwet should leak into a hindcast"
    );
}

#[test]
fn an_ndvi_composite_straddling_the_cutoff_is_not_used() {
    // MOD13Q1 composites are labelled with their first day and span 16 days: label 161 holds data up to day 176
    assert_eq!(NDVI_COMPOSITE_SPAN, 15);
    let mut regs = regions();
    let r = regs.iter_mut().find(|r| r.id == "baragan").unwrap();
    let (crop, y) = ("wheat", 2016);
    let cut = in_season_cutoff(crop);
    assert_eq!(cut, 165);
    r.ndvi
        .insert(y, vec![(113, 0.5), (129, 0.6), (145, 0.7), (161, 0.95)]);
    // at the cutoff only the composites complete by day 165 count: 113, 129, 145
    let at_cut = ndvi_up_to(r, y, crop, cut).unwrap();
    assert!((at_cut - 0.6).abs() < 1e-12, "{at_cut}");
    // the straddling composite enters only once it is complete (161 + 15 = 176)
    assert!((ndvi_up_to(r, y, crop, 175).unwrap() - 0.6).abs() < 1e-12);
    let complete = ndvi_up_to(r, y, crop, 176).unwrap();
    assert!((complete - (0.5 + 0.6 + 0.7 + 0.95) / 4.0).abs() < 1e-12);
}

#[test]
fn the_in_season_task_refuses_regions_with_inherited_ndvi_or_soil() {
    let mut regs = regions();
    regs[0].inherited = vec!["scenarios".into()];
    let pr = Protocol::default();
    assert!(run(&regs, &[Model::Trend], &prices(), &pr).is_ok());
    regs[0].inherited = vec!["weather".into(), "soil".into(), "ndvi".into()];
    let err = run(&regs, &[Model::Trend], &prices(), &pr).unwrap_err();
    let RunError::InheritedLayers { regions } = &err;
    assert_eq!(regions.len(), 1);
    assert!(err.to_string().contains("in-season"), "{err}");
    // the other tasks do not use the county's NDVI: allowed
    let pr = Protocol {
        tasks: vec![Task::EndOfSeason, Task::PreSeason, Task::Revenue],
        ..Protocol::default()
    };
    assert!(run(&regs, &[Model::Trend], &prices(), &pr).is_ok());
}

#[test]
fn loaders_report_skips_and_fail_on_corrupt_files() {
    use hotar_bench::data::{load_all_regions, load_regions_by_ids, LoadError};
    let dir = std::env::temp_dir().join(format!("hotar-bench-load-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("farms")).unwrap();
    std::fs::create_dir_all(dir.join("validation")).unwrap();
    // a missing region is a reported skip
    let (r, rep) = load_regions_by_ids(&dir, &["nowhere"]).unwrap();
    assert!(r.is_empty() && rep.skipped.len() == 1 && rep.loaded.is_empty());
    // a corrupt pack is an error naming the file
    std::fs::write(dir.join("farms/broken.json"), "{ not json").unwrap();
    std::fs::write(dir.join("validation/broken.json"), "{}").unwrap();
    let err = load_regions_by_ids(&dir, &["broken"]).unwrap_err();
    assert!(matches!(err, LoadError::Parse { .. }), "{err}");
    assert!(err.to_string().contains("broken.json"), "{err}");
    // a pack the engine refuses (unsupported schemaVersion) is a Prepare error
    std::fs::write(
        dir.join("farms/future.json"),
        r#"{"schemaVersion": 2, "meta": {}}"#,
    )
    .unwrap();
    std::fs::write(dir.join("validation/future.json"), "{}").unwrap();
    let err = load_regions_by_ids(&dir, &["future"]).unwrap_err();
    assert!(matches!(err, LoadError::Prepare { .. }), "{err}");
    assert!(err.to_string().contains("schemaVersion"), "{err}");
    // the canonical regions are required by the "all" loader
    for id in ["broken", "future"] {
        std::fs::remove_file(dir.join(format!("farms/{id}.json"))).unwrap();
    }
    assert!(matches!(load_all_regions(&dir), Err(LoadError::Io { .. })));
    let _ = std::fs::remove_dir_all(&dir);
    // the committed price table loads with every series
    let (_, prep) =
        PriceTable::load(&root().join("pipeline/quant/data/pinksheet_annual.json")).unwrap();
    assert!(prep.skipped.is_empty(), "{:?}", prep.skipped);
    assert!(PriceTable::load(&root().join("does/not/exist.json")).is_err());
}

#[test]
fn the_committed_regions_load_cleanly() {
    let (regs, rep) = load_regions(&data()).unwrap();
    assert_eq!(rep.loaded.len(), 6);
    assert!(rep.skipped.is_empty());
    assert!(
        regs.iter().all(|r| r.inherited.is_empty()),
        "canonical packs own their layers"
    );
    assert!(
        regs.iter().all(|r| r.farm.gwet_normals.is_some()),
        "hindcast farms use causal normals"
    );
}

/// Invariant gate (blocks PRs): the benchmark's size, calibration band and ordering invariants. Exact numbers are
/// compared against `docs/backtest.json` by `scripts/bench-repro`, not here.
#[test]
fn backtest_meets_the_invariants() {
    let regions = regions();
    let rep = run(
        &regions,
        &[Model::Trend, fao(), Model::hybrid("hotar-hybrid")],
        &prices(),
        &Protocol::default(),
    )
    .unwrap();
    let get = |m: &str, t: Task| {
        rep.overall
            .iter()
            .find(|r| r.model == m && r.task == t)
            .unwrap()
            .scores
            .clone()
    };
    // the case counts are part of the protocol: a silently shrunken region set must fail loudly
    for m in ["trend", "hotar-fao56", "hotar-hybrid"] {
        assert_eq!(get(m, Task::EndOfSeason).n, 502, "{m} end-of-season n");
        assert_eq!(get(m, Task::InSeason).n, 502, "{m} in-season n");
        assert_eq!(get(m, Task::PreSeason).n, 502, "{m} pre-season n");
        assert_eq!(get(m, Task::Revenue).n, 473, "{m} revenue n");
    }
    // the trend is its own reference
    let t = get("trend", Task::PreSeason);
    assert_eq!(t.skill_vs_trend, 0.0);
    assert_eq!(t.crps_diff_pct, Some(0.0));
    let eos = get("hotar-fao56", Task::EndOfSeason);
    assert!(eos.skill_vs_trend > 0.2, "{eos:?}");
    let hyb_eos = get("hotar-hybrid", Task::EndOfSeason);
    assert!(
        hyb_eos.skill_vs_trend > eos.skill_vs_trend,
        "hybrid {hyb_eos:?} should beat single fao56 {eos:?}"
    );
    // calibration band: the central 80 % interval of the calibrated models covers 70-88 % of the outcomes
    for (m, t) in [
        ("hotar-fao56", Task::PreSeason),
        ("hotar-fao56", Task::Revenue),
        ("hotar-hybrid", Task::EndOfSeason),
        ("hotar-hybrid", Task::InSeason),
        ("hotar-hybrid", Task::PreSeason),
    ] {
        let c = get(m, t).coverage80.unwrap();
        assert!((0.70..=0.88).contains(&c), "{m} {t:?} coverage80 {c}");
    }
    // stricter Phase 0 gate for the model behind the shipped pre-season futures: its 80 % bands must hold 75-85 % of
    // the outcomes (the research rows above keep the wider band while they are being calibrated)
    for t in [Task::PreSeason, Task::Revenue] {
        let c = get("hotar-fao56", t).coverage80.unwrap();
        assert!(
            (0.75..=0.85).contains(&c),
            "hotar-fao56 {t:?} coverage80 {c} outside the 75-85 % gate"
        );
    }
    // every aggregate row carries a year-cluster interval that brackets its point estimate
    for r in rep.overall.iter().filter(|r| r.model != "trend") {
        let ci = r.scores.ci.as_ref().expect("overall rows have a CI");
        assert_eq!(ci.clusters, 20);
        assert!(
            ci.skill_vs_trend[0] <= r.scores.skill_vs_trend
                && r.scores.skill_vs_trend <= ci.skill_vs_trend[1],
            "{} {:?}: {:?} vs {}",
            r.model,
            r.task,
            ci.skill_vs_trend,
            r.scores.skill_vs_trend
        );
    }
    // the holdout is a strict subset of the cases
    let ho = rep
        .holdout
        .iter()
        .find(|r| r.model == "trend" && r.task == Task::EndOfSeason)
        .unwrap();
    assert!(ho.scores.n > 0 && ho.scores.n < 100, "{}", ho.scores.n);
}

/// The nested selection only ever sees the test years before the holdout: scoring the same grid point on the
/// full window is not what it optimises, and the selected constants lie on the grid.
#[test]
fn tuning_uses_only_the_pre_holdout_years() {
    let regions = regions();
    let pr = Protocol::default();
    let t = tune_hybrid(&regions, &prices(), &pr).unwrap();
    assert_eq!(t.tuning_years, [2006, 2022]);
    assert!(t.best.crps <= t.previous.crps + 1e-12);
    assert!(hotar_bench::tuning_grid().contains(&t.selected));
}
