//! `cargo run --release -p hotar-bench [-- --json out.json --md out.md]`

use hotar_bench::data::{load_regions, PriceTable};
use hotar_bench::models::Model;
use hotar_bench::{markdown, restrict, run, Protocol};
use hotar_core::season::simulate_season;
use hotar_core::canopy::{self, CanopyOptions};
use hotar_core::{PreparedFarm, SimOptions};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Per (region, crop): mean yield of each model over the record, for the ensemble's relative anomalies.
type MeanCache = Arc<Mutex<HashMap<(String, String), (f64, f64)>>>;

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
    let regions = load_regions(&data);
    let prices = PriceTable::load(&root.join("pipeline/quant/data/pinksheet_annual.json"));
    // two-model ensemble: each model's yield relative to its own mean over the record, averaged
    let means: MeanCache = Arc::new(Mutex::new(HashMap::new()));
    let ensemble = move |farm: &PreparedFarm, crop: &str, year: i32, dt: f64| -> Option<f64> {
        let key = (farm.meta.id.clone(), crop.to_string());
        let m = {
            let cached = means.lock().ok()?.get(&key).copied();
            match cached {
                Some(m) => m,
                None => {
                    let ys: Vec<i32> = farm.record_years.clone();
                    let mf = ys
                        .iter()
                        .filter_map(|&y| fao56(farm, crop, y, 0.0))
                        .sum::<f64>()
                        / ys.len() as f64;
                    let mw = ys
                        .iter()
                        .filter_map(|&y| canopy_yield(farm, crop, y, 0.0))
                        .sum::<f64>()
                        / ys.len() as f64;
                    means.lock().ok()?.insert(key, (mf, mw));
                    (mf, mw)
                }
            }
        };
        let (f, w) = (
            fao56(farm, crop, year, dt)?,
            canopy_yield(farm, crop, year, dt)?,
        );
        if m.0 <= 0.0 || m.1 <= 0.0 {
            return None;
        }
        Some(0.5 * (f / m.0 + w / m.1))
    };
    let models = vec![
        Model::Average,
        Model::Trend,
        Model::sim("hotar-fao56", Arc::new(fao56)),
        Model::sim("hotar-canopy", Arc::new(canopy_yield)),
        Model::sim("hotar-ensemble", Arc::new(ensemble)),
    ];
    let t = std::time::Instant::now();
    // all crops (Hotar Canopy covers wheat and maize so far) and the like-for-like comparison on wheat + maize
    let all = run(&regions, &models[..3], &prices, &Protocol::default());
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
    let args: Vec<String> = std::env::args().collect();
    for w in args.windows(2) {
        match w[0].as_str() {
            "--json" => std::fs::write(&w[1], serde_json::to_string_pretty(&rep).unwrap()).unwrap(),
            "--md" => std::fs::write(&w[1], &md).unwrap(),
            _ => {}
        }
    }
}
