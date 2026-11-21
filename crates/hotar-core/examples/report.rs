//! Prints headline numbers of the simulator and quant engine on the mock packs (used for PR validation tables).
//! `cargo run --release -p hotar-core --example report`

use hotar_core::quant::{quant_simulate, QuantConfig};
use hotar_core::rotation::simulate_rotation;
use hotar_core::stress::adaptation_margin;
use hotar_core::*;
use std::time::Instant;

fn load(id: &str) -> PreparedFarm {
    let p = format!(
        "{}/../../apps/web/public/data/mock/farms/{id}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    prepare_farm_json(&std::fs::read_to_string(p).expect("pack")).expect("prepare")
}

fn rot(c: &[&str]) -> Vec<RotationStep> {
    c.iter().map(|s| RotationStep::new(*s, false)).collect()
}

fn main() {
    let o = SimOptions::default();
    for (farm, rotations) in [
        (
            "iowa",
            vec![vec!["maize", "soybean"], vec!["wheat", "sorghum"]],
        ),
        (
            "baragan",
            vec![vec!["maize", "wheat"], vec!["wheat", "sunflower"]],
        ),
        (
            "kansas",
            vec![vec!["wheat", "sorghum"], vec!["maize", "soybean"]],
        ),
    ] {
        let f = load(farm);
        for r in rotations {
            let rr = simulate_rotation(&f, &rot(&r), &o, None).unwrap();
            let ys: Vec<String> = rr
                .yield_by_crop
                .iter()
                .map(|(c, v)| format!("{c} {:.2}", v.iter().sum::<f64>() / v.len() as f64))
                .collect();
            let m = adaptation_margin(&f, &rot(&r), &o).unwrap();
            println!(
                "{farm:8} {:24} meanNet {:7.1} pFail {:.2} worst {} | {} | margin dT {:.2} dP {:.2} already {}",
                r.join("-"), rr.mean_net, rr.p_fail, rr.worst_year, ys.join(", "), m.d_t, m.d_p, m.already
            );
        }
    }
    let f = load("iowa");
    let rots: Vec<Vec<RotationStep>> = vec![
        rot(&["maize", "soybean"]),
        rot(&["wheat", "sorghum"]),
        rot(&["maize", "soybean", "wheat"]),
        rot(&["sunflower", "pea"]),
    ];
    let cfg = QuantConfig {
        paths: 10_000,
        ..Default::default()
    };
    let t = Instant::now();
    let q = quant_simulate(&f, &rots, &o, &cfg, None).unwrap();
    println!(
        "quant 10000 paths x 26 y x 4 rotations: {:.2?}",
        t.elapsed()
    );
    for r in &q {
        println!(
            "  {:?} mean {} sd {} var95 {} cvar95 {} pRuin {}",
            r.rotation
                .iter()
                .map(|s| s.crop.as_str())
                .collect::<Vec<_>>(),
            r.mean_annual,
            r.sd_annual,
            r.var95,
            r.cvar95,
            r.p_ruin
        );
    }
    v1_v2();
}

/// Engine v1 vs v2 on the real packs (same seed, 4000 paths): what each v2 component changes.
fn v1_v2() {
    let o = SimOptions::default();
    let base = QuantConfig {
        paths: 4000,
        ..Default::default()
    };
    // v1 = no soil memory, no variance calibration, equal GCM weights (the v1 climate anchoring is not switchable)
    let v1 = QuantConfig {
        soil_memory: false,
        variance_calibration: false,
        gcm_weighting: hotar_core::quant::GcmWeighting::Equal,
        ..base.clone()
    };
    let variants: [(&str, QuantConfig); 5] = [
        ("v1-like", v1.clone()),
        (
            "+soil memory",
            QuantConfig {
                soil_memory: true,
                ..v1.clone()
            },
        ),
        (
            "+TCR weights",
            QuantConfig {
                soil_memory: true,
                gcm_weighting: hotar_core::quant::GcmWeighting::Tcr,
                ..v1.clone()
            },
        ),
        ("v2 (+variance cal.)", base.clone()),
        (
            "v2 + 75% insurance",
            QuantConfig {
                insurance_coverage: 0.75,
                ..base.clone()
            },
        ),
    ];
    println!("\nengine v1 -> v2 on the real packs (4000 paths, 2026-2050, ssp245)");
    for (farm, r) in [
        ("iowa", ["maize", "soybean"]),
        ("baragan", ["maize", "wheat"]),
    ] {
        let p = format!(
            "{}/../../apps/web/public/data/farms/{farm}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let f = prepare_farm_json(&std::fs::read_to_string(p).unwrap()).unwrap();
        for (name, c) in &variants {
            let t = Instant::now();
            let q = quant_simulate(&f, &[rot(&r)], &o, c, None)
                .unwrap()
                .remove(0);
            println!(
                "  {farm:8} {name:20} mean {:7.1} sd {:6.1} cvar95 {:7.1} pRuin {:.3} dTend {:.2} worst {:>14} driver {:>10} ({:.0?})",
                q.mean_annual,
                q.sd_annual,
                q.cvar95,
                q.p_ruin,
                q.mean_dt_end,
                q.robust.as_ref().map_or("-".to_string(), |x| x.worst_model.clone()),
                q.risk_attribution.as_ref().map_or("-".to_string(), |x| x.top_driver.clone()),
                t.elapsed()
            );
        }
    }
}
