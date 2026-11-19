//! Benchmark data from the repository's public layers: farm packs (weather 1984-2025, soil), observed sub-national
//! yields (`validation/<farm>.json`) and World Bank Pink Sheet real prices (`pipeline/quant/data`).

use hotar_core::climate::inv_norm;
use hotar_core::crops::canonical_id;
use hotar_core::{prepare_farm_json, PreparedFarm};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// One benchmark region (a county with a farm pack).
#[derive(Debug, Clone)]
pub struct Region {
    pub id: String,
    /// The pack with its whole weather record and **no** yield calibration (`calib`, `yieldVar` cleared): those
    /// were fitted on observed yields that include the test years.
    pub farm: PreparedFarm,
    /// crop -> year -> observed yield, t/ha.
    pub observed: BTreeMap<String, BTreeMap<i32, f64>>,
    /// year -> sorted `(doy, ndvi)` pairs from MODIS MOD13Q1 (empty when unavailable).
    pub ndvi: BTreeMap<i32, Vec<(usize, f64)>>,
}

/// Loads the 6 canonical benchmark regions (`baragan`, `dolj`, `teleorman`, `vaslui`, `iowa`, `kansas`).
pub fn load_regions(data_root: &Path) -> Vec<Region> {
    load_regions_by_ids(
        data_root,
        &["baragan", "dolj", "teleorman", "vaslui", "iowa", "kansas"],
    )
}

/// Loads every region in `farms/*.json` that has a matching `validation/<id>.json` (includes all expanded
/// Romanian counties `ro_<county>` fetched by `pipeline/romania/expand_counties.py`).
pub fn load_all_regions(data_root: &Path) -> Vec<Region> {
    let mut ids: Vec<String> = ["baragan", "dolj", "teleorman", "vaslui", "iowa", "kansas"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    if let Ok(entries) = std::fs::read_dir(data_root.join("farms")) {
        let mut extra: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let id = name.strip_suffix(".json")?.to_string();
                (!ids.contains(&id) && id != "index").then_some(id)
            })
            .collect();
        extra.sort();
        ids.extend(extra);
    }
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    load_regions_by_ids(data_root, &refs)
}

pub fn load_regions_by_ids(data_root: &Path, ids: &[&str]) -> Vec<Region> {
    let mut out = Vec::new();
    for &id in ids {
        let (Ok(pack), Ok(val)) = (
            std::fs::read_to_string(data_root.join(format!("farms/{id}.json"))),
            std::fs::read_to_string(data_root.join(format!("validation/{id}.json"))),
        ) else {
            continue;
        };
        let pack_json: serde_json::Value = serde_json::from_str(&pack).unwrap_or_default();
        let mut ndvi: BTreeMap<i32, Vec<(usize, f64)>> = BTreeMap::new();
        if let Some(obj) = pack_json.get("ndvi").and_then(|n| n.as_object()) {
            for (ys, arr) in obj {
                let Ok(y) = ys.trim().parse::<i32>() else {
                    continue;
                };
                if let Some(items) = arr.as_array() {
                    let mut pts: Vec<(usize, f64)> = items
                        .iter()
                        .filter_map(|p| {
                            let a = p.as_array()?;
                            let doy = a.first()?.as_u64()? as usize;
                            let val = a.get(1)?.as_f64()?;
                            val.is_finite().then_some((doy, val))
                        })
                        .collect();
                    pts.sort_by_key(|p| p.0);
                    if !pts.is_empty() {
                        ndvi.insert(y, pts);
                    }
                }
            }
        }
        let Ok(farm) = prepare_farm_json(&pack) else {
            continue;
        };
        let mut farm = farm.with_full_record();
        farm.meta.calib.clear();
        farm.meta.yield_var.clear();
        let v: serde_json::Value = serde_json::from_str(&val).unwrap_or_default();
        let mut observed: BTreeMap<String, BTreeMap<i32, f64>> = BTreeMap::new();
        if let Some(crops) = v.get("crops").and_then(|c| c.as_object()) {
            for (c, o) in crops {
                let Ok(cid) = canonical_id(c) else { continue };
                let years = o.get("years").and_then(|y| y.as_object());
                for (ys, val) in years.into_iter().flatten() {
                    if let (Ok(y), Some(x)) = (ys.trim().parse::<i32>(), val.as_f64()) {
                        if x.is_finite() && x > 0.0 && farm.weather_by_year.contains_key(&y) {
                            observed.entry(cid.to_string()).or_default().insert(y, x);
                        }
                    }
                }
            }
        }
        out.push(Region {
            id: id.to_string(),
            farm,
            observed,
            ndvi,
        });
    }
    out
}

/// Real annual prices (log), per crop, from the Pink Sheet; proxies as in `pipeline/quant/calibrate.py`.
#[derive(Debug, Clone, Default)]
pub struct PriceTable {
    log_real: HashMap<String, BTreeMap<i32, f64>>,
}

impl PriceTable {
    pub fn load(path: &Path) -> PriceTable {
        let Ok(text) = std::fs::read_to_string(path) else {
            return PriceTable::default();
        };
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let series = |name: &str| -> BTreeMap<i32, f64> {
            v["real"][name]
                .as_object()
                .map(|o| {
                    o.iter()
                        .filter_map(|(y, x)| Some((y.parse().ok()?, x.as_f64()?.ln())))
                        .collect()
                })
                .unwrap_or_default()
        };
        let basket = |parts: &[(&str, f64)]| -> BTreeMap<i32, f64> {
            let ss: Vec<(BTreeMap<i32, f64>, f64)> =
                parts.iter().map(|(n, w)| (series(n), *w)).collect();
            let years: Vec<i32> = ss[0].0.keys().copied().collect();
            years
                .into_iter()
                .filter_map(|y| {
                    let mut acc = 0.0;
                    for (s, w) in &ss {
                        acc += w * s.get(&y)?;
                    }
                    Some((y, acc))
                })
                .collect()
        };
        let mut log_real = HashMap::new();
        log_real.insert("maize".into(), series("Maize"));
        log_real.insert("wheat".into(), series("Wheat, US HRW"));
        log_real.insert("soybean".into(), series("Soybeans"));
        log_real.insert("barley".into(), series("Barley"));
        log_real.insert("sorghum".into(), series("Sorghum"));
        log_real.insert("millet".into(), series("Sorghum"));
        log_real.insert(
            "sunflower".into(),
            basket(&[("Soybeans", 0.5), ("Soybean oil", 0.5)]),
        );
        log_real.insert(
            "pea".into(),
            basket(&[("Wheat, US HRW", 0.5), ("Soybeans", 0.5)]),
        );
        log_real.insert(
            "rapeseed".into(),
            basket(&[("Soybean oil", 0.55), ("Palm oil", 0.25), ("Soybeans", 0.20)]),
        );
        PriceTable { log_real }
    }

    /// The realised real price of `crop` in `year`.
    pub fn actual(&self, crop: &str, year: i32) -> Option<f64> {
        self.log_real.get(crop)?.get(&year).map(|v| v.exp())
    }

    /// Pre-season price forecast for `year` from the years before it only: AR(1) on the linearly detrended log price
    /// (1990..year-1), one step ahead, as 15 stratified normal quantiles.
    pub fn forecast(&self, crop: &str, year: i32) -> Option<Vec<f64>> {
        let s = self.log_real.get(crop)?;
        let pts: Vec<(f64, f64)> = s
            .range(1990..year)
            .map(|(y, v)| (f64::from(*y), *v))
            .collect();
        if pts.len() < 12 || !s.contains_key(&(year - 1)) {
            return None;
        }
        let n = pts.len() as f64;
        let (mx, my) = (
            pts.iter().map(|p| p.0).sum::<f64>() / n,
            pts.iter().map(|p| p.1).sum::<f64>() / n,
        );
        let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
        let b = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>() / sxx;
        let x: Vec<f64> = pts.iter().map(|p| p.1 - my - b * (p.0 - mx)).collect();
        let (xa, xb) = (&x[..x.len() - 1], &x[1..]);
        let saa: f64 = xa.iter().map(|v| v * v).sum();
        let phi =
            (xa.iter().zip(xb).map(|(a, c)| a * c).sum::<f64>() / saa.max(1e-12)).clamp(0.0, 0.98);
        let res: Vec<f64> = xa.iter().zip(xb).map(|(a, c)| c - phi * a).collect();
        let sd =
            (res.iter().map(|r| r * r).sum::<f64>() / (res.len() as f64 - 1.0).max(1.0)).sqrt();
        let mean = my + b * (f64::from(year) - mx) + phi * x[x.len() - 1];
        const M: usize = 15;
        Some(
            (0..M)
                .map(|i| (mean + sd * inv_norm((i as f64 + 0.5) / M as f64)).exp())
                .collect(),
        )
    }
}
