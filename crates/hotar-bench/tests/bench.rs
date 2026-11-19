use hotar_bench::data::{load_regions, PriceTable};
use hotar_bench::models::{fit_trend, in_season_cutoff, Model, Task};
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
    // Changing every observed yield from the test year on (across ALL regions) and weather > test year
    // must not change the forecast for that year (for both single models and cross-region hotar-hybrid).
    let regions = load_regions(&root().join("apps/web/public/data"));
    let idx = regions.iter().position(|r| r.id == "baragan").unwrap();
    let crop = "wheat";
    let y = 2014;
    let mut tampered = regions.clone();
    for r in &mut tampered {
        for obs in r.observed.values_mut() {
            for (yy, v) in obs.iter_mut() {
                if *yy >= y {
                    *v *= 3.0;
                }
            }
        }
        for (&wy, w) in r.farm.weather_by_year.iter_mut() {
            if wy > y {
                for t in &mut w.tmax {
                    *t += 15.0;
                }
            }
        }
    }

    for (model_a, model_b) in [
        (fao(), fao()),
        (Model::hybrid("hotar-hybrid"), Model::hybrid("hotar-hybrid")),
    ] {
        for task in [Task::PreSeason, Task::EndOfSeason] {
            let run_one = |regs: &[hotar_bench::data::Region], m: &Model| {
                let r = &regs[idx];
                let train = r.observed[crop]
                    .range(..y)
                    .map(|(k, v)| (*k, *v))
                    .collect();
                let tr = fit_trend(&train, y);
                m.forecast(r, crop, &train, &tr, y, task, regs)
                    .unwrap()
                    .point
            };
            assert_eq!(
                run_one(&regions, &model_a),
                run_one(&tampered, &model_b),
                "leak detected for {} on {:?}",
                model_a.name(),
                task
            );
        }
    }
}

#[test]
fn in_season_never_sees_weather_or_ndvi_after_cutoff() {
    let regions = load_regions(&root().join("apps/web/public/data"));
    let idx = regions.iter().position(|r| r.id == "baragan").unwrap();
    let crop = "maize";
    let y = 2016;
    let d_cut = in_season_cutoff(crop);
    let mut tampered = regions.clone();
    if let Some(w) = tampered[idx].farm.weather_by_year.get_mut(&y) {
        for d in d_cut..w.tmax.len() {
            w.tmax[d] += 25.0;
            w.prcp[d] = 0.0;
        }
    }
    if let Some(pts) = tampered[idx].ndvi.get_mut(&y) {
        for (d, v) in pts.iter_mut() {
            if *d > d_cut {
                *v = 0.01;
            }
        }
    }
    let m1 = Model::hybrid("hotar-hybrid");
    let m2 = Model::hybrid("hotar-hybrid");
    let run_one = |regs: &[hotar_bench::data::Region], m: &Model| {
        let r = &regs[idx];
        let train = r.observed[crop]
            .range(..y)
            .map(|(k, v)| (*k, *v))
            .collect();
        let tr = fit_trend(&train, y);
        m.forecast(r, crop, &train, &tr, y, Task::InSeason, regs)
            .unwrap()
            .point
    };
    assert_eq!(run_one(&regions, &m1), run_one(&tampered, &m2));
}

#[test]
fn backtest_meets_the_phase_zero_gate() {
    let regions = load_regions(&root().join("apps/web/public/data"));
    let prices = PriceTable::load(&root().join("pipeline/quant/data/pinksheet_annual.json"));
    let rep = run(
        &regions,
        &[Model::Trend, fao(), Model::hybrid("hotar-hybrid")],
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
    assert!(eos.skill_vs_trend > 0.2, "{eos:?}");
    let hyb_eos = get("hotar-hybrid", Task::EndOfSeason);
    assert!(
        hyb_eos.skill_vs_trend > eos.skill_vs_trend,
        "hybrid {:?} should beat single fao56 {:?}",
        hyb_eos,
        eos
    );
    for t in [Task::PreSeason, Task::Revenue] {
        let s = get("hotar-fao56", t);
        let c = s.coverage80.unwrap();
        assert!((0.75..=0.85).contains(&c), "{t:?} coverage80 {c}");
    }
}
