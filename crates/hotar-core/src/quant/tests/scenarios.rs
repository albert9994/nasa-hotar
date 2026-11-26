//! Scenario tests on the real packs: soil memory, CMIP6 models, costs, insurance, credit, RQMC and timing.

use super::*;

#[test]
fn sensitivity_rows_have_the_expected_signs() {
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
        None,
    )
    .unwrap();
    let s = r[0].sensitivity.as_ref().unwrap();
    assert_eq!(s.len(), 3);
    let warm = s.iter().find(|x| x.factor == "warming").unwrap();
    assert!(warm.delta_mean_annual < 0.0, "{warm:?}");
    let jumps = s.iter().find(|x| x.factor == "costJumps").unwrap();
    assert!(jumps.delta_cvar95 <= 0.0, "{jumps:?}");
}

#[test]
fn co2_pathway_lifts_c3_income_relative_to_a_fixed_climate() {
    let f = iowa();
    let r = rot(&["wheat", "pea"]);
    let o = SimOptions::default();
    let with = quant_simulate(&f, std::slice::from_ref(&r), &o, &cfg(300), None).unwrap();
    let without = QuantConfig {
        co2: false,
        ..cfg(300)
    };
    let wo = quant_simulate(&f, &[r], &o, &without, None).unwrap();
    assert!(
        with[0].mean_annual > wo[0].mean_annual,
        "{} {}",
        with[0].mean_annual,
        wo[0].mean_annual
    );
}

#[test]
fn fill_interpolation_tracks_the_daily_model() {
    let f = real("baragan");
    let r = ResolvedRotation::new(&rot(&["maize", "wheat"])).unwrap();
    let carry = phase_carry(&f, &r);
    let o = SimOptions::default();
    let mut worst = 0.0_f64;
    let mut scale = 0.0_f64;
    for (hi, y) in f.years.iter().enumerate().step_by(3) {
        let w = &f.weather_by_year[y];
        for s in 0..2 {
            let run = |init: f64| {
                let ctx = CarryOverContext {
                    initial_fill: init,
                    rotation_factor: carry[s].rotation_factor,
                    cost_delta_usd_ha: carry[s].cost_delta_usd_ha,
                };
                let x = simulate_season_ctx(&f, r.crops[s], w, &o, false, ctx);
                (x.yield_t_ha, x.cost, x.ending_fill_fraction)
            };
            let cell = SeasonCell {
                at: std::array::from_fn(|j| run(START_FILL_MIN + j as f64 * KNOT_STEP)),
            };
            for init in [0.27, 0.33, 0.49, 0.61, 0.70, 0.83, 0.9] {
                let (ye, _, _) = run(init);
                let (yi, _, _) = cell.at_fill(init);
                worst = worst.max((ye - yi).abs());
                scale = scale.max(ye);
            }
        }
        let _ = hi;
    }
    // linear interpolation between 0.18-wide fill knots: within 4 % of the largest yield
    assert!(
        worst < 0.04 * scale,
        "max error {worst} t/ha (scale {scale})"
    );
}

#[test]
fn soil_memory_carries_a_drought_into_the_next_season() {
    let f = real("baragan");
    let r = ResolvedRotation::new(&rot(&["maize", "wheat"])).unwrap();
    let o = SimOptions::default();
    let years = [2026, 2027];
    let pos = |y: i32| f.record_years.iter().position(|&x| x == y).unwrap();
    let (dry, wet, next) = (pos(2022), pos(2005), pos(2019));
    let wy = |hi: usize| WorldYear {
        hist_idx: hi,
        model: u16::MAX,
        d_t: 0.0,
        d_p: 0.0,
        shape: usize::MAX,
        co2: 425.0,
        prices: [200.0; N_CROPS],
        proj_prices: [200.0; N_CROPS],
        cost_mult: 1.0,
        deflator: 1.0,
    };
    let worlds = vec![vec![wy(dry), wy(next)], vec![wy(wet), wy(next)]];
    let c = QuantConfig::default();
    let sc = resolve_scenario(&f, &o, &c);
    let ki = key_index(&worlds);
    let mem = rotation_seasons(&f, &r, &o, &c, &sc, &years, &worlds, &ki);
    let year2 =
        |sp: &SeasonPaths, p: usize| sp.yields[sp.idx(p, 1, 0)] + sp.yields[sp.idx(p, 1, 1)];
    assert!(
        year2(&mem, 0) < year2(&mem, 1),
        "after a dry year: {} vs wet: {}",
        year2(&mem, 0),
        year2(&mem, 1)
    );
    let legacy = QuantConfig {
        soil_memory: false,
        ..QuantConfig::default()
    };
    let v1 = rotation_seasons(&f, &r, &o, &legacy, &sc, &years, &worlds, &ki);
    assert!(
        (year2(&v1, 0) - year2(&v1, 1)).abs() < 1e-9,
        "v1 forgets the previous season"
    );
}

#[test]
fn real_packs_use_monthly_shapes_and_weighted_models() {
    for id in ["baragan", "iowa", "kansas", "dolj", "teleorman", "vaslui"] {
        let f = real(id);
        assert!(
            f.scenario_monthly("ssp245").is_some(),
            "{id}: monthly shape"
        );
        assert!(
            f.scenario_monthly("ssp585").is_some(),
            "{id}: monthly shape"
        );
    }
    let f = real("baragan");
    let r = one(&f, &["maize", "wheat"], &cfg(1000));
    let by = r.by_model.as_ref().expect("per-model risk");
    assert_eq!(by.len(), 5);
    let uk = by.iter().find(|m| m.model == "UKESM1-0-LL").unwrap();
    let mpi = by.iter().find(|m| m.model == "MPI-ESM1-2-HR").unwrap();
    assert!(uk.weight < 0.05 && mpi.weight > 0.2, "{uk:?} {mpi:?}");
    assert!((by.iter().map(|m| m.weight).sum::<f64>() - 1.0).abs() < 0.01);
    // stratified allocation: every model, even a 2 % one, is simulated on the same number of paths
    assert!(by.iter().all(|m| m.paths == 200), "{by:?}");
    let rb = r.robust.as_ref().expect("robust bound");
    assert!(rb.worst_cvar95 <= r.cvar95 + 1.0, "{rb:?} vs {}", r.cvar95);
    assert!(rb.ambiguity <= 0.0);
    let eq = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            gcm_weighting: GcmWeighting::Equal,
            ..cfg(1000)
        },
    );
    let w = eq.by_model.unwrap();
    assert!(w.iter().all(|m| (m.weight - 0.2).abs() < 1e-3));
    // hot models get through: the equal-weight ensemble ends warmer
    assert!(
        eq.mean_dt_end > r.mean_dt_end,
        "{} {}",
        eq.mean_dt_end,
        r.mean_dt_end
    );
    assert_eq!(r.engine, ENGINE_ID);
}

#[test]
fn variance_calibration_keeps_the_spread_between_climate_models() {
    let f = real("iowa");
    let c = cfg(1000);
    let off = QuantConfig {
        variance_calibration: false,
        ..c.clone()
    };
    let on = one(&f, &["maize", "soybean"], &c);
    let raw = one(&f, &["maize", "soybean"], &off);
    let spread = |r: &QuantResult| {
        let m: Vec<f64> = r
            .by_model
            .as_ref()
            .unwrap()
            .iter()
            .map(|x| x.mean_annual)
            .collect();
        m.iter().cloned().fold(f64::MIN, f64::max) - m.iter().cloned().fold(f64::MAX, f64::min)
    };
    // Iowa's factor is 0.35: weather swings shrink, the model-to-model spread of the means must not
    assert!(on.sd_annual < 0.8 * raw.sd_annual);
    let (a, b) = (spread(&on), spread(&raw));
    assert!(
        (a - b).abs() < 0.15 * b.abs() + 10.0,
        "model spread {a} vs {b}"
    );
}

#[test]
fn weighted_ensemble_matches_the_weighted_model_means() {
    let f = real("baragan");
    let r = one(&f, &["maize", "wheat"], &cfg(1000));
    let by = r.by_model.unwrap();
    let wm: f64 = by.iter().map(|m| m.weight * m.mean_annual).sum::<f64>()
        / by.iter().map(|m| m.weight).sum::<f64>();
    assert!(
        (wm - r.mean_annual).abs() < 1.0,
        "{wm} vs {}",
        r.mean_annual
    );
}

#[test]
fn todays_climate_is_the_recent_window_and_quant_resamples_the_whole_record() {
    let f = real("baragan");
    assert_eq!(f.years.first(), Some(&2001));
    assert_eq!(f.record_years.first(), Some(&1984));
    assert!(f.record_years.len() >= 40);
    // the observed warming trend of the record is positive and used for detrending
    let sc = resolve_scenario(&f, &SimOptions::default(), &cfg(10));
    let tr = sc.hist.trend.expect("record trend");
    assert!((0.02..0.10).contains(&tr.slope), "{tr:?}");
    assert_eq!(tr.end_year, 2025);
}

#[test]
fn input_costs_co_move_with_maize_prices_as_measured() {
    let f = iowa();
    let o = SimOptions::default();
    let years: Vec<i32> = (2026..=2045).collect();
    let c = QuantConfig {
        paths: 2000,
        ..Default::default()
    };
    let sc = resolve_scenario(&f, &o, &c);
    let corr_of = |m: &QuantModel| {
        let w = build_worlds(&f, &o, &c, m, &sc, &years);
        let (mut xs, mut ys) = (vec![], vec![]);
        for p in &w {
            for t in 1..p.len() {
                xs.push((p[t].cost_mult / p[t - 1].cost_mult).ln());
                ys.push((p[t].prices[MAIZE] / p[t - 1].prices[MAIZE]).ln());
            }
        }
        let n = xs.len() as f64;
        let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
        let sxy: f64 = xs.iter().zip(&ys).map(|(a, b)| (a - mx) * (b - my)).sum();
        let sxx: f64 = xs.iter().map(|a| (a - mx).powi(2)).sum();
        let syy: f64 = ys.iter().map(|b| (b - my).powi(2)).sum();
        sxy / (sxx * syy).sqrt()
    };
    let measured = default_quant_model();
    assert!(measured.inputs.price_corr > 0.5);
    let mut indep = measured.clone();
    indep.inputs.price_corr = 0.0;
    let (a, b) = (corr_of(&measured), corr_of(&indep));
    assert!(a > b + 0.2, "coupled {a} vs independent {b}");
}

#[test]
fn regional_warming_does_not_lift_world_prices() {
    // hot scenario, strong yield-price link: the mean price path must follow inflation only
    let f = real("baragan");
    let o = SimOptions::default();
    let years: Vec<i32> = (2026..=2050).collect();
    // (point estimates: with the bootstrap replicates the wider stationary spread meets the 0.3..3.5 price clamps and
    // lifts the mean by a few percent, see `parameter_uncertainty_keeps_the_mean_price_near_inflation`)
    let c = QuantConfig {
        paths: 3000,
        ssp: Ssp::Ssp585,
        param_uncertainty: false,
        ..Default::default()
    };
    let mut m = default_quant_model();
    m.inputs.drift = 0.0;
    for p in m.crops.values_mut() {
        p.yield_corr = -0.6;
    }
    let sc = resolve_scenario(&f, &o, &c);
    let w = build_worlds(&f, &o, &c, &m, &sc, &years);
    let wheat = CROP_IDS.iter().position(|x| *x == "wheat").unwrap();
    let mean_at = |t: usize| w.iter().map(|p| p[t].prices[wheat]).sum::<f64>() / w.len() as f64;
    let p0 = f
        .meta
        .prices
        .get("wheat")
        .copied()
        .unwrap_or(m.crops["wheat"].price_mean);
    for t in [5usize, 15, 24] {
        let r = mean_at(t) / p0;
        assert!((r - 1.0).abs() < 0.04, "year {t}: mean wheat price x{r:.3}");
    }
}

#[test]
fn parameter_uncertainty_keeps_the_mean_price_near_inflation() {
    let f = real("baragan");
    let o = SimOptions::default();
    let years: Vec<i32> = (2026..=2050).collect();
    let c = QuantConfig {
        paths: 3000,
        ssp: Ssp::Ssp585,
        ..Default::default()
    };
    let mut m = default_quant_model();
    assert!(
        m.n_draws() > 0,
        "the shipped model carries bootstrap replicates"
    );
    m.inputs.drift = 0.0;
    let sc = resolve_scenario(&f, &o, &c);
    let w = build_worlds(&f, &o, &c, &m, &sc, &years);
    let wheat = CROP_IDS.iter().position(|x| *x == "wheat").unwrap();
    let p0 = f
        .meta
        .prices
        .get("wheat")
        .copied()
        .unwrap_or(m.crops["wheat"].price_mean);
    for t in [5usize, 15, 24] {
        let r = w.iter().map(|p| p[t].prices[wheat]).sum::<f64>() / w.len() as f64 / p0;
        assert!((r - 1.0).abs() < 0.05, "year {t}: mean wheat price x{r:.3}");
    }
}

#[test]
fn input_costs_stay_mean_reverting_over_the_horizon() {
    let f = iowa();
    let o = SimOptions::default();
    let years: Vec<i32> = (2026..=2050).collect();
    let c = QuantConfig {
        paths: 3000,
        ..Default::default()
    };
    let mut m = default_quant_model();
    m.inputs.jump_prob = 0.0;
    let sc = resolve_scenario(&f, &o, &c);
    let w = build_worlds(&f, &o, &c, &m, &sc, &years);
    let sd_at = |t: usize| {
        let v: Vec<f64> = w.iter().map(|p| p[t].cost_mult.ln()).collect();
        let mu = v.iter().sum::<f64>() / v.len() as f64;
        (v.iter().map(|x| (x - mu).powi(2)).sum::<f64>() / v.len() as f64).sqrt()
    };
    let (s10, s24) = (sd_at(9), sd_at(24));
    // OU: the spread settles at vol / sqrt(1 - φ²) instead of growing like sqrt(t)
    let stat = m.inputs.vol / (1.0 - (-2.0 * m.inputs.reversion).exp()).sqrt();
    assert!(s24 < 1.1 * s10, "{s10} -> {s24}");
    assert!(
        (s24 / stat - 1.0).abs() < 0.15,
        "{s24} vs stationary {stat}"
    );
    // and the mean cost index follows the drift (mean-preserving)
    let mean24 = w.iter().map(|p| p[24].cost_mult).sum::<f64>() / w.len() as f64;
    let expect = ((m.inputs.drift + m.inputs.real_drift) * 25.0).exp();
    assert!((mean24 / expect - 1.0).abs() < 0.03, "{mean24} vs {expect}");
}

#[test]
fn engine_defaults_are_the_shipped_calibration() {
    let file = QuantModel::from_json(QUANT_PARAMS_JSON).unwrap();
    let d = default_quant_model();
    assert_eq!(d.crops["maize"].vol, file.crops["maize"].vol);
    assert_eq!(d.inputs.price_corr, file.inputs.price_corr);
    assert!(d.source.contains("Pink Sheet"));
}

#[test]
fn subsidy_and_tech_trend_lift_income() {
    let f = iowa();
    let base = one(&f, &["maize", "soybean"], &cfg(300));
    let sub = one(
        &f,
        &["maize", "soybean"],
        &QuantConfig {
            subsidy_usd_ha: 150.0,
            ..cfg(300)
        },
    );
    assert!((sub.mean_annual - base.mean_annual - 150.0).abs() < 0.2);
    let tech = one(
        &f,
        &["maize", "soybean"],
        &QuantConfig {
            tech_trend_yr: 0.01,
            ..cfg(300)
        },
    );
    let last = base.income.p50.len() - 1;
    assert!(tech.income.p50[last] > base.income.p50[last]);
    assert!(
        tech.income.p50[last] - base.income.p50[last] > tech.income.p50[0] - base.income.p50[0]
    );
}

#[test]
fn insurance_trades_mean_for_tail_and_credit_lowers_ruin() {
    let f = real("baragan");
    let c = QuantConfig {
        cash_reserve: 150.0,
        living_cost: 250.0,
        ..cfg(800)
    };
    let none = one(&f, &["maize", "wheat"], &c);
    let ins = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            insurance_coverage: 0.75,
            ..c.clone()
        },
    );
    let st = ins.insurance.as_ref().expect("insurance stats");
    assert!(st.mean_indemnity > 0.0 && st.p_claim > 0.0);
    // the farmer pays (1 + load) x (1 - 0.5) of the fair premium, so subsidised cover adds money on average
    assert!(
        (st.farmer_premium - st.fair_premium * 1.1 * 0.5).abs() < 1.0,
        "{st:?}"
    );
    assert!(
        ins.mean_annual > none.mean_annual,
        "{} {}",
        ins.mean_annual,
        none.mean_annual
    );
    assert!(
        ins.cvar95 > none.cvar95 + 10.0,
        "{} {}",
        ins.cvar95,
        none.cvar95
    );
    assert!(ins.p_ruin <= none.p_ruin);
    // unsubsidised, loaded cover costs money on average but still thins the tail
    let full = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            insurance_coverage: 0.75,
            insurance_subsidy: 0.0,
            insurance_load: 0.2,
            ..c.clone()
        },
    );
    assert!(full.mean_annual < none.mean_annual);
    assert!(full.cvar95 > none.cvar95);
    let yield_only = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            insurance_coverage: 0.75,
            insurance_type: InsuranceType::Yield,
            ..c.clone()
        },
    );
    assert_eq!(yield_only.insurance.unwrap().kind, "yield");

    let credit = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            credit_limit: 600.0,
            ..c.clone()
        },
    );
    assert!(
        credit.p_ruin < none.p_ruin,
        "{} {}",
        credit.p_ruin,
        none.p_ruin
    );
    assert_eq!(credit.mean_annual, none.mean_annual);
}

#[test]
fn tail_attribution_is_exact_and_names_a_driver() {
    let f = real("baragan");
    let r = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            insurance_coverage: 0.7,
            ..cfg(600)
        },
    );
    let a = r.risk_attribution.as_ref().expect("attribution");
    let sum: f64 = a.channels.iter().map(|c| c.usd_ha).sum();
    assert!(
        (sum - (a.tail_mean - a.mean)).abs() < 1.5,
        "{sum} vs {}",
        a.tail_mean - a.mean
    );
    assert_eq!(a.channels.len(), 5);
    let shares: f64 = a.channels.iter().map(|c| c.share).sum();
    assert!((shares - 1.0).abs() < 0.01, "{shares}");
    // the insurance channel exists; its sign is not fixed: after insurance the remaining worst years are often
    // the ones it does not cover (cost spikes, losses above the deductible). That insurance lifts the tail is
    // checked by `insurance_trades_mean_for_tail_and_credit_lowers_ruin`.
    assert!(a.channels.iter().any(|c| c.id == "insurance"));
    assert!(["weather", "prices", "inputCosts", "trend"].contains(&a.top_driver.as_str()));
    assert!(a.tail_mean < a.mean);
    let iqr = r.income_iqr.as_ref().unwrap();
    for t in 0..r.years.len() {
        assert!(r.income.p10[t] <= iqr.p25[t] && iqr.p25[t] <= r.income.p50[t]);
        assert!(r.income.p50[t] <= iqr.p75[t] && iqr.p75[t] <= r.income.p90[t]);
    }
}

#[test]
fn rqmc_cuts_mc_se_significantly_over_prng_at_same_paths() {
    let f = real("baragan");
    let r = rot(&["maize", "wheat"]);
    let o = SimOptions::default();
    // The sampler is measured on the stationary start (year-0 prices random): with the calibrated market state the
    // year-0 price is known, which removes the input RQMC stratifies best and lowers both errors (PRNG emp sd 8.8 ->
    // 5.3, RQMC 5.8 -> 4.4) while shrinking their ratio.
    let mut model = default_quant_model();
    for c in model.crops.values_mut() {
        c.last_dev = None;
    }
    // Run across 12 independent seeds to measure true empirical RMSE of mean_annual & cvar95
    let run_mode = |mode: RngMode| -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        let (mut means, mut cvars, mut ses) = (vec![], vec![], vec![]);
        for s in 1u64..=12 {
            let c = QuantConfig {
                paths: 1280, // 4 complete 64-pt Owen-Sobol replicates x 5 GCMs
                seed: 1000 + s * 17,
                rng_mode: mode,
                ..cfg(1280)
            };
            let res = quant_simulate(&f, std::slice::from_ref(&r), &o, &c, Some(&model)).unwrap();
            means.push(res[0].mean_annual);
            cvars.push(res[0].cvar95);
            ses.push(res[0].mc_se.mean_annual);
        }
        (means, cvars, ses)
    };
    let (m_prng, _, se_prng) = run_mode(RngMode::Prng);
    let (m_rqmc, _, se_rqmc) = run_mode(RngMode::Rqmc);
    let sd = |v: &[f64]| {
        let mu = v.iter().sum::<f64>() / v.len() as f64;
        (v.iter().map(|x| (x - mu).powi(2)).sum::<f64>() / (v.len() - 1) as f64).sqrt()
    };
    let mean_of = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    // RQMC must match PRNG mean (unbiased!) while cutting standard error sharply
    assert!(
        (mean_of(&m_rqmc) - mean_of(&m_prng)).abs() < 6.0,
        "unbiased mean: rqmc {} vs prng {}",
        mean_of(&m_rqmc),
        mean_of(&m_prng)
    );
    let emp_ratio = sd(&m_prng) / sd(&m_rqmc).max(1e-6);
    let se_ratio = mean_of(&se_prng) / mean_of(&se_rqmc).max(1e-6);
    eprintln!(
        "RQMC vs PRNG (Baragan, N=1280): emp_sd {:.2} vs {:.2} ({:.2}x), reported mc_se {:.2} vs {:.2} ({:.2}x)",
        sd(&m_rqmc),
        sd(&m_prng),
        emp_ratio,
        mean_of(&se_rqmc),
        mean_of(&se_prng),
        se_ratio
    );
    assert!(
        se_ratio >= 1.6 && emp_ratio >= 1.35,
        "expected substantial RQMC variance reduction: se_ratio={se_ratio:.2}, emp_ratio={emp_ratio:.2}"
    );
}

#[test]
fn forward_hedging_and_land_rent_shift_cvar_and_ruin_correctly() {
    let f = real("baragan");
    let base = one(&f, &["maize", "wheat"], &cfg(640));
    assert!(base.cvar99 <= base.var99 && base.var99 <= base.var95 + 0.1);
    let rented = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            land_rent_usd_ha: 150.0,
            cash_reserve: 200.0,
            ..cfg(640)
        },
    );
    // Cash rent shifts mean annual net down by exactly 150 $/ha and raises ruin
    assert!(
        ((base.mean_annual - rented.mean_annual) - 150.0).abs() < 0.5,
        "{} vs {}",
        base.mean_annual,
        rented.mean_annual
    );
    assert!(rented.p_ruin >= base.p_ruin);
    // Forward selling 50% of realized harvest at planting projected price cuts annual volatility on a
    // price-risk-dominated farm (Iowa maize/soybean) while remaining arbitrage-free (no buyback squeeze).
    let ia = iowa();
    let ia_base = one(&ia, &["maize", "soybean"], &cfg(640));
    let ia_hedged = one(
        &ia,
        &["maize", "soybean"],
        &QuantConfig {
            forward_share: 0.50,
            ..cfg(640)
        },
    );
    assert!(
        ia_hedged.sd_annual < ia_base.sd_annual,
        "forward hedge should lower sd on price-risk farm: {} vs {}",
        ia_hedged.sd_annual,
        ia_base.sd_annual
    );
}

#[test]
fn live_year0_conditioning_anchors_year1_price_and_soil() {
    let f = real("baragan");
    let mut high_spot = HashMap::new();
    high_spot.insert("wheat".to_string(), 360.0);
    high_spot.insert("maize".to_string(), 290.0);
    let mut low_spot = HashMap::new();
    low_spot.insert("wheat".to_string(), 150.0);
    low_spot.insert("maize".to_string(), 120.0);
    let hi = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            spot_prices: high_spot,
            ..cfg(320)
        },
    );
    let lo = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            spot_prices: low_spot,
            ..cfg(320)
        },
    );
    assert!(
        hi.income.p50[0] > lo.income.p50[0] + 150.0,
        "year 1 p50 should reflect live spot prices: {} vs {}",
        hi.income.p50[0],
        lo.income.p50[0]
    );
    // Initial soil moisture conditioning: wet spring start lifts Year 1 median over dry start
    let wet = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            initial_soil_fill: Some(0.90),
            ..cfg(320)
        },
    );
    let dry = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            initial_soil_fill: Some(0.25),
            ..cfg(320)
        },
    );
    assert!(
        wet.income.p50[0] > dry.income.p50[0] + 20.0,
        "year 1 p50 should reflect initial soil fill: {} vs {}",
        wet.income.p50[0],
        dry.income.p50[0]
    );
}

#[test]
fn credit_metrics_pd_and_dscr_monotone_in_debt_service() {
    let f = real("baragan");
    // Include realistic EU CAP basic payment so typical operating net is positive and DSCR is > 0
    let low = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            subsidy_usd_ha: 260.0,
            debt_service: 100.0,
            cash_reserve: 250.0,
            ..cfg(640)
        },
    );
    let high = one(
        &f,
        &["maize", "wheat"],
        &QuantConfig {
            subsidy_usd_ha: 260.0,
            debt_service: 300.0,
            cash_reserve: 250.0,
            ..cfg(640)
        },
    );
    let cl = low.credit.as_ref().expect("credit metrics");
    let ch = high.credit.as_ref().expect("credit metrics");
    assert!(cl.pd_5y <= cl.pd_10y && cl.pd_10y <= cl.pd_horizon);
    assert!(ch.pd_5y <= ch.pd_10y && ch.pd_10y <= ch.pd_horizon);
    assert!(ch.pd_horizon > cl.pd_horizon, "{ch:?} vs {cl:?}");
    assert!(cl.dscr_p50.unwrap() > 0.0, "{cl:?}");
    assert!(
        ch.dscr_p50.unwrap() < cl.dscr_p50.unwrap(),
        "{ch:?} vs {cl:?}"
    );
    assert!(ch.dscr_p10.unwrap() <= ch.dscr_p50.unwrap());
}

#[test]
fn rapeseed_simulates_cleanly_in_fao56_canopy_and_quant() {
    let f = real("baragan");
    let yr = *f.record_years.last().unwrap();
    let s = crate::season::simulate_season(&f, "rapeseed", yr, &SimOptions::default(), false)
        .expect("fao56 rapeseed");
    assert!(
        s.yield_t_ha > 0.5 && s.yield_t_ha < 7.0,
        "fao56 rapeseed: {}",
        s.yield_t_ha
    );
    let c = crate::canopy::simulate(&f, "rapeseed", yr, &crate::canopy::CanopyOptions::default())
        .expect("canopy rapeseed");
    assert!(
        c.yield_t_ha > 0.5 && c.yield_t_ha < 8.0,
        "canopy rapeseed: {}",
        c.yield_t_ha
    );
    let q = one(&f, &["wheat", "rapeseed", "maize", "sunflower"], &cfg(320));
    assert!(q.mean_annual.is_finite() && q.cvar95 < q.mean_annual);
}

/// 1000 paths x 25 y x 4 rotations (release builds only; see the `report` example for the 10 000-path timing).
#[cfg(not(debug_assertions))]
#[test]
fn timing_one_thousand_paths_four_rotations() {
    let f = iowa();
    let rots = vec![
        rot(&["maize", "soybean"]),
        rot(&["wheat", "sorghum"]),
        rot(&["maize", "soybean", "wheat"]),
        rot(&["sunflower", "pea"]),
    ];
    let c = QuantConfig {
        paths: 1000,
        ..Default::default()
    };
    let t = std::time::Instant::now();
    let r = quant_simulate(&f, &rots, &SimOptions::default(), &c, None).unwrap();
    let dt = t.elapsed();
    assert_eq!(r.len(), 4);
    assert!(dt.as_secs_f64() < 2.0, "took {dt:?}");
}

#[test]
fn year1_starts_from_the_last_market_state_and_forgets_it_with_distance() {
    let f = real("baragan");
    let run = |dev: f64, last_year: i32| {
        let mut m = default_quant_model();
        for id in ["maize", "wheat"] {
            let c = m.crops.get_mut(id).unwrap();
            c.last_dev = Some(dev);
            c.last_year = Some(last_year);
        }
        quant_simulate(
            &f,
            &[rot(&["maize", "wheat"])],
            &SimOptions::default(),
            &cfg(320),
            Some(&m),
        )
        .unwrap()
        .remove(0)
    };
    // cfg starts in 2026: a 2025 observation is the year-0 state
    let (hi, lo) = (run(0.4, 2025), run(-0.4, 2025));
    assert!(
        hi.income.p50[0] > lo.income.p50[0] + 100.0,
        "year 1 should follow the last market state: {} vs {}",
        hi.income.p50[0],
        lo.income.p50[0]
    );
    // an observation decades old has decayed to the stationary law
    let (hi_old, lo_old) = (run(0.4, 1980), run(-0.4, 1980));
    assert!(
        (hi_old.income.p50[0] - lo_old.income.p50[0]).abs()
            < 0.1 * (hi.income.p50[0] - lo.income.p50[0]),
        "an old state must be forgotten: {} vs {}",
        hi_old.income.p50[0],
        lo_old.income.p50[0]
    );
    // the gap between the two runs shrinks year by year (mean reversion)
    let gap = |t: usize| hi.income.p50[t] - lo.income.p50[t];
    assert!(
        gap(15) < 0.5 * gap(0),
        "gap year 1 {} vs year 16 {}",
        gap(0),
        gap(15)
    );
}
