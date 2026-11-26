//! Golden snapshot of the engine's numbers: `HOTAR_GOLDEN_OUT=/path/out.json cargo test -p hotar-core golden_dump`
//! writes the full `QuantResult` JSON of several fixtures plus the raw (unrounded) shared margin scenarios; diffing
//! two snapshots proves a refactor bit-identical. Without the variable the test only checks that the fixtures run.

use super::*;
use crate::prepare_farm_json;
use serde_json::{json, Value};

fn load(rel: &str) -> Value {
    let p = format!(
        "{}/../../apps/web/public/data/{rel}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(p).expect("pack")).expect("json")
}

fn prep(v: &Value) -> PreparedFarm {
    prepare_farm_json(&v.to_string()).expect("prepare")
}

fn rot(c: &[&str]) -> Vec<RotationStep> {
    c.iter().map(|s| RotationStep::new(*s, false)).collect()
}

fn cfg(v: Value) -> QuantConfig {
    serde_json::from_value(v).expect("config")
}

#[test]
fn golden_dump() {
    let mut out = serde_json::Map::new();
    let iowa = prep(&load("mock/farms/iowa"));
    let baragan = prep(&load("farms/baragan"));
    let mut baragan_flat = load("farms/baragan");
    baragan_flat["scenarios"]["ssp245"]
        .as_object_mut()
        .unwrap()
        .remove("perModel");
    let baragan_flat = prep(&baragan_flat);
    let o = SimOptions::default();
    let rots = vec![
        rot(&["maize", "soybean"]),
        rot(&["wheat", "sorghum", "sunflower"]),
    ];

    let runs: Vec<(&str, &PreparedFarm, Value)> = vec![
        (
            "iowa_rqmc_fallback",
            &iowa,
            json!({"paths": 300, "fromYear": 2026, "toYear": 2045, "sensitivity": true, "adapt": true, "insuranceCoverage": 0.7, "creditLimit": 200.0, "debtService": 60.0, "forwardShare": 0.3}),
        ),
        (
            "iowa_prng",
            &iowa,
            json!({"paths": 300, "fromYear": 2026, "toYear": 2045, "rngMode": "prng", "gcmWeighting": "equal"}),
        ),
        (
            "baragan_rqmc_models",
            &baragan,
            json!({"paths": 640, "fromYear": 2026, "toYear": 2050, "ssp": "ssp585", "sensitivity": true, "adapt": true, "insuranceType": "yield", "insuranceCoverage": 0.6}),
        ),
        (
            "baragan_prng_models",
            &baragan,
            json!({"paths": 200, "fromYear": 2030, "toYear": 2040, "rngMode": "prng", "soilMemory": false, "real": false}),
        ),
        (
            "baragan_flat_series_rqmc",
            &baragan_flat,
            json!({"paths": 256, "fromYear": 2026, "toYear": 2040, "seed": 7, "blockYears": 5.0, "landRentUsdHa": 150.0, "spotPrices": {"maize": 210.0}, "initialSoilFill": 0.4}),
        ),
    ];
    for (name, farm, c) in runs {
        let r = quant_simulate(farm, &rots, &o, &cfg(c), None).expect(name);
        out.insert(name.to_string(), serde_json::to_value(&r).unwrap());
    }

    for (name, farm, c) in [
        (
            "margins_iowa",
            &iowa,
            json!({"paths": 160, "fromYear": 2026, "toYear": 2040}),
        ),
        (
            "margins_baragan",
            &baragan,
            json!({"paths": 192, "fromYear": 2026, "toYear": 2036, "insuranceCoverage": 0.5, "forwardShare": 0.2, "landRentUsdHa": 100.0}),
        ),
    ] {
        let pool: Vec<String> = ["maize", "wheat", "soybean", "sunflower"]
            .map(String::from)
            .to_vec();
        let m = crop_margin_scenarios(farm, &pool, &o, &cfg(c), None).expect(name);
        out.insert(
            name.to_string(),
            json!({"crops": m.crops, "margins": m.margins, "weights": m.weights, "n": m.n_scenarios}),
        );
    }

    if let Ok(p) = std::env::var("HOTAR_GOLDEN_OUT") {
        std::fs::write(
            p,
            serde_json::to_string_pretty(&Value::Object(out)).unwrap(),
        )
        .unwrap();
    }
}
