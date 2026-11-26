//! `cargo run --release -p hotar-bench [-- --json out.json --md out.md --diag region crop]`
//!
//! Flags: `--all` (every region pack on disk, not just the canonical six), `--tasks a,b` (a subset of `endOfSeason`,
//! `inSeason`, `preSeason`, `revenue`), `--no-tune` (keep the hand-set `hotar-hybrid` constants instead of the
//! nested selection on the pre-holdout years), `--legacy-gwet-normal` (diagnostic: the whole-record `mean_gwet`
//! normal that looks into the future), `--quiet-load` (no load report on stderr).

use hotar_bench::data::{
    load_all_regions, load_climate_indices, load_regions, LoadReport, PriceTable,
};
use hotar_bench::models::{Model, Task};
use hotar_bench::provenance::Provenance;
use hotar_bench::{markdown, run, tune_hybrid, Protocol};
use hotar_core::canopy::{self, CanopyOptions};
use hotar_core::season::simulate_season;
use hotar_core::{PreparedFarm, SimOptions};
use std::path::PathBuf;
use std::sync::Arc;

fn fao56(farm: &PreparedFarm, crop: &str, year: i32, dt: f64) -> Option<f64> {
    let o = SimOptions {
        d_t: dt,
        ..SimOptions::default()
    };
    simulate_season(farm, crop, year, &o, false)
        .ok()
        .map(|r| r.yield_t_ha)
}

fn canopy_yield(farm: &PreparedFarm, crop: &str, year: i32, dt: f64) -> Option<f64> {
    let o = CanopyOptions {
        d_t: dt,
        ..CanopyOptions::default()
    };
    canopy::simulate(farm, crop, year, &o)
        .ok()
        .map(|r| r.yield_t_ha)
}

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("error: {msg}");
    std::process::exit(2);
}

fn parse_tasks(list: &str) -> Vec<Task> {
    list.split(',')
        .map(|t| match t.trim() {
            "endOfSeason" => Task::EndOfSeason,
            "inSeason" => Task::InSeason,
            "preSeason" => Task::PreSeason,
            "revenue" => Task::Revenue,
            other => fail(format!(
                "unknown task `{other}` (endOfSeason, inSeason, preSeason, revenue)"
            )),
        })
        .collect()
}

fn main() {
    let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let data = root.join("apps/web/public/data");
    let args: Vec<String> = std::env::args().collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    let loaded = if flag("--all") {
        load_all_regions(&data)
    } else {
        load_regions(&data)
    };
    let (mut regions, region_report) = loaded.unwrap_or_else(|e| fail(e));
    let (prices, price_report) =
        PriceTable::load(&root.join("pipeline/quant/data/pinksheet_annual.json"))
            .unwrap_or_else(|e| fail(e));
    if !flag("--quiet-load") {
        for (what, r) in [("regions", &region_report), ("prices", &price_report)] {
            for l in r.lines() {
                eprintln!("[load {what}] {l}");
            }
        }
    }
    if flag("--legacy-gwet-normal") {
        eprintln!("[diagnostic] whole-record mean_gwet normal (looks into the future)");
        for r in &mut regions {
            r.farm.gwet_normals = None;
        }
    }
    // Optional year-by-year diagnostic dump: `--diag <region> <crop>`
    for w in args.windows(3) {
        if w[0] == "--diag" {
            let (reg_id, crop) = (&w[1], &w[2]);
            if let Some(r) = regions.iter().find(|r| &r.id == reg_id) {
                println!(
                    "DIAG {reg_id} {crop}: year  obs   fao56 canopy  ant  mat  tra/pot  vpd  heat  wlog  exc_mm"
                );
                if let Some(obs) = r.observed.get(crop) {
                    for (&y, &ov) in obs {
                        let f = fao56(&r.farm, crop, y, 0.0).unwrap_or(0.0);
                        let c = canopy::simulate(&r.farm, crop, y, &CanopyOptions::default()).ok();
                        let (cy, ant, mat, tr, vpd, hd, wl, exc) =
                            c.map_or((0.0, 0, 0, 0.0, 0.0, 0, 0, 0.0), |c| {
                                let tr = if c.potential_transpiration > 1.0 {
                                    c.transpiration / c.potential_transpiration
                                } else {
                                    0.0
                                };
                                (
                                    c.yield_t_ha,
                                    c.anthesis_doy.unwrap_or(0),
                                    c.maturity_doy.unwrap_or(0),
                                    tr,
                                    c.flower_vpd_kpa,
                                    c.heat_stress_days,
                                    c.waterlog_days,
                                    c.excess_water_mm,
                                )
                            });
                        println!(
                            "  {y}  {ov:5.2}  {f:5.2}  {cy:5.2}  {ant:3}  {mat:3}   {tr:4.2}   {vpd:4.2}  {hd:3}   {wl:3}  {exc:6.1}"
                        );
                    }
                }
            }
            return;
        }
    }

    let mut pr = Protocol::default();
    for w in args.windows(2) {
        if w[0] == "--tasks" {
            pr.tasks = parse_tasks(&w[1]);
        }
    }
    let t = std::time::Instant::now();
    let fao_fn: hotar_bench::models::SimFn = Arc::new(fao56);
    let can_fn: hotar_bench::models::SimFn = Arc::new(canopy_yield);
    let tuning = if flag("--no-tune") || !pr.tasks.contains(&Task::EndOfSeason) {
        None
    } else {
        Some(tune_hybrid(&regions, &prices, &pr).unwrap_or_else(|e| fail(e)))
    };
    if let Some(t) = &tuning {
        eprintln!(
            "[tune] hotar-hybrid on test years {}-{}: selected {:?} (mean EoS CRPS {:.4} t/ha; previous constants {:.4})",
            t.tuning_years[0], t.tuning_years[1], t.selected, t.best.crps, t.previous.crps
        );
    }
    let hybrid = match &tuning {
        Some(t) => Model::hybrid_with("hotar-hybrid", t.selected),
        None => Model::hybrid("hotar-hybrid"),
    };
    let climate = Arc::new(
        load_climate_indices(&data.join("climate_indices.json")).unwrap_or_else(|e| fail(e)),
    );
    let hybrid_climate = hybrid
        .hybrid_with_climate("hotar-hybrid-climate", climate)
        .expect("hybrid model");
    let hybrid_seas5 = hybrid
        .hybrid_with_seas5("hotar-hybrid-seas5")
        .expect("hybrid model");
    // one memo per simulator, shared by the single-simulator models and the ensemble
    let fao_memo = hotar_bench::models::SimCache::shared();
    let can_memo = hotar_bench::models::SimCache::shared();
    let models = vec![
        Model::Average,
        Model::Trend,
        Model::sim_shared("hotar-fao56", fao_fn.clone(), &fao_memo),
        Model::sim_shared("hotar-canopy", can_fn.clone(), &can_memo),
        Model::ensemble_shared("hotar-ensemble", (fao_fn, &fao_memo), (can_fn, &can_memo)),
        hybrid,
        hybrid_climate,
        hybrid_seas5,
    ];
    // All models cover every arable crop in the benchmark (all 9 crops in hotar-canopy + hotar-fao56)
    let all = run(&regions, &models, &prices, &pr).unwrap_or_else(|e| fail(e));
    let wm = all.subset(&["wheat", "maize"]);
    eprintln!("{} regions in {:.1?}", regions.len(), t.elapsed());
    let md = format!(
        "## All crops\n\n{}\n## Wheat and maize (all models on the same cases)\n\n{}",
        markdown(&all),
        markdown(&wm)
    );
    let prov = Provenance::collect(&data, &root, &all.protocol);
    let load_report = |r: &LoadReport| serde_json::to_value(r).unwrap();
    let rep = serde_json::json!({
        "provenance": prov,
        "loadReport": { "regions": load_report(&region_report), "prices": load_report(&price_report) },
        "tuning": tuning,
        "allCrops": all,
        "wheatMaize": wm,
    });
    print!("{md}");
    for w in args.windows(2) {
        match w[0].as_str() {
            "--json" => std::fs::write(&w[1], serde_json::to_string_pretty(&rep).unwrap() + "\n")
                .unwrap_or_else(|e| fail(format!("{}: {e}", w[1]))),
            "--md" => std::fs::write(&w[1], &md).unwrap_or_else(|e| fail(format!("{}: {e}", w[1]))),
            _ => {}
        }
    }
}
