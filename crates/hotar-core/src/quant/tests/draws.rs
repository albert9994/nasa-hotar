//! Parameter uncertainty: bootstrap replicates of the OU parameters (`crops.<c>.draws` of `quant_params.json`).

use super::*;

/// The shipped model with `n` synthetic replicates per crop: vol x 0.5..1.5, reversion x 0.5..1.5 (opposite ends).
fn model_with_draws(n: usize) -> QuantModel {
    let mut m = default_quant_model();
    for (id, c) in m.crops.iter_mut() {
        if id == "fallow" {
            continue;
        }
        let f = |b: usize| b as f64 / (n - 1) as f64;
        c.draws = Some(ParamDraws {
            vol: (0..n).map(|b| c.vol * (0.5 + f(b))).collect(),
            reversion: (0..n).map(|b| c.reversion * (1.5 - f(b))).collect(),
        });
    }
    m
}

fn without_draws(mut m: QuantModel) -> QuantModel {
    for c in m.crops.values_mut() {
        c.draws = None;
    }
    m
}

#[test]
fn absent_draws_or_the_switch_off_reproduce_the_point_estimate_run_exactly() {
    let f = iowa();
    let r = rot(&["maize", "soybean"]);
    let o = SimOptions::default();
    let drawn = model_with_draws(40);
    let point = without_draws(drawn.clone());
    let c = cfg(300);
    let run = |m: &QuantModel, c: &QuantConfig| {
        quant_simulate(&f, std::slice::from_ref(&r), &o, c, Some(m)).unwrap()
    };
    let base = run(&point, &c);
    let off = QuantConfig {
        param_uncertainty: false,
        ..c.clone()
    };
    assert_eq!(
        run(&drawn, &off),
        base,
        "switch off must equal the point-estimate model"
    );
    // the default config on a model without draws is the point-estimate run too
    assert_eq!(run(&default_quant_model(), &c).len(), 1);
    // and with draws the numbers do move
    assert_ne!(run(&drawn, &c)[0].cvar95, base[0].cvar95);
}

#[test]
fn replicates_widen_the_price_distribution_and_a_path_ignores_the_path_count() {
    let f = iowa();
    let o = SimOptions::default();
    let years: Vec<i32> = (2026..=2040).collect();
    let drawn = model_with_draws(40);
    let point = without_draws(drawn.clone());
    let maize = CROP_IDS.iter().position(|x| *x == "maize").unwrap();
    let (c1, c2) = (cfg(400), cfg(900));
    let sc = resolve_scenario(&f, &o, &c1);
    let wd = build_worlds(&f, &o, &c1, &drawn, &sc, &years);
    let wp = build_worlds(&f, &o, &c1, &point, &sc, &years);
    // the stationary variance of a mixture of vol x 0.5..1.5 exceeds the one of its mean: wider cross-path spread
    let sd = |w: &[Vec<WorldYear>]| {
        let v: Vec<f64> = w.iter().map(|p| p[10].prices[maize].ln()).collect();
        let m = v.iter().sum::<f64>() / v.len() as f64;
        (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64).sqrt()
    };
    assert!(sd(&wd) > sd(&wp) * 1.02, "{} vs {}", sd(&wd), sd(&wp));
    // path i is a function of (seed, i) only, also with replicates
    let wd2 = build_worlds(&f, &o, &c2, &drawn, &sc, &years);
    assert_eq!(wd[17][9].prices, wd2[17][9].prices);
    assert_eq!(wd[399][3].cost_mult, wd2[399][3].cost_mult);
    // the weather and cost streams of a path do not move with replicates (a stream of its own picks the replicate)
    assert_eq!(wd[5][4].hist_idx, wp[5][4].hist_idx);
    assert_eq!(wd[5][4].d_t, wp[5][4].d_t);
}

#[test]
fn replicate_mgf_interpolation_matches_the_direct_monte_carlo() {
    let f = iowa();
    let o = SimOptions::default();
    let m = model_with_draws(25);
    let nu = 5.0;
    let draws = draw_price_params(&f, &o, &m, nu, 25);
    assert_eq!(draws.len(), 25);
    for b in [0usize, 7, 13, 24] {
        let direct = shock_mgf(&price_params_at(&f, &o, &m, Some(b)), nu);
        for i in 0..N_CROPS {
            let rel = (draws[b].shock_mgf[i] / direct[i] - 1.0).abs();
            assert!(
                rel < 2e-3,
                "draw {b} crop {i}: {} vs {}",
                draws[b].shock_mgf[i],
                direct[i]
            );
        }
    }
    // every replicate indexes its own (vol, reversion): the stationary sd varies across replicates
    assert!(draws[0].stat_sd[0] != draws[24].stat_sd[0]);
}

#[test]
fn model_json_round_trips_draws_and_the_stress_scales_them() {
    let m = model_with_draws(10);
    assert_eq!(m.n_draws(), 10);
    let v = serde_json::to_value(&m).unwrap();
    assert_eq!(
        v["crops"]["maize"]["draws"]["vol"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    assert!(
        v["crops"]["fallow"].get("draws").is_none(),
        "no draws => no key"
    );
    let back = QuantModel::from_json(&v.to_string()).unwrap();
    let (bd, md) = (
        back.crops["maize"].draws.as_ref().unwrap(),
        m.crops["maize"].draws.as_ref().unwrap(),
    );
    assert_eq!(bd.len(), md.len());
    for (a, b) in bd
        .reversion
        .iter()
        .zip(&md.reversion)
        .chain(bd.vol.iter().zip(&md.vol))
    {
        assert!((a - b).abs() < 1e-12);
    }
    // a model file without draws parses as before
    assert_eq!(without_draws(m.clone()).n_draws(), 0);
    let mut s = m.clone();
    s.scale_price_vol(1.5);
    let d0 = m.crops["maize"].draws.as_ref().unwrap();
    let d1 = s.crops["maize"].draws.as_ref().unwrap();
    for (a, b) in d0.vol.iter().zip(&d1.vol) {
        assert!((b - (a * 1.5).min(0.65)).abs() < 1e-12);
    }
    // the sensitivity tornado stresses the replicates too: the priceVol row moves a model that only has draws
    let f = iowa();
    let c = QuantConfig {
        sensitivity: true,
        ..cfg(300)
    };
    let r = quant_simulate(
        &f,
        &[rot(&["maize", "soybean"])],
        &SimOptions::default(),
        &c,
        Some(&m),
    )
    .unwrap();
    let row = r[0]
        .sensitivity
        .as_ref()
        .unwrap()
        .iter()
        .find(|x| x.factor == "priceVol")
        .unwrap();
    assert!(
        row.delta_cvar95 < 0.0,
        "x1.5 price volatility must worsen the tail: {row:?}"
    );
}
