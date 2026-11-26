//! Benchmark data from the repository's public layers: farm packs (weather 1984-2025, soil), observed sub-national
//! yields (`validation/<farm>.json`) and World Bank Pink Sheet real prices (`pipeline/quant/data`).
//!
//! Loading never degrades silently: a missing file is a recorded *skip* ([`LoadReport::skipped`]), a corrupt or
//! unusable one is a [`LoadError`], and every replaced weather value, dropped observation or dropped NDVI point is
//! counted in the [`LoadReport`] (printed by the `hotar-bench` binary and embedded in its JSON output).

use hotar_core::climate::inv_norm;
use hotar_core::crops::canonical_id;
use hotar_core::{prepare_farm, FarmPack, PreparedFarm};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// Why a benchmark input could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    /// A file could not be read (other than "not found" of an optional region, which is a recorded skip).
    Io {
        path: String,
        source: std::io::Error,
    },
    /// A file is not valid JSON or lacks a required structure.
    Parse { path: String, message: String },
    /// The pack parsed but the engine refused to prepare it (no weather, unsupported `schemaVersion`, ...).
    Prepare { id: String, message: String },
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Io { path, source } => write!(f, "cannot read {path}: {source}"),
            LoadError::Parse { path, message } => write!(f, "cannot parse {path}: {message}"),
            LoadError::Prepare { id, message } => {
                write!(f, "cannot prepare region {id}: {message}")
            }
        }
    }
}

impl std::error::Error for LoadError {}

/// What a load did: which inputs came in, which were skipped (and why), and how much data was repaired or dropped.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadReport {
    pub loaded: Vec<String>,
    /// `(id, reason)` of every input that was not loaded.
    pub skipped: Vec<(String, String)>,
    /// Daily weather values that were missing / `-999` / non-finite and were replaced or padded by the engine.
    pub imputed_weather_values: usize,
    /// Observed yields dropped (non-finite, non-positive or in a year without weather).
    pub dropped_observations: usize,
    /// NDVI composites dropped (non-finite or malformed).
    pub dropped_ndvi_points: usize,
}

impl LoadReport {
    pub fn merge(&mut self, o: LoadReport) {
        self.loaded.extend(o.loaded);
        self.skipped.extend(o.skipped);
        self.imputed_weather_values += o.imputed_weather_values;
        self.dropped_observations += o.dropped_observations;
        self.dropped_ndvi_points += o.dropped_ndvi_points;
    }

    /// Human-readable lines (stderr of the CLI).
    pub fn lines(&self) -> Vec<String> {
        let mut v = vec![format!(
            "loaded {} input(s), skipped {}; imputed weather values {}, dropped observations {}, dropped NDVI points {}",
            self.loaded.len(),
            self.skipped.len(),
            self.imputed_weather_values,
            self.dropped_observations,
            self.dropped_ndvi_points
        )];
        for (id, why) in &self.skipped {
            v.push(format!("  skipped {id}: {why}"));
        }
        v
    }
}

/// One benchmark region (a county with a farm pack).
#[derive(Debug, Clone)]
pub struct Region {
    pub id: String,
    /// The pack with its whole weather record and **no** yield calibration (`calib`, `yieldVar` cleared): those
    /// were fitted on observed yields that include the test years. Its spring-wetness anomaly is measured against
    /// causal per-year normals (`PreparedFarm::with_causal_gwet_normals`), not the whole-record mean.
    pub farm: PreparedFarm,
    /// crop -> year -> observed yield, t/ha.
    pub observed: BTreeMap<String, BTreeMap<i32, f64>>,
    /// year -> sorted `(doy, ndvi)` pairs from MODIS MOD13Q1 (empty when unavailable).
    pub ndvi: BTreeMap<i32, Vec<(usize, f64)>>,
    /// Layers of the pack copied from a donor county instead of measured for this one (`meta.inherited`), e.g.
    /// `["soil", "ndvi", "scenarios"]` for the Romanian county packs built from a zone template.
    pub inherited: Vec<String>,
    /// SEAS5 growing-season anomalies (`layers/<id>/seas5.json`), empty when not downloaded.
    pub seas5: hotar_core::forecast::SeasonalForecast,
}

impl Region {
    /// Whether the pack's NDVI or soil layer belongs to another county: the in-season task cannot be scored here.
    pub fn inherits_ndvi_or_soil(&self) -> Vec<&str> {
        self.inherited
            .iter()
            .map(String::as_str)
            .filter(|l| matches!(*l, "ndvi" | "soil"))
            .collect()
    }
}

/// The six canonical benchmark regions.
pub const CANONICAL: [&str; 6] = ["baragan", "dolj", "teleorman", "vaslui", "iowa", "kansas"];

/// Loads the 6 canonical benchmark regions; a missing one is an error (the region set of the headline numbers is
/// declared, not whatever is on disk).
pub fn load_regions(data_root: &Path) -> Result<(Vec<Region>, LoadReport), LoadError> {
    let (regions, report) = load_regions_by_ids(data_root, &CANONICAL)?;
    require_all(&report)?;
    Ok((regions, report))
}

/// Loads every region in `farms/*.json` that has a matching `validation/<id>.json` (includes all expanded
/// Romanian counties `ro_<county>` fetched by `pipeline/romania/expand_counties.py`). The canonical six are
/// required; any other pack without a validation file is a reported skip.
pub fn load_all_regions(data_root: &Path) -> Result<(Vec<Region>, LoadReport), LoadError> {
    let mut ids: Vec<String> = CANONICAL.iter().map(|s| (*s).to_string()).collect();
    let dir = data_root.join("farms");
    let entries = std::fs::read_dir(&dir).map_err(|source| LoadError::Io {
        path: dir.display().to_string(),
        source,
    })?;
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
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    let (regions, report) = load_regions_by_ids(data_root, &refs)?;
    if let Some((id, _)) = report
        .skipped
        .iter()
        .find(|(id, _)| CANONICAL.contains(&id.as_str()))
    {
        return Err(LoadError::Io {
            path: format!("farms/{id}.json"),
            source: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "canonical region is missing a pack or validation file",
            ),
        });
    }
    Ok((regions, report))
}

fn require_all(report: &LoadReport) -> Result<(), LoadError> {
    match report.skipped.first() {
        None => Ok(()),
        Some((id, why)) => Err(LoadError::Io {
            path: format!("region {id}"),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, why.clone()),
        }),
    }
}

/// Reads a JSON file: `Ok(None)` when it does not exist, an error when it exists but cannot be read or parsed.
fn read_json(path: &Path) -> Result<Option<Value>, LoadError> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(LoadError::Io {
                path: path.display().to_string(),
                source,
            })
        }
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| LoadError::Parse {
            path: path.display().to_string(),
            message: e.to_string(),
        })
}

/// Loads the given regions. A region whose pack or validation file does not exist is recorded in
/// `LoadReport::skipped`; an unreadable, unparsable or unusable file is an error naming it.
pub fn load_regions_by_ids(
    data_root: &Path,
    ids: &[&str],
) -> Result<(Vec<Region>, LoadReport), LoadError> {
    let mut out = Vec::new();
    let mut report = LoadReport::default();
    for &id in ids {
        let pack_path = data_root.join(format!("farms/{id}.json"));
        let val_path = data_root.join(format!("validation/{id}.json"));
        let (Some(pack), Some(val)) = (read_json(&pack_path)?, read_json(&val_path)?) else {
            let missing = if pack_path.exists() {
                format!("validation/{id}.json")
            } else {
                format!("farms/{id}.json")
            };
            report
                .skipped
                .push((id.to_string(), format!("{missing} does not exist")));
            continue;
        };
        let mut region = build_region(id, pack, &val, &mut report)?;
        if let Some(sv) = read_json(&data_root.join(format!("layers/{id}/seas5.json")))? {
            region.seas5 = parse_seas5(&sv);
        }
        out.push(region);
        report.loaded.push(id.to_string());
    }
    Ok((out, report))
}

/// Builds a region from the parsed pack and validation documents (the same path for the committed files and for the
/// truncated copies of the causality harness).
pub fn build_region(
    id: &str,
    mut pack: Value,
    validation: &Value,
    report: &mut LoadReport,
) -> Result<Region, LoadError> {
    let inherited: Vec<String> = pack["meta"]["inherited"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut ndvi: BTreeMap<i32, Vec<(usize, f64)>> = BTreeMap::new();
    if let Some(obj) = pack.get("ndvi").and_then(|n| n.as_object()) {
        for (ys, arr) in obj {
            let Ok(y) = ys.trim().parse::<i32>() else {
                continue;
            };
            if let Some(items) = arr.as_array() {
                let mut pts: Vec<(usize, f64)> = Vec::new();
                for p in items {
                    let point = p.as_array().and_then(|a| {
                        let doy = a.first()?.as_u64()? as usize;
                        let val = a.get(1)?.as_f64()?;
                        val.is_finite().then_some((doy, val))
                    });
                    match point {
                        Some(pt) => pts.push(pt),
                        // `null` is how the pipeline marks cloudy / fill composites: expected, not a data fault
                        None if p
                            .as_array()
                            .is_some_and(|a| a.get(1).is_some_and(Value::is_null)) => {}
                        None => report.dropped_ndvi_points += 1,
                    }
                }
                pts.sort_by_key(|p| p.0);
                if !pts.is_empty() {
                    ndvi.insert(y, pts);
                }
            }
        }
    }
    let pack: FarmPack = serde_json::from_value(pack.take()).map_err(|e| LoadError::Parse {
        path: format!("farms/{id}.json"),
        message: e.to_string(),
    })?;
    let farm = prepare_farm(pack).map_err(|e| LoadError::Prepare {
        id: id.to_string(),
        message: e.to_string(),
    })?;
    report.imputed_weather_values += farm.imputed_values;
    let mut farm = farm.with_full_record().with_causal_gwet_normals();
    farm.meta.calib.clear();
    farm.meta.yield_var.clear();
    let mut observed: BTreeMap<String, BTreeMap<i32, f64>> = BTreeMap::new();
    if let Some(crops) = validation.get("crops").and_then(|c| c.as_object()) {
        for (c, o) in crops {
            let Ok(cid) = canonical_id(c) else { continue };
            let years = o.get("years").and_then(|y| y.as_object());
            for (ys, val) in years.into_iter().flatten() {
                match (ys.trim().parse::<i32>(), val.as_f64()) {
                    (Ok(y), Some(x))
                        if x.is_finite() && x > 0.0 && farm.weather_by_year.contains_key(&y) =>
                    {
                        observed.entry(cid.to_string()).or_default().insert(y, x);
                    }
                    _ => report.dropped_observations += 1,
                }
            }
        }
    }
    Ok(Region {
        id: id.to_string(),
        farm,
        observed,
        ndvi,
        inherited,
        seas5: Default::default(),
    })
}

/// Test support: the pack and validation documents of a region cut to what a forecaster standing before test
/// `year` may know, so that re-preparing the truncated copy exposes every load-time derived quantity that looks into
/// the future (the old whole-record `mean_gwet` normal was one).
///
/// * `cutoff = None`: weather, NDVI and observed yields of years `< year` are kept (pre-season); with
///   `include_year` the full weather of `year` itself stays too (end of season: everything after `year` is gone).
/// * `cutoff = Some(d)`: as pre-season, plus `year`'s weather up to day `d` (later days are replaced by the `-999`
///   fill value, which the engine imputes) and its NDVI composites with day-of-year `<= d` (in-season).
pub fn truncate_documents(
    pack: &Value,
    validation: &Value,
    year: i32,
    cutoff: Option<usize>,
    include_year: bool,
) -> (Value, Value) {
    let mut pack = pack.clone();
    let keep_year = include_year || cutoff.is_some();
    if let Some(w) = pack.get_mut("weather").and_then(Value::as_object_mut) {
        w.retain(|k, _| {
            k.trim()
                .parse::<i32>()
                .is_ok_and(|y| y < year || (keep_year && y == year))
        });
        if let (Some(d), Some(obj)) = (
            cutoff,
            w.get_mut(&year.to_string()).and_then(Value::as_object_mut),
        ) {
            for arr in obj.values_mut().filter_map(Value::as_array_mut) {
                for v in arr.iter_mut().skip(d) {
                    *v = Value::from(-999.0);
                }
            }
        }
    }
    if let Some(n) = pack.get_mut("ndvi").and_then(Value::as_object_mut) {
        n.retain(|k, _| k.trim().parse::<i32>().is_ok_and(|y| y <= year));
        if let Some(arr) = n.get_mut(&year.to_string()).and_then(Value::as_array_mut) {
            match cutoff {
                Some(d) => arr.retain(|p| {
                    p.get(0)
                        .and_then(Value::as_u64)
                        .is_some_and(|doy| doy as usize <= d)
                }),
                None if !keep_year => arr.clear(),
                None => {}
            }
        }
    }
    let mut val = validation.clone();
    if let Some(crops) = val.get_mut("crops").and_then(Value::as_object_mut) {
        for c in crops.values_mut() {
            if let Some(ys) = c.get_mut("years").and_then(Value::as_object_mut) {
                ys.retain(|k, _| k.trim().parse::<i32>().is_ok_and(|y| y < year));
            }
        }
    }
    (pack, val)
}

/// Real annual prices (log), per crop, from the Pink Sheet; proxies as in `pipeline/quant/calibrate.py`.
#[derive(Debug, Clone, Default)]
pub struct PriceTable {
    log_real: HashMap<String, BTreeMap<i32, f64>>,
}

impl PriceTable {
    /// Loads the Pink Sheet annual real prices. An unreadable or unparsable file is an error; a price series the file
    /// lacks is listed in `LoadReport::skipped` (and every crop priced from it has no revenue rows), never silently
    /// replaced by an empty table.
    pub fn load(path: &Path) -> Result<(PriceTable, LoadReport), LoadError> {
        let text = std::fs::read_to_string(path).map_err(|source| LoadError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| LoadError::Parse {
            path: path.display().to_string(),
            message: e.to_string(),
        })?;
        let mut report = LoadReport::default();
        for name in [
            "Maize",
            "Wheat, US HRW",
            "Soybeans",
            "Soybean oil",
            "Palm oil",
            "Barley",
            "Sorghum",
        ] {
            if v["real"][name].as_object().is_some_and(|o| !o.is_empty()) {
                report.loaded.push(name.to_string());
            } else {
                report.skipped.push((
                    name.to_string(),
                    "no such series in pinksheet_annual.json".into(),
                ));
            }
        }
        if report.loaded.is_empty() {
            return Err(LoadError::Parse {
                path: path.display().to_string(),
                message: "no usable price series under `real`".into(),
            });
        }
        Ok((Self::from_value(&v), report))
    }

    fn from_value(v: &serde_json::Value) -> PriceTable {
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
            basket(&[
                ("Soybean oil", 0.55),
                ("Palm oil", 0.25),
                ("Soybeans", 0.20),
            ]),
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

/// End-of-year climate indices (`climate_indices.json`, `pipeline/climate/fetch_indices.py`): year ->
/// `[oniOND, naoOND, dmiSON]`. A year missing any of the three is left out.
pub fn load_climate_indices(
    path: &Path,
) -> Result<hotar_core::forecast::ClimateIndices, LoadError> {
    let v = read_json(path)?.ok_or_else(|| LoadError::Io {
        path: path.display().to_string(),
        source: std::io::Error::new(std::io::ErrorKind::NotFound, "climate indices missing"),
    })?;
    let mut end_of_year = BTreeMap::new();
    for (ys, o) in v["years"].as_object().into_iter().flatten() {
        let Ok(y) = ys.parse::<i32>() else { continue };
        let get = |k: &str| o.get(k).and_then(Value::as_f64).filter(|x| x.is_finite());
        if let (Some(a), Some(b), Some(c)) = (get("oniOND"), get("naoOND"), get("dmiSON")) {
            end_of_year.insert(y, [a, b, c]);
        }
    }
    Ok(hotar_core::forecast::ClimateIndices { end_of_year })
}

/// `seas5.json` (`pipeline/seas5/fetch_seas5.py`) -> init year -> members `[T, P]` anomalies.
pub fn parse_seas5(v: &Value) -> hotar_core::forecast::SeasonalForecast {
    let mut by_year = BTreeMap::new();
    for (ys, o) in v["years"].as_object().into_iter().flatten() {
        let Ok(y) = ys.parse::<i32>() else { continue };
        let nums = |k: &str| -> Vec<f64> {
            o[k].as_array()
                .map(|a| a.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default()
        };
        let (t, p) = (nums("t2m"), nums("tp"));
        let m: Vec<[f64; 2]> = t.iter().zip(&p).map(|(a, b)| [*a, *b]).collect();
        if !m.is_empty() {
            by_year.insert(y, m);
        }
    }
    hotar_core::forecast::SeasonalForecast { by_year }
}
