//! Calibrates the farm packs against the observed county yields (`validation/<farm>.json`):
//! * `meta.calib` - yield level (`validate::level_factors`, recent 2016-2025 county mean vs the simulator);
//! * `meta.yieldVar` - year-to-year variability for the quant engine (`validate::variance_factors`).
//!
//! Writes `layers/<farm>/yield_calib.json`, which `pipeline/generate_meta.py` folds into meta
//! (then `python -m pipeline.build_packs`).
//! `cargo run --release -p hotar-core --example calibrate_yields`

use hotar_core::validate::{level_factors, validate, variance_factors, ObservedYields};
use hotar_core::*;
use std::path::Path;

fn main() {
    let root = format!("{}/../../apps/web/public/data", env!("CARGO_MANIFEST_DIR"));
    for id in ["baragan", "dolj", "iowa", "kansas", "teleorman", "vaslui"] {
        let vpath = format!("{root}/validation/{id}.json");
        if !Path::new(&vpath).exists() {
            println!("{id}: no observed yields, skipped");
            continue;
        }
        let raw = std::fs::read_to_string(format!("{root}/farms/{id}.json")).unwrap();
        let mut farm = prepare_farm_json(&raw).unwrap();
        farm.meta.calib.clear(); // ratios against the uncalibrated simulator
        let obs: ObservedYields =
            serde_json::from_str(&std::fs::read_to_string(&vpath).unwrap()).unwrap();
        let o = SimOptions::default();
        let level = level_factors(&farm, &obs, &o, 2016, 2025);
        let var = variance_factors(&validate(&farm, &obs, &o).unwrap());
        println!("{id}: calib {level:?}\n        yieldVar {var:?}");
        let layer = serde_json::json!({
            "source": "hotar-core examples/calibrate_yields.rs vs validation/<farm>.json (county yields)",
            "calib": level,
            "calibMethod": "recent 2016-2025 observed / simulated mean, log-ratio shrunk by n/(n+5), 0.5..2.0",
            "yieldVar": var,
            "yieldVarMethod": "cvObs(quadratic-detrended county) x 1.4 / cvSim, 0.3..2.0, n >= 10 and r >= 0.2",
        });
        let ldir = format!("{root}/layers/{id}");
        std::fs::write(
            format!("{ldir}/yield_calib.json"),
            serde_json::to_string_pretty(&layer).unwrap() + "\n",
        )
        .unwrap();
        let _ = std::fs::remove_file(format!("{ldir}/yield_var.json"));
    }
}
