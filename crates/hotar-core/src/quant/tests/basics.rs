//! Statistics, bootstrap, horizon / work caps, Sobol' budget and config tests.

use super::*;

#[test]
fn cholesky_is_valid() {
    let l = cholesky_corr(&default_quant_model());
    for i in 0..N_CROPS {
        let norm: f64 = (0..=i).map(|j| l[i][j] * l[i][j]).sum();
        assert!((norm - 1.0).abs() < 1e-9, "row {i}: {norm}");
    }
}

#[test]
fn non_psd_matrix_is_repaired_to_the_nearest_psd() {
    let mut m = default_quant_model();
    // 0.9 / 0.9 / -0.9 triangle cannot be a correlation matrix
    m.price_corr.insert("maize|wheat".into(), 0.9);
    m.price_corr.insert("wheat|barley".into(), 0.9);
    m.price_corr.insert("maize|barley".into(), -0.9);
    let raw = price_corr_matrix(&m);
    assert!(cholesky(&raw).is_none(), "test matrix must be indefinite");
    let fixed = nearest_psd_corr(&raw, 1e-6);
    assert!(cholesky(&fixed).is_some());
    for i in 0..N_CROPS {
        assert!((fixed[i][i] - 1.0).abs() < 1e-9);
    }
    // pairs away from the broken triangle stay close to the input
    let (a, b) = (
        CROP_IDS.iter().position(|c| *c == "soybean").unwrap(),
        CROP_IDS.iter().position(|c| *c == "sunflower").unwrap(),
    );
    assert!((fixed[a][b] - raw[a][b]).abs() < 0.2, "{}", fixed[a][b]);
}

#[test]
fn percentiles_pick_order_statistics() {
    let v: Vec<f64> = (0..=100).map(f64::from).collect();
    assert_eq!(percentile_sorted(&v, 0.1), 10.0);
    assert_eq!(percentile_sorted(&v, 0.5), 50.0);
}

#[test]
fn same_seed_same_numbers() {
    let f = iowa();
    let r = rot(&["maize", "soybean"]);
    let a = quant_simulate(
        &f,
        std::slice::from_ref(&r),
        &SimOptions::default(),
        &cfg(200),
        None,
    )
    .unwrap();
    let b = quant_simulate(
        &f,
        std::slice::from_ref(&r),
        &SimOptions::default(),
        &cfg(200),
        None,
    )
    .unwrap();
    assert_eq!(a, b);
    let other = QuantConfig {
        seed: 7,
        ..cfg(200)
    };
    let c = quant_simulate(&f, &[r], &SimOptions::default(), &other, None).unwrap();
    assert_ne!(a[0].mean_annual, c[0].mean_annual);
}

#[test]
fn common_random_numbers_adding_a_rotation_changes_nothing() {
    let f = iowa();
    let (a, b) = (rot(&["maize", "soybean"]), rot(&["wheat", "sorghum"]));
    let o = SimOptions::default();
    let alone = quant_simulate(&f, std::slice::from_ref(&a), &o, &cfg(300), None).unwrap();
    let both = quant_simulate(&f, &[a, b], &o, &cfg(300), None).unwrap();
    assert_eq!(alone[0], both[0]);
}

#[test]
fn a_path_does_not_depend_on_the_number_of_paths() {
    let f = iowa();
    let o = SimOptions::default();
    let m = default_quant_model();
    let years: Vec<i32> = (2026..=2040).collect();
    let (c1, c2) = (cfg(50), cfg(120));
    let sc = resolve_scenario(&f, &o, &c1);
    let w1 = build_worlds(&f, &o, &c1, &m, &sc, &years);
    let w2 = build_worlds(&f, &o, &c2, &m, &sc, &years);
    assert_eq!(w1[7][5].prices, w2[7][5].prices);
    assert_eq!(w1[49][14].hist_idx, w2[49][14].hist_idx);
}

#[test]
fn var_below_mean_and_cvar_below_var() {
    let f = iowa();
    let rs = quant_simulate(
        &f,
        &[rot(&["maize", "soybean"]), rot(&["wheat", "sorghum"])],
        &SimOptions::default(),
        &cfg(600),
        None,
    )
    .unwrap();
    for r in &rs {
        assert!(r.var95 <= r.mean_annual, "{} {}", r.var95, r.mean_annual);
        assert!(r.cvar95 <= r.var95, "{} {}", r.cvar95, r.var95);
        assert!(r.cvar95_cum <= r.var95_cum);
        assert!(r.var95_cum <= r.cumulative.p50.last().copied().unwrap());
        assert!(r.income.p10.iter().zip(&r.income.p90).all(|(a, b)| a <= b));
        assert!((0.0..=1.0).contains(&r.max_drawdown_pct_p50));
        assert!(r.p_ruin_by_year.windows(2).all(|w| w[0] <= w[1]));
    }
}

#[test]
fn monte_carlo_standard_error_shrinks_like_one_over_root_n() {
    let f = iowa();
    let r = rot(&["maize", "soybean"]);
    let o = SimOptions::default();
    let se = |n| {
        quant_simulate(&f, std::slice::from_ref(&r), &o, &cfg(n), None).unwrap()[0]
            .mc_se
            .mean_annual
    };
    let (small, large) = (se(200), se(3200)); // 16x the paths: SE should fall about 4x
    let ratio = small / large;
    assert!(
        (2.4..6.5).contains(&ratio),
        "SE ratio {ratio} ({small} / {large})"
    );
}

#[test]
fn debt_and_living_costs_raise_the_probability_of_ruin() {
    let f = iowa();
    let r = rot(&["maize", "soybean"]);
    let o = SimOptions::default();
    let base = quant_simulate(&f, std::slice::from_ref(&r), &o, &cfg(400), None).unwrap();
    let burdened = QuantConfig {
        debt_service: 500.0,
        living_cost: 300.0,
        cash_reserve: 200.0,
        ..cfg(400)
    };
    let hard = quant_simulate(&f, &[r], &o, &burdened, None).unwrap();
    assert!(
        hard[0].p_ruin > base[0].p_ruin + 0.05,
        "{} {}",
        base[0].p_ruin,
        hard[0].p_ruin
    );
    assert_eq!(hard[0].mean_annual, base[0].mean_annual);
}

#[test]
fn t_copula_has_heavier_tails_than_gaussian_and_keeps_the_correlation() {
    let model = default_quant_model();
    let chol = cholesky_corr(&model);
    let mut rng = ChaCha8Rng::seed_from_u64(1);
    let (a, b) = (
        CROP_IDS.iter().position(|c| *c == "wheat").unwrap(),
        CROP_IDS.iter().position(|c| *c == "soybean").unwrap(),
    );
    let n = 60_000;
    let (mut xs, mut ys) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for _ in 0..n {
        let s = t_copula_shocks(&mut rng, &chol, 5.0);
        xs.push(s[a]);
        ys.push(s[b]);
    }
    let kurt = |v: &[f64]| {
        let m = v.iter().sum::<f64>() / v.len() as f64;
        let s2 = v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64;
        v.iter().map(|x| (x - m).powi(4)).sum::<f64>() / v.len() as f64 / (s2 * s2)
    };
    let var = xs.iter().map(|x| x * x).sum::<f64>() / n as f64;
    assert!((var - 1.0).abs() < 0.08, "unit variance, got {var}");
    // Gaussian kurtosis is 3; t5 is 9 (sampling noise on kurtosis is large, so test well above 3)
    assert!(kurt(&xs) > 4.5, "kurtosis {}", kurt(&xs));
    let corr = xs.iter().zip(&ys).map(|(x, y)| x * y).sum::<f64>() / n as f64;
    let target = (0..=a.min(b)).map(|j| chol[a][j] * chol[b][j]).sum::<f64>();
    assert!((corr - target).abs() < 0.03, "corr {corr} vs {target}");
    assert!(
        target > 0.5,
        "wheat and soybean prices stay linked (measured 0.67): {target}"
    );
    // joint tail: P(both below the 1 % quantile) is far above the Gaussian-copula value
    let q = |v: &[f64]| {
        let mut s = v.to_vec();
        s.sort_unstable_by(f64::total_cmp);
        s[n / 100]
    };
    let (qx, qy) = (q(&xs), q(&ys));
    let joint = xs
        .iter()
        .zip(&ys)
        .filter(|(x, y)| **x <= qx && **y <= qy)
        .count() as f64
        / n as f64;
    let mut g = ChaCha8Rng::seed_from_u64(2);
    let (mut gx, mut gy) = (vec![], vec![]);
    for _ in 0..n {
        let z: [f64; N_CROPS] = std::array::from_fn(|_| std_normal(&mut g));
        gx.push((0..=a).map(|j| chol[a][j] * z[j]).sum::<f64>());
        gy.push((0..=b).map(|j| chol[b][j] * z[j]).sum::<f64>());
    }
    let (gqx, gqy) = (q(&gx), q(&gy));
    let gjoint = gx
        .iter()
        .zip(&gy)
        .filter(|(x, y)| **x <= gqx && **y <= gqy)
        .count() as f64
        / n as f64;
    assert!(
        joint > gjoint * 1.2,
        "t joint tail {joint} vs gaussian {gjoint}"
    );
}

#[test]
fn prices_have_no_upward_drift_bias_without_inflation() {
    let f = iowa();
    let mut model = default_quant_model();
    model.inputs.drift = 0.0;
    // no price-yield link, so the warming/drying path of the default scenario cannot move the mean
    for c in model.crops.values_mut() {
        c.yield_corr = 0.0;
    }
    let o = SimOptions::default();
    let years: Vec<i32> = (2026..=2050).collect();
    let c = QuantConfig {
        paths: 3000,
        ..Default::default()
    };
    let sc = resolve_scenario(&f, &o, &c);
    let worlds = build_worlds(&f, &o, &c, &model, &sc, &years);
    let maize = CROP_IDS.iter().position(|x| *x == "maize").unwrap();
    let mean_price = model.crops["maize"].price_mean;
    for t in [0usize, 5, 12, 24] {
        let m = worlds.iter().map(|w| w[t].prices[maize]).sum::<f64>() / worlds.len() as f64;
        // sampling error of 3000 paths; allow 3 %
        assert!(
            ((m / mean_price) - 1.0).abs() < 0.03,
            "year {t}: mean price {m} vs {mean_price}"
        );
    }
    // with inflation the mean follows the drift
    let mut infl = default_quant_model();
    infl.inputs.drift = 0.03;
    let wi = build_worlds(&f, &o, &c, &infl, &sc, &years);
    let m = wi.iter().map(|w| w[24].prices[maize]).sum::<f64>() / wi.len() as f64;
    assert!(m / mean_price > 2.0, "{m}");
}

#[test]
fn stationary_bootstrap_has_geometric_blocks_and_wraps_circularly() {
    let mut rng = ChaCha8Rng::seed_from_u64(5);
    let (mut runs, mut blocks) = (0usize, 0usize);
    for _ in 0..4000 {
        let b = stationary_bootstrap(&mut rng, 25, 25, 3.0);
        assert!(b.iter().all(|&i| i < 25));
        blocks += 1;
        for w in b.windows(2) {
            if w[1] == (w[0] + 1) % 25 {
                runs += 1;
            } else {
                blocks += 1;
            }
        }
    }
    let mean_block = (runs + blocks) as f64 / blocks as f64;
    assert!((2.3..3.4).contains(&mean_block), "mean block {mean_block}");
    // a block ending at the last year continues with the first year
    let b = stationary_bootstrap(&mut ChaCha8Rng::seed_from_u64(9), 3, 400, 50.0);
    assert!(b.iter().all(|&i| i < 3));
    assert!(
        b.windows(2).any(|w| w[0] == 2 && w[1] == 0),
        "never wrapped"
    );
}

/// QUANT-004: with circular continuation every record year has marginal frequency 1/n (the non-circular chain drew
/// year 0 at ~0.36x its share).
#[test]
fn stationary_bootstrap_year_frequencies_are_uniform() {
    for n_hist in [15usize, 25, 40] {
        let mut rng = ChaCha8Rng::seed_from_u64(31 + n_hist as u64);
        let mut count = vec![0usize; n_hist];
        let n_paths = 60_000;
        for _ in 0..n_paths {
            for i in stationary_bootstrap(&mut rng, n_hist, 25, 3.0) {
                count[i] += 1;
            }
        }
        let expect = (n_paths * 25) as f64 / n_hist as f64;
        let (lo, hi) = count.iter().fold((f64::MAX, 0.0_f64), |(l, h), &c| {
            (l.min(c as f64), h.max(c as f64))
        });
        assert!(hi / lo < 1.06, "n={n_hist}: max/min {}", hi / lo);
        assert!(
            (count[0] as f64 / expect - 1.0).abs() < 0.04,
            "n={n_hist}: first year at {:.3}x",
            count[0] as f64 / expect
        );
    }
}

/// The RQMC variant draws its block starts from Sobol' dimensions mapped through `severity_order`; the marginal is
/// still uniform over the record (circular continuation, stratified starts).
#[test]
fn rqmc_stationary_bootstrap_year_frequencies_are_uniform() {
    let n_hist = 25;
    let order: Vec<usize> = (0..n_hist).rev().collect();
    let dims: Vec<usize> = (0..16).collect();
    let mut rng = ChaCha8Rng::seed_from_u64(77);
    let mut count = vec![0usize; n_hist];
    let n_paths = 20_000;
    for i in 0..n_paths {
        let q = rqmc::RqmcPoint::new(3, 0, i);
        for y in stationary_bootstrap_rqmc(&q, &dims, &mut rng, &order, 25, 3.0) {
            count[y] += 1;
        }
    }
    let (lo, hi) = count.iter().fold((f64::MAX, 0.0_f64), |(l, h), &c| {
        (l.min(c as f64), h.max(c as f64))
    });
    assert!(hi / lo < 1.08, "max/min {}", hi / lo);
}

#[test]
fn horizon_is_capped_and_rejected_before_any_allocation() {
    let f = iowa();
    let r = rot(&["maize", "soybean"]);
    let o = SimOptions::default();
    let huge = QuantConfig {
        from_year: 0,
        to_year: 2_000_000_000,
        ..cfg(200)
    };
    assert!(matches!(
        quant_simulate(&f, std::slice::from_ref(&r), &o, &huge, None),
        Err(EngineError::HorizonTooLong {
            years: 2_000_000_001,
            max: 60
        })
    ));
    let extreme = QuantConfig {
        from_year: i32::MIN,
        to_year: i32::MAX,
        ..cfg(200)
    };
    assert!(matches!(
        quant_simulate(&f, std::slice::from_ref(&r), &o, &extreme, None),
        Err(EngineError::HorizonTooLong { .. })
    ));
    let pool = vec!["maize".to_string(), "wheat".to_string()];
    assert!(matches!(
        crop_margin_scenarios(&f, &pool, &o, &huge, None),
        Err(EngineError::HorizonTooLong { .. })
    ));
    // exactly MAX_YEARS is allowed, one more is not
    let at = QuantConfig {
        from_year: 2026,
        to_year: 2026 + MAX_YEARS - 1,
        ..cfg(20)
    };
    assert!(quant_simulate(&f, std::slice::from_ref(&r), &o, &at, None).is_ok());
    let over = QuantConfig {
        to_year: at.to_year + 1,
        ..at
    };
    assert!(matches!(
        quant_simulate(&f, std::slice::from_ref(&r), &o, &over, None),
        Err(EngineError::HorizonTooLong { years: 61, max: 60 })
    ));
    // a reversed range is an error, not a silent one-year run
    let reversed = QuantConfig {
        from_year: 2050,
        to_year: 2026,
        ..cfg(20)
    };
    assert!(matches!(
        quant_simulate(&f, std::slice::from_ref(&r), &o, &reversed, None),
        Err(EngineError::Data(_))
    ));
}

#[test]
fn work_budget_caps_paths_years_rotations_and_sensitivity() {
    let f = iowa();
    let o = SimOptions::default();
    // 50 000 paths x 60 years x 32 steps is exactly the budget: it passes the check (not run here)
    let full = QuantConfig {
        paths: MAX_PATHS,
        from_year: 2026,
        to_year: 2085,
        ..Default::default()
    };
    assert!(check_work(&full, 60, 32).is_ok());
    assert!(matches!(
        check_work(&full, 60, 33),
        Err(EngineError::WorkBudgetExceeded { max: MAX_WORK, .. })
    ));
    let sens = QuantConfig {
        sensitivity: true,
        ..full.clone()
    };
    assert!(check_work(&sens, 60, 8).is_ok());
    assert!(check_work(&sens, 60, 9).is_err());
    // end to end: too many rotations for the paths x years requested are refused before any world is built
    let many: Vec<Vec<RotationStep>> = (0..40).map(|_| rot(&["maize", "soybean"])).collect();
    let big = QuantConfig {
        paths: MAX_PATHS,
        from_year: 2026,
        to_year: 2085,
        ..Default::default()
    };
    assert!(matches!(
        quant_simulate(&f, &many, &o, &big, None),
        Err(EngineError::WorkBudgetExceeded { .. })
    ));
    // the portfolio kernel counts one step per candidate crop
    let pool: Vec<String> = [
        "maize",
        "wheat",
        "soybean",
        "sunflower",
        "pea",
        "barley",
        "sorghum",
        "millet",
        "rapeseed",
    ]
    .map(String::from)
    .to_vec();
    let wide = QuantConfig {
        paths: MAX_PATHS,
        from_year: 2026,
        to_year: 2085,
        ..Default::default()
    };
    assert!(check_work(&wide, 60, pool.len()).is_ok());
    assert!(check_work(&wide, 60, 40).is_err());
}

/// ENG-TEST-004 / ENG-CRAFT-002: the fallback climate layout (base 2) used to request Sobol' dimensions 32 and 33
/// of 32, which the generator silently refused.
#[test]
fn sobol_dimension_budget_holds_for_both_layouts() {
    for fallback in [false, true] {
        let map = SobolMap::new(fallback);
        let dims = map.all_dims();
        assert!(
            dims.iter().all(|&d| d < rqmc::MAX_DIMS),
            "fallback={fallback}: {dims:?}"
        );
        let mut uniq = dims.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(
            uniq.len(),
            dims.len(),
            "fallback={fallback}: a dimension is used twice"
        );
        // every dimension the map hands out is a real generator dimension
        let q = rqmc::RqmcPoint::new(1, 0, 3);
        for off in 0..SobolMap::SIZE {
            match map.dim(off) {
                Some(d) => assert!(q.dim_u01(d).is_some()),
                None => assert!(map.prng_offsets().contains(&off)),
            }
        }
        assert!(map.weather_dims().iter().all(|&d| d < rqmc::MAX_DIMS));
    }
    // the full layout fits exactly; the fallback layout drops the two lowest-priority inputs to the PRNG by design
    assert!(SobolMap::new(false).prng_offsets().is_empty());
    assert_eq!(SobolMap::new(false).all_dims().len(), rqmc::MAX_DIMS);
    assert_eq!(
        SobolMap::new(true).prng_offsets(),
        vec![SobolMap::PC2_LEVEL, SobolMap::WEATHER_BLOCK_15]
    );
    assert_eq!(SobolMap::new(true).all_dims().len(), rqmc::MAX_DIMS);
}

#[test]
fn config_enums_keep_the_wire_format_and_reject_typos() {
    let c: QuantConfig = serde_json::from_str(
        r#"{"rngMode":"prng","gcmWeighting":"equal","insuranceType":"yield","ssp":"ssp585"}"#,
    )
    .unwrap();
    assert_eq!(c.rng_mode, RngMode::Prng);
    assert_eq!(c.gcm_weighting, GcmWeighting::Equal);
    assert_eq!(c.insurance_type, InsuranceType::Yield);
    assert_eq!(c.ssp, Ssp::Ssp585);
    // defaults are the previous string defaults and serialise to the same strings
    let d: QuantConfig = serde_json::from_str("{}").unwrap();
    let v = serde_json::to_value(&d).unwrap();
    assert_eq!(v["rngMode"], "rqmc");
    assert_eq!(v["gcmWeighting"], "tcr");
    assert_eq!(v["insuranceType"], "revenue");
    assert_eq!(v["ssp"], "ssp245");
    assert_eq!(d.ssp.as_str(), "ssp245");
    for (ssp, key) in [
        (Ssp::Ssp126, "ssp126"),
        (Ssp::Ssp245, "ssp245"),
        (Ssp::Ssp370, "ssp370"),
        (Ssp::Ssp585, "ssp585"),
    ] {
        assert_eq!(ssp.as_str(), key);
        assert_eq!(serde_json::to_value(ssp).unwrap(), key);
    }
    // a typo (or a wrong case) is an error, not a silent default
    for bad in [
        r#"{"rngMode":"prgn"}"#,
        r#"{"rngMode":"PRNG"}"#,
        r#"{"gcmWeighting":"Equal"}"#,
        r#"{"insuranceType":"Yield"}"#,
        r#"{"ssp":"ssp999"}"#,
    ] {
        assert!(serde_json::from_str::<QuantConfig>(bad).is_err(), "{bad}");
    }
    // unknown keys stay tolerated (forward compatibility with newer clients)
    assert!(serde_json::from_str::<QuantConfig>(r#"{"someFutureKnob":1}"#).is_ok());
}
