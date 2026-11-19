use hotar_bench::data::{load_regions, PriceTable};
use hotar_bench::models::{fit_trend, Model, Task};
use hotar_bench::{run, Protocol};
use hotar_core::season::simulate_season;
use hotar_core::SimOptions;
use std::path::PathBuf;
use std::sync::Arc;

fn root() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn fao() -> Model {
    Model::sim(
        "hotar-fao56",
        Arc::new(|farm, crop, year, dt| {
            let o = SimOptions {
                d_t: dt,
                ..SimOptions::default()
            };
            simulate_season(farm, crop, year, &o, false)
                .ok()
                .map(|r| r.yield_t_ha)
        }),
    )
}

#[test]
fn regions_load_without_their_fitted_calibration() {
    let regions = load_regions(&root().join("apps/web/public/data"));
    assert_eq!(regions.len(), 6);
    for r in &regions {
        assert!(
            r.farm.meta.calib.is_empty() && r.farm.meta.yield_var.is_empty(),
            "{}",
            r.id
        );
        assert_eq!(r.farm.years, r.farm.record_years);
        assert!(!r.observed.is_empty());
    }
}

#[test]
fn a_forecast_never_sees_the_future() {
    // changing every observed yield from the test year on must not change the forecast for that year
    let regions = load_regions(&root().join("apps/web/public/data"));
    let r = regions.iter().find(|r| r.id == "baragan").unwrap().clone();
    let crop = "wheat";
    let y = 2012;
    let model = fao();
    let fc = |obs: &std::collections::BTreeMap<i32, f64>| {
        let train = obs.range(..y).map(|(k, v)| (*k, *v)).collect();
        let tr = fit_trend(&train, y);
        model
            .forecast(&r, crop, &train, &tr, y, Task::PreSeason)
            .unwrap()
            .point
    };
    let original = r.observed[crop].clone();
    let mut tampered = original.clone();
    for (yy, v) in tampered.iter_mut() {
        if *yy >= y {
            *v *= 3.0;
        }
    }
    assert_eq!(fc(&original), fc(&tampered));
}

#[test]
fn backtest_meets_the_phase_zero_gate() {
    let regions = load_regions(&root().join("apps/web/public/data"));
    let prices = PriceTable::load(&root().join("pipeline/quant/data/pinksheet_annual.json"));
    let rep = run(
        &regions,
        &[Model::Trend, fao()],
        &prices,
        &Protocol::default(),
    );
    let get = |m: &str, t: Task| {
        rep.overall
            .iter()
            .find(|r| r.model == m && r.task == t)
            .unwrap()
            .scores
            .clone()
    };
    let eos = get("hotar-fao56", Task::EndOfSeason);
    assert!(eos.n > 400);
    // the simulator must add information over the technology trend when the season's weather is known
    assert!(eos.skill_vs_trend > 0.2, "{eos:?}");
    // pre-season and revenue bands must be calibrated: the 80 % band holds 75-85 % of outcomes
    for t in [Task::PreSeason, Task::Revenue] {
        let s = get("hotar-fao56", t);
        let c = s.coverage80.unwrap();
        assert!((0.75..=0.85).contains(&c), "{t:?} coverage80 {c}");
    }
}
