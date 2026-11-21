//! Unit tests of the quant engine (they reach into the private modules through `super::*`).

mod basics;
mod draws;
mod mcse;
mod scenarios;

use super::*;
use crate::prepare_farm_json;

pub(super) fn iowa() -> PreparedFarm {
    let p = format!(
        "{}/../../apps/web/public/data/mock/farms/iowa.json",
        env!("CARGO_MANIFEST_DIR")
    );
    prepare_farm_json(&std::fs::read_to_string(p).expect("mock pack")).expect("prepare")
}

pub(super) fn rot(c: &[&str]) -> Vec<RotationStep> {
    c.iter().map(|s| RotationStep::new(*s, false)).collect()
}

pub(super) fn cfg(paths: usize) -> QuantConfig {
    QuantConfig {
        paths,
        from_year: 2026,
        to_year: 2045,
        ..Default::default()
    }
}


pub(super) fn real(id: &str) -> PreparedFarm {
    let p = format!(
        "{}/../../apps/web/public/data/farms/{id}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    prepare_farm_json(&std::fs::read_to_string(p).expect("real pack")).expect("prepare")
}

pub(super) fn one(f: &PreparedFarm, r: &[&str], c: &QuantConfig) -> QuantResult {
    quant_simulate(f, &[rot(r)], &SimOptions::default(), c, None)
        .unwrap()
        .remove(0)
}
