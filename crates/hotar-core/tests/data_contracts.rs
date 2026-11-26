//! Data-contract tests: `schemaVersion` handling of farm packs and `quant_params.json`, the imputation counter and
//! the causal groundwater-wetness normals used by hindcasts.

use hotar_core::quant::QuantModel;
use hotar_core::{
    check_schema_version, prepare_farm, prepare_farm_json, EngineError, FarmMeta, FarmPack,
    RawWeatherYear,
};
use serde_json::json;

/// A minimal pack with `years` years of 365 days from `first`, a wetness series that drifts with the year (so a
/// normal that includes later years differs from one that does not).
fn pack_json(first: i32, years: i32, extra: &str) -> String {
    pack_json_with(first, years, extra, |_| None)
}

/// Like `pack_json`, with `override_wet(year)` replacing a year's wetness.
fn pack_json_with(
    first: i32,
    years: i32,
    extra: &str,
    override_wet: impl Fn(i32) -> Option<f64>,
) -> String {
    let mut weather = serde_json::Map::new();
    for y in first..first + years {
        let wet = override_wet(y).unwrap_or(0.4 + 0.02 * f64::from(y - first));
        weather.insert(
            y.to_string(),
            json!({
                "tmax": vec![20.0; 365], "tmin": vec![8.0; 365], "prcp": vec![1.0; 365],
                "gwet": vec![wet; 365], "rad": vec![16.0; 365],
            }),
        );
    }
    format!(
        r#"{{{extra} "meta": {{"id": "t", "lat": 45.0}}, "weather": {}}}"#,
        serde_json::Value::Object(weather)
    )
}

#[test]
fn farm_packs_accept_a_missing_or_major_one_schema_version() {
    for extra in [
        "",
        r#""schemaVersion": 1,"#,
        r#""schemaVersion": 1.0,"#,
        r#""schemaVersion": "1","#,
        r#""schemaVersion": "1.4","#,
        r#""schemaVersion": null,"#,
    ] {
        assert!(
            prepare_farm_json(&pack_json(2001, 3, extra)).is_ok(),
            "should accept {extra}"
        );
    }
}

#[test]
fn farm_packs_reject_any_other_schema_version() {
    for extra in [
        r#""schemaVersion": 2,"#,
        r#""schemaVersion": 0,"#,
        r#""schemaVersion": "2.0","#,
        r#""schemaVersion": "v1","#,
        r#""schemaVersion": true,"#,
        r#""schemaVersion": [1],"#,
    ] {
        match prepare_farm_json(&pack_json(2001, 3, extra)) {
            Err(EngineError::Data(m)) => assert!(m.contains("schemaVersion"), "{m}"),
            other => panic!("{extra} should be rejected, got {other:?}"),
        }
    }
    // the struct path (used by the wasm and server front doors) is checked too
    let pack = FarmPack {
        schema_version: Some(json!(3)),
        ..Default::default()
    };
    assert!(matches!(prepare_farm(pack), Err(EngineError::Data(_))));
}

#[test]
fn quant_params_check_the_schema_version_too() {
    assert!(QuantModel::from_json("{}").is_ok());
    assert!(QuantModel::from_json(r#"{"schemaVersion": 1}"#).is_ok());
    for bad in [r#"{"schemaVersion": 2}"#, r#"{"schemaVersion": "x"}"#] {
        match QuantModel::from_json(bad) {
            Err(EngineError::Data(m)) => assert!(m.contains("schemaVersion"), "{m}"),
            other => panic!("{bad}: {other:?}"),
        }
    }
    // the committed calibrated file declares version 1 and still loads
    let committed = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/web/public/data/quant_params.json"
    ))
    .unwrap();
    assert!(QuantModel::from_json(&committed).is_ok());
}

#[test]
fn the_schema_check_is_a_plain_function() {
    assert!(check_schema_version(None, "x").is_ok());
    assert!(check_schema_version(Some(&json!(1)), "x").is_ok());
    assert!(check_schema_version(Some(&json!(2)), "x").is_err());
}

#[test]
fn imputed_weather_values_are_counted() {
    let mut pack = FarmPack {
        meta: FarmMeta {
            id: "t".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut tmax = vec![20.0; 365];
    tmax[10] = -999.0;
    tmax[11] = f64::NAN;
    pack.weather.insert(
        "2020".into(),
        RawWeatherYear {
            tmax,
            tmin: vec![8.0; 364], // one day short: padded
            prcp: vec![1.0; 365],
            ..Default::default()
        },
    );
    let f = prepare_farm(pack).unwrap();
    // 2 bad tmax days + 1 padded tmin day + the whole (absent) gwet and rad channels, filled by defaults
    assert!(f.imputed_values >= 3);
    let clean = prepare_farm_json(&pack_json(2001, 3, "")).unwrap();
    assert_eq!(clean.imputed_values, 0);
}

#[test]
fn the_causal_normal_equals_a_re_prepared_truncated_pack_bit_for_bit() {
    let full = prepare_farm_json(&pack_json(1990, 36, "")).unwrap();
    for y in [1995, 2001, 2012, 2020, 2025] {
        let truncated = prepare_farm_json(&pack_json(1990, y - 1990, "")).unwrap();
        let causal = full.gwet_normal_before(y).unwrap();
        assert_eq!(causal, truncated.mean_gwet, "year {y}");
    }
    // too short a history: no normal
    assert!(full.gwet_normal_before(1993).is_none());
}

#[test]
fn a_causal_anomaly_does_not_depend_on_later_weather() {
    let base = prepare_farm_json(&pack_json(1990, 36, "")).unwrap();
    let year = 2010;
    let legacy_before = base.year_mean_gwet_anomaly(base.weather(year).unwrap());
    let causal = base.with_causal_gwet_normals();
    let causal_before = causal.year_mean_gwet_anomaly(causal.weather(year).unwrap());

    // make every later year much wetter: the whole-record normal of a re-prepared pack moves, the causal one must not
    let wetter_json = pack_json_with(1990, 36, "", |y| (y > year).then_some(1.0));
    let wetter_legacy = prepare_farm_json(&wetter_json).unwrap();
    let legacy_after = wetter_legacy.year_mean_gwet_anomaly(wetter_legacy.weather(year).unwrap());
    assert_ne!(
        legacy_before, legacy_after,
        "the production normal contains later years"
    );
    let causal_wetter = wetter_legacy.with_causal_gwet_normals();
    let causal_after = causal_wetter.year_mean_gwet_anomaly(causal_wetter.weather(year).unwrap());
    assert_eq!(causal_before, causal_after);
    // and the first years have a neutral anomaly rather than a normal that would need the future
    let first = causal.weather(1990).unwrap();
    assert_eq!(causal.year_mean_gwet_anomaly(first), 0.0);
}
