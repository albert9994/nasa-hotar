//! Year-to-year skill of the daily simulator against observed county yields (real packs, detrended observations).
//! `cargo run --release -p hotar-core --example hindcast`

use hotar_core::validate::{validate, ObservedYields};
use hotar_core::*;

fn main() {
    let root = format!("{}/../../apps/web/public/data", env!("CARGO_MANIFEST_DIR"));
    println!("farm      crop        n   r(raw)  r(detr)  cvObs  cvSim  ratio  worstHit");
    for id in ["baragan", "dolj", "teleorman", "vaslui", "iowa", "kansas"] {
        let farm =
            prepare_farm_json(&std::fs::read_to_string(format!("{root}/farms/{id}.json")).unwrap())
                .unwrap();
        let obs: ObservedYields = serde_json::from_str(
            &std::fs::read_to_string(format!("{root}/validation/{id}.json")).unwrap(),
        )
        .unwrap();
        for (crop, v) in validate(&farm, &obs, &SimOptions::default()).unwrap() {
            println!(
                "{id:9} {crop:10} {:3}  {:6.2}  {:6.2}  {:5.2}  {:5.2}  {:5.2}  {}",
                v.n, v.r, v.r_detrended, v.cv_obs, v.cv_sim, v.cv_ratio, v.worst_hit
            );
        }
    }
}
