//! Bit-identical golden of the hybrid forecast (`hotar_core::forecast::forecast_hybrid`).
//!
//! The numbers were recorded from the benchmark's own implementation immediately before it was moved into the
//! core (research status, see `forecast/mod.rs`): every case folds the point forecast and all ensemble members into
//! one FNV-1a hash of their IEEE-754 bits, so any change to the arithmetic, the order of operations, the features or
//! the data selection changes the hash. Update deliberately (and say so in the change) when the model changes.

use hotar_core::crops::canonical_id;
use hotar_core::forecast::{
    extract_features, fit_trend, forecast_hybrid, BioFeatures, FeatureSource, ForecastTask,
    HybridParams, Query, Series,
};
use hotar_core::{prepare_farm_json, PreparedFarm};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;

struct Region {
    id: String,
    farm: PreparedFarm,
    observed: BTreeMap<String, BTreeMap<i32, f64>>,
    ndvi: BTreeMap<i32, Vec<(usize, f64)>>,
}

fn data() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/web/public/data"
    ))
}

fn load(id: &str) -> Region {
    let pack_text = std::fs::read_to_string(data().join(format!("farms/{id}.json"))).unwrap();
    let pack: Value = serde_json::from_str(&pack_text).unwrap();
    let val: Value = serde_json::from_str(
        &std::fs::read_to_string(data().join(format!("validation/{id}.json"))).unwrap(),
    )
    .unwrap();
    let mut ndvi = BTreeMap::new();
    for (ys, arr) in pack["ndvi"].as_object().into_iter().flatten() {
        let pts: Vec<(usize, f64)> = arr
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p.get(0)?.as_u64()? as usize, p.get(1)?.as_f64()?)))
            .collect();
        if !pts.is_empty() {
            ndvi.insert(ys.trim().parse::<i32>().unwrap(), pts);
        }
    }
    let mut farm = prepare_farm_json(&pack_text)
        .unwrap()
        .with_full_record()
        .with_causal_gwet_normals();
    farm.meta.calib.clear();
    farm.meta.yield_var.clear();
    let mut observed: BTreeMap<String, BTreeMap<i32, f64>> = BTreeMap::new();
    for (c, o) in val["crops"].as_object().unwrap() {
        let Ok(cid) = canonical_id(c) else { continue };
        for (ys, v) in o["years"].as_object().into_iter().flatten() {
            if let (Ok(y), Some(x)) = (ys.trim().parse::<i32>(), v.as_f64()) {
                if x.is_finite() && x > 0.0 && farm.weather_by_year.contains_key(&y) {
                    observed.entry(cid.to_string()).or_default().insert(y, x);
                }
            }
        }
    }
    Region {
        id: id.into(),
        farm,
        observed,
        ndvi,
    }
}

/// Memo of the feature bundles (deterministic per key), shared by all cases of the test.
type Key = (String, String, i32, i32);
struct Memo(Mutex<HashMap<Key, Option<BioFeatures>>>);

impl FeatureSource for Memo {
    fn features(&self, s: &Series, crop: &str, year: i32, dt: f64) -> Option<BioFeatures> {
        let key = (
            s.id.to_string(),
            crop.to_string(),
            year,
            (dt * 100.0).round() as i32,
        );
        if let Some(v) = self.0.lock().unwrap().get(&key) {
            return *v;
        }
        let v = extract_features(s.farm, crop, year, dt);
        self.0.lock().unwrap().insert(key, v);
        v
    }
}

fn fnv(bits: impl IntoIterator<Item = u64>) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bits {
        for k in 0..8 {
            h ^= (b >> (8 * k)) & 0xff;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn series_of<'a>(r: &'a Region, crop: &str) -> Option<Series<'a>> {
    Some(Series {
        id: &r.id,
        farm: &r.farm,
        observed: r.observed.get(crop)?,
        ndvi: &r.ndvi,
    })
}

fn params(i: usize) -> HybridParams {
    match i {
        0 => HybridParams::default(),
        _ => HybridParams {
            alpha_pool: 40.0,
            alpha_reg: 24.0,
            k_eos_c: 0.0,
        },
    }
}

/// (params index, region, crop, year, task, hash, ensemble size)
#[rustfmt::skip]
const GOLDEN: &[(usize, &str, &str, i32, &str, u64, usize)] = &[
    (0, "baragan", "wheat", 2012, "eos", 0x7beaecd1f239e28c, 15),
    (0, "baragan", "wheat", 2012, "in", 0xddda0580d740a91b, 225),
    (0, "baragan", "wheat", 2012, "pre", 0x0b46130a30fbd803, 225),
    (0, "baragan", "wheat", 2022, "eos", 0xc921ed72e37158f0, 15),
    (0, "baragan", "wheat", 2022, "in", 0xb908fbcdf23d9f4a, 225),
    (0, "baragan", "wheat", 2022, "pre", 0x675e427e458cc962, 225),
    (0, "baragan", "maize", 2012, "eos", 0x093a6aa1224f9267, 15),
    (0, "baragan", "maize", 2012, "in", 0xe07dc32f4fcfe791, 225),
    (0, "baragan", "maize", 2012, "pre", 0xc58f2d0572b4ad33, 225),
    (0, "baragan", "maize", 2022, "eos", 0x3b7efb54f0a100f6, 15),
    (0, "baragan", "maize", 2022, "in", 0x22d9fee3985b6622, 225),
    (0, "baragan", "maize", 2022, "pre", 0xe7f069c73bf7027c, 225),
    (0, "iowa", "maize", 2012, "eos", 0x2dd3229ea75cc718, 11),
    (0, "iowa", "maize", 2012, "in", 0xf036b68877a4ec8d, 121),
    (0, "iowa", "maize", 2012, "pre", 0x691d1e9cb1724be5, 121),
    (0, "iowa", "maize", 2022, "eos", 0x2076e48b3003cc4f, 15),
    (0, "iowa", "maize", 2022, "in", 0xf37f60da4b55c155, 225),
    (0, "iowa", "maize", 2022, "pre", 0xa3ce5ccd193ce23b, 225),
    (0, "iowa", "soybean", 2012, "eos", 0xe9fdc595d080d201, 11),
    (0, "iowa", "soybean", 2012, "in", 0xbaab05b7a6948ecf, 121),
    (0, "iowa", "soybean", 2012, "pre", 0x51757c51670fea78, 121),
    (0, "iowa", "soybean", 2022, "eos", 0xc2ed4382ea7994e6, 15),
    (0, "iowa", "soybean", 2022, "in", 0x9b3ad4c2d1069d52, 225),
    (0, "iowa", "soybean", 2022, "pre", 0x25de9a872301af02, 225),
    (1, "baragan", "wheat", 2012, "eos", 0xac078e17d773c705, 15),
    (1, "baragan", "wheat", 2012, "in", 0x2674dbe66e8e7a2d, 225),
    (1, "baragan", "wheat", 2012, "pre", 0xc0af43e88fd273d7, 225),
    (1, "baragan", "wheat", 2022, "eos", 0xc70f8e3cd4cecfb1, 15),
    (1, "baragan", "wheat", 2022, "in", 0x77e232d6206567aa, 225),
    (1, "baragan", "wheat", 2022, "pre", 0x05b1e1e481842089, 225),
    (1, "baragan", "maize", 2012, "eos", 0xdcdb0cc7356a1c74, 15),
    (1, "baragan", "maize", 2012, "in", 0xfcdee18dd12dc3d3, 225),
    (1, "baragan", "maize", 2012, "pre", 0xd5a1142f95c69072, 225),
    (1, "baragan", "maize", 2022, "eos", 0xe6790186f138788f, 15),
    (1, "baragan", "maize", 2022, "in", 0xd960a86f216ac337, 225),
    (1, "baragan", "maize", 2022, "pre", 0x7811822c2c9fb9e0, 225),
    (1, "iowa", "maize", 2012, "eos", 0x4f723c1c95123f51, 11),
    (1, "iowa", "maize", 2012, "in", 0x25171c8572f1cdfb, 121),
    (1, "iowa", "maize", 2012, "pre", 0x2a3654cfe65dfbcf, 121),
    (1, "iowa", "maize", 2022, "eos", 0x1af857588fb76cdc, 15),
    (1, "iowa", "maize", 2022, "in", 0xac0eadba5ffbd1d4, 225),
    (1, "iowa", "maize", 2022, "pre", 0xed489cfb4d6b5b7c, 225),
    (1, "iowa", "soybean", 2012, "eos", 0xfa1ba66168399e43, 11),
    (1, "iowa", "soybean", 2012, "in", 0xb269feeb0f8c10fa, 121),
    (1, "iowa", "soybean", 2012, "pre", 0xb2134f2e1cd1985e, 121),
    (1, "iowa", "soybean", 2022, "eos", 0x332284a65490eac5, 15),
    (1, "iowa", "soybean", 2022, "in", 0x81cc38a6ce5f8fbc, 225),
    (1, "iowa", "soybean", 2022, "pre", 0xd3296571f698a574, 225),
];

#[test]
fn the_hybrid_forecast_is_bit_identical_to_the_recorded_golden() {
    let regions: Vec<Region> = ["baragan", "dolj", "teleorman", "vaslui", "iowa", "kansas"]
        .iter()
        .map(|id| load(id))
        .collect();
    let memo = Memo(Mutex::new(HashMap::new()));
    for &(pi, id, crop, y, task, hash, n) in GOLDEN {
        let target = regions.iter().find(|r| r.id == id).unwrap();
        let target_s = series_of(target, crop).unwrap();
        let peers: Vec<Series> = regions.iter().filter_map(|r| series_of(r, crop)).collect();
        let train: BTreeMap<i32, f64> = target.observed[crop]
            .range(..y)
            .map(|(k, v)| (*k, *v))
            .collect();
        let trend = fit_trend(&train, y);
        let task_k = match task {
            "eos" => ForecastTask::EndOfSeason,
            "in" => ForecastTask::InSeason,
            _ => ForecastTask::PreSeason,
        };
        let f = forecast_hybrid(
            &memo,
            &params(pi),
            &target_s,
            &peers,
            &trend,
            Query {
                crop,
                year: y,
                task: task_k,
                climate: None,
                seasonal: None,
            },
        )
        .unwrap_or_else(|| panic!("no forecast {id} {crop} {y} {task}"));
        let got =
            fnv(std::iter::once(f.point.to_bits()).chain(f.members.iter().map(|v| v.to_bits())));
        assert_eq!(f.members.len(), n, "{id} {crop} {y} {task} ensemble size");
        assert_eq!(
            got, hash,
            "{id} {crop} {y} {task} params#{pi}: forecast changed (point {})",
            f.point
        );
    }
}
