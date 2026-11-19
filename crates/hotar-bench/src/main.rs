//! `cargo run --release -p hotar-bench [-- --json out.json --md out.md --diag region crop]`

use hotar_bench::data::{load_all_regions, load_regions, PriceTable};
use hotar_bench::models::Model;
use hotar_bench::{markdown, restrict, run, Protocol};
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

fn main() {
    let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let data = root.join("apps/web/public/data");
    let args: Vec<String> = std::env::args().collect();
    let regions = if args.iter().any(|a| a == "--all") {
        load_all_regions(&data)
    } else {
        load_regions(&data)
    };
    let prices = PriceTable::load(&root.join("pipeline/quant/data/pinksheet_annual.json"));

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
                        let (cy, ant, mat, tr, vpd, hd, wl, exc) = c.map_or(
                            (0.0, 0, 0, 0.0, 0.0, 0, 0, 0.0),
                            |c| {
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
                            },
                        );
                        println!(
                            "  {y}  {ov:5.2}  {f:5.2}  {cy:5.2}  {ant:3}  {mat:3}   {tr:4.2}   {vpd:4.2}  {hd:3}   {wl:3}  {exc:6.1}"
                        );
                    }
                }
            }
            return;
        }
    }

    let fao_fn: hotar_bench::models::SimFn = Arc::new(fao56);
    let can_fn: hotar_bench::models::SimFn = Arc::new(canopy_yield);
    let models = vec![
        Model::Average,
        Model::Trend,
        Model::sim("hotar-fao56", fao_fn.clone()),
        Model::sim("hotar-canopy", can_fn.clone()),
        Model::ensemble("hotar-ensemble", fao_fn, can_fn),
        Model::hybrid("hotar-hybrid"),
    ];
    let t = std::time::Instant::now();
    // All models now cover every arable crop in the benchmark (all 9 crops in hotar-canopy + hotar-fao56)
    let all = run(&regions, &models, &prices, &Protocol::default());
    let wm = run(
        &restrict(&regions, &["wheat", "maize"]),
        &models,
        &prices,
        &Protocol::default(),
    );
    eprintln!("{} regions in {:.1?}", regions.len(), t.elapsed());
    let md = format!(
        "## All crops\n\n{}\n## Wheat and maize (all models on the same cases)\n\n{}",
        markdown(&all),
        markdown(&wm)
    );
    let rep = serde_json::json!({ "allCrops": all, "wheatMaize": wm });
    print!("{md}");
    for w in args.windows(2) {
        match w[0].as_str() {
            "--json" => {
                std::fs::write(&w[1], serde_json::to_string_pretty(&rep).unwrap()).unwrap()
            }
            "--md" => std::fs::write(&w[1], &md).unwrap(),
            _ => {}
        }
    }
}
