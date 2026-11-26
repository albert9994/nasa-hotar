//! Evaluation of a rotation on shared worlds: ledger nets, ruin / drawdown / credit metrics, Monte-Carlo errors.

use super::*;

// ---- evaluation ----

pub(super) fn percentile_sorted(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub(super) fn crop_index(id: &str) -> usize {
    CROP_IDS.iter().position(|c| *c == id).unwrap_or(0)
}

/// 5 % VaR and CVaR of a (mutable, to be sorted) sample.
pub(super) fn var_cvar(v: &mut [f64]) -> (f64, f64) {
    v.sort_unstable_by(f64::total_cmp);
    let var = percentile_sorted(v, 0.05);
    let cut = v.partition_point(|&x| x <= var);
    let tail = &v[..cut.max(1).min(v.len())];
    (var, tail.iter().sum::<f64>() / tail.len().max(1) as f64)
}

/// Net income per path-year, flattened `[path][year]`, for one rotation.
pub(super) struct PathNets {
    pub(super) nets: Vec<f64>,
    pub(super) n_years: usize,
    /// Weight of every path (mean 1): `W_model x N / n_model` under stratified model allocation, else 1.
    pub(super) w: Vec<f64>,
}

impl PathNets {
    /// Weight of every path-year, flattened like `nets`.
    pub(super) fn year_weights(&self, lo: usize, hi: usize) -> Vec<f64> {
        self.w[lo..hi]
            .iter()
            .flat_map(|&w| std::iter::repeat_n(w, self.n_years))
            .collect()
    }
}

/// Path weights of stratified model allocation: `W_g x N / n_g` (mean 1; all 1 without per-model data).
pub(super) fn path_weights(sc: &Scenario, worlds: &[Vec<WorldYear>]) -> Vec<f64> {
    let n = worlds.len();
    let g = sc.models.len();
    if g == 0 || n == 0 {
        return vec![1.0; n];
    }
    let mut count = vec![0usize; g];
    for w in worlds {
        count[usize::from(w[0].model).min(g - 1)] += 1;
    }
    worlds
        .iter()
        .map(|w| {
            let m = usize::from(w[0].model).min(g - 1);
            sc.model_weight[m] * n as f64 / count[m].max(1) as f64
        })
        .collect()
}

/// Weighted headline statistics of the paths `lo..hi`: (mean annual, VaR95, CVaR95, P(ruin)).
pub(super) fn headline(
    pn: &PathNets,
    ruined: &[bool],
    lo: usize,
    hi: usize,
) -> (f64, f64, f64, f64) {
    let ny = pn.n_years;
    let v = &pn.nets[lo * ny..hi * ny];
    let w = pn.year_weights(lo, hi);
    let mean = stats::wmean(v, &w);
    let (var, cvar) = stats::wvar_cvar(v, &w, 0.05);
    let pw = &pn.w[lo..hi];
    let sw: f64 = pw.iter().sum::<f64>().max(1e-12);
    let pr = ruined[lo..hi]
        .iter()
        .zip(pw)
        .filter(|(r, _)| **r)
        .map(|(_, w)| w)
        .sum::<f64>()
        / sw;
    (mean, var, cvar, pr)
}

pub(super) fn std_err(vals: &[f64]) -> f64 {
    let b = vals.len() as f64;
    if vals.len() < 2 {
        return 0.0;
    }
    let m = vals.iter().sum::<f64>() / b;
    let var = vals.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (b - 1.0);
    (var / b).sqrt()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_rotation(
    rot: &ResolvedRotation,
    opts: &SimOptions,
    cfg: &QuantConfig,
    sc: &Scenario,
    inflation: f64,
    years: &[i32],
    worlds: &[Vec<WorldYear>],
    pn: &PathNets,
) -> QuantResult {
    let n_paths = worlds.len();
    let ny = years.len();
    let outflow = cfg.debt_service + cfg.living_cost;

    // per path: wealth path (reserve + net - debt - living), drawdown, ruin, margin year
    let mut annual: Vec<Vec<f64>> = vec![Vec::with_capacity(n_paths); ny];
    let mut cum_cols: Vec<Vec<f64>> = vec![Vec::with_capacity(n_paths); ny];
    let mut horizon_cum = Vec::with_capacity(n_paths);
    let mut dd_abs = Vec::with_capacity(n_paths);
    let mut dd_pct = Vec::with_capacity(n_paths);
    let mut ruined = vec![false; n_paths];
    let mut ruin_first = vec![usize::MAX; n_paths];
    let mut margin_years: Vec<Option<i32>> = Vec::with_capacity(n_paths);

    let credit = cfg.credit_limit.max(0.0);
    // the ledger is in today's money: charge the real rate on the drawn line
    let real_rate = if cfg.real {
        (cfg.credit_rate - inflation).max(0.0)
    } else {
        cfg.credit_rate.max(0.0)
    };
    for p in 0..n_paths {
        let row = &pn.nets[p * ny..(p + 1) * ny];
        let (mut cash, mut peak) = (cfg.cash_reserve, cfg.cash_reserve);
        let (mut max_dd, mut max_dd_pct, mut cum) = (0.0_f64, 0.0_f64, 0.0_f64);
        let mut bad = Vec::with_capacity(ny);
        let mut crossed = None;
        for (t, &net) in row.iter().enumerate() {
            annual[t].push(net);
            cum += net;
            cum_cols[t].push(cum);
            if credit > 0.0 && cash < 0.0 {
                cash += cash * real_rate; // interest on the overdraft carried into the year
            }
            cash += net - outflow;
            peak = peak.max(cash);
            let dd = peak - cash;
            max_dd = max_dd.max(dd);
            if peak > 1e-9 {
                max_dd_pct = max_dd_pct.max(dd / peak);
            }
            if cash < -credit && !ruined[p] {
                ruined[p] = true;
                ruin_first[p] = t;
            }
            bad.push(net < opts.fail_net);
            if crossed.is_none() && t >= 4 {
                let fails = bad[t - 4..=t].iter().filter(|&&b| b).count();
                if fails as f64 / 5.0 > opts.fail_share {
                    crossed = Some(years[t]);
                }
            }
        }
        horizon_cum.push(cum);
        dd_abs.push(max_dd);
        dd_pct.push(max_dd_pct.min(1.0));
        margin_years.push(crossed);
    }

    let pw = &pn.w;
    let sw: f64 = pw.iter().sum::<f64>().max(1e-12);
    let (mut p10, mut p50, mut p90, mut p_bad) = (vec![], vec![], vec![], vec![]);
    let (mut p25, mut p75) = (vec![], vec![]);
    for col in &annual {
        p_bad.push(round3(stats::wshare(col, pw, |v| v < opts.fail_net)));
        let q = stats::wquantiles(col, pw, &[0.10, 0.25, 0.50, 0.75, 0.90]);
        p10.push(round1(q[0]));
        p25.push(round1(q[1]));
        p50.push(round1(q[2]));
        p75.push(round1(q[3]));
        p90.push(round1(q[4]));
    }
    let (by_model, robust) = model_risk(sc, worlds, pn, &ruined);
    let (mut c10, mut c50, mut c90) = (vec![], vec![], vec![]);
    for col in &cum_cols {
        let q = stats::wquantiles(col, pw, &[0.10, 0.50, 0.90]);
        c10.push(round1(q[0]));
        c50.push(round1(q[1]));
        c90.push(round1(q[2]));
    }
    let ruin_by_year: Vec<f64> = (0..ny)
        .map(|t| {
            round3(
                ruin_first
                    .iter()
                    .zip(pw)
                    .filter(|(f, _)| **f <= t)
                    .map(|(_, w)| w)
                    .sum::<f64>()
                    / sw,
            )
        })
        .collect();

    let (mean, var95, cvar95, p_ruin) = headline(pn, &ruined, 0, n_paths);
    let yw = pn.year_weights(0, n_paths);
    let (var99, cvar99) = stats::wvar_cvar(&pn.nets, &yw, 0.01);
    let sd = stats::wsd(&pn.nets, &yw);
    let (var_cum, cvar_cum) = stats::wvar_cvar(&horizon_cum, pw, 0.05);

    // Lender / agri-bank credit stress metrics (PD term structure + DSCR quantiles when debt service > 0)
    let pd_at = |yr_idx: usize| -> f64 {
        if ruin_by_year.is_empty() {
            0.0
        } else {
            ruin_by_year[yr_idx.min(ruin_by_year.len() - 1)]
        }
    };
    let (dscr_p10, dscr_p50) = if cfg.debt_service > 1e-6 {
        let dscrs: Vec<f64> = pn
            .nets
            .iter()
            .map(|&net| (net - cfg.living_cost) / cfg.debt_service)
            .collect();
        let q = stats::wquantiles(&dscrs, &yw, &[0.10, 0.50]);
        (Some(round2(q[0])), Some(round2(q[1])))
    } else {
        (None, None)
    };
    let credit = Some(CreditMetrics {
        pd_5y: pd_at(4),
        pd_10y: pd_at(9),
        pd_horizon: round3(p_ruin),
        dscr_p10,
        dscr_p50,
    });

    // Monte-Carlo standard errors:
    // Under RQMC, align batch boundaries to complete independent Owen-scrambled replicates (`G * BLOCK_SIZE` paths)
    // whenever >= 4 replicates exist, using every complete replicate for an unbiased RQMC SE (Owen 1997 / L'Ecuyer 2018).
    // With fewer, `run_once` replaces these by the SE of independent re-randomisations (`rerandomised_se`); the batch
    // means below then only serve `mc_se_rerandomise = false` and the PRNG mode (i.i.d. paths: valid batch means).
    let g_strata = sc.models.len().max(1);
    let rep_stride = g_strata * rqmc::BLOCK_SIZE;
    let n_reps = complete_replicates(sc, n_paths);
    let (n_batches, usable_paths) = if cfg.rng_mode != RngMode::Prng && n_reps >= MIN_REPLICATES {
        (n_reps, n_reps * rep_stride)
    } else {
        (20.min(n_paths / 5).max(2), n_paths)
    };
    let se_scale = (usable_paths as f64 / n_paths.max(1) as f64).sqrt();
    let mut parts: [Vec<f64>; 4] = [vec![], vec![], vec![], vec![]];
    for b in 0..n_batches {
        let (lo, hi) = (
            b * usable_paths / n_batches,
            (b + 1) * usable_paths / n_batches,
        );
        let h = headline(pn, &ruined, lo, hi);
        parts[0].push(h.0);
        parts[1].push(h.1);
        parts[2].push(h.2);
        parts[3].push(h.3);
    }

    // margin year: paths that never cross count as "after the horizon"
    let my_vals: Vec<f64> = margin_years
        .iter()
        .map(|y| y.map_or(f64::INFINITY, f64::from))
        .collect();
    let my_q = |q: f64| -> Option<i32> {
        let v = stats::wquantile(&my_vals, pw, q);
        v.is_finite().then_some(v as i32)
    };
    let end_dt: Vec<f64> = worlds.iter().map(|w| w[ny - 1].d_t).collect();
    let end_co2: Vec<f64> = worlds.iter().map(|w| w[ny - 1].co2).collect();
    let mean_dt_end = stats::wmean(&end_dt, pw);
    let mean_co2_end = stats::wmean(&end_co2, pw);
    let dd_abs_p50 = stats::wquantile(&dd_abs, pw, 0.5);
    let dd_pct_p50 = stats::wquantile(&dd_pct, pw, 0.5);

    QuantResult {
        rotation: rot.steps.clone(),
        years: years.to_vec(),
        income: IncomeFan { p10, p50, p90 },
        p_bad_year: p_bad,
        var95: round1(var95),
        cvar95: round1(cvar95),
        p_ruin: round3(p_ruin),
        max_drawdown_p50: round1(dd_abs_p50),
        margin_year: MarginYearQuantiles {
            p10: my_q(0.10),
            p50: my_q(0.50),
            p90: my_q(0.90),
        },
        mean_annual: round1(mean),
        sd_annual: round1(sd),
        risk_adjusted: round2(mean / sd.max(1e-9)),
        cumulative: IncomeFan {
            p10: c10,
            p50: c50,
            p90: c90,
        },
        var95_cum: round1(var_cum),
        cvar95_cum: round1(cvar_cum),
        max_drawdown_pct_p50: round3(dd_pct_p50),
        p_ruin_by_year: ruin_by_year,
        mc_se: McStdErr {
            mean_annual: round2(std_err(&parts[0]) * se_scale),
            var95: round2(std_err(&parts[1]) * se_scale),
            cvar95: round2(std_err(&parts[2]) * se_scale),
            p_ruin: round3(std_err(&parts[3]) * se_scale),
        },
        mean_dt_end: round2(mean_dt_end),
        mean_co2_end: round1(mean_co2_end),
        sensitivity: None,
        income_iqr: Some(IncomeIqr { p25, p75 }),
        by_model,
        robust,
        risk_attribution: None,
        insurance: None,
        adaptation: None,
        var99: round1(var99),
        cvar99: round1(cvar99),
        credit,
        engine: ENGINE_ID.to_string(),
    }
}

/// Engine id reported in `QuantResult::engine`.
pub const ENGINE_ID: &str = "hotar-quant-4";

/// Per-GCM risk (each model's own paths, unweighted) and the robust (worst-model) bound. Models with fewer than 30
/// paths are listed but not ranked.
pub(super) fn model_risk(
    sc: &Scenario,
    worlds: &[Vec<WorldYear>],
    pn: &PathNets,
    ruined: &[bool],
) -> (Option<Vec<ModelRisk>>, Option<RobustBounds>) {
    if sc.models.is_empty() || worlds.is_empty() {
        return (None, None);
    }
    let ny = pn.n_years;
    let mut rows = Vec::with_capacity(sc.models.len());
    for (m, traj) in sc.models.iter().enumerate() {
        let paths: Vec<usize> = (0..worlds.len())
            .filter(|&p| usize::from(worlds[p][0].model) == m)
            .collect();
        let mut v: Vec<f64> = paths
            .iter()
            .flat_map(|&p| pn.nets[p * ny..(p + 1) * ny].iter().copied())
            .collect();
        let n = paths.len();
        let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
        let (_, cvar) = if v.is_empty() {
            (0.0, 0.0)
        } else {
            var_cvar(&mut v)
        };
        let pr = paths.iter().filter(|&&p| ruined[p]).count() as f64 / n.max(1) as f64;
        let dt = paths.iter().map(|&p| worlds[p][ny - 1].d_t).sum::<f64>() / n.max(1) as f64;
        rows.push(ModelRisk {
            model: traj.name.clone(),
            weight: round3(sc.model_weight[m]),
            paths: n,
            mean_annual: round1(mean),
            cvar95: round1(cvar),
            p_ruin: round3(pr),
            mean_dt_end: round2(dt),
        });
    }
    let ranked: Vec<&ModelRisk> = rows.iter().filter(|r| r.paths >= 30).collect();
    let robust = (ranked.len() >= 2).then(|| {
        let worst = ranked
            .iter()
            .min_by(|a, b| a.cvar95.total_cmp(&b.cvar95))
            .unwrap();
        let best = ranked
            .iter()
            .max_by(|a, b| a.cvar95.total_cmp(&b.cvar95))
            .unwrap();
        let (_, ens) = stats::wvar_cvar(&pn.nets, &pn.year_weights(0, worlds.len()), 0.05);
        RobustBounds {
            worst_model: worst.model.clone(),
            worst_cvar95: worst.cvar95,
            best_model: best.model.clone(),
            best_cvar95: best.cvar95,
            ambiguity: round1((worst.cvar95 - ens).min(0.0)),
        }
    });
    (Some(rows), robust)
}

/// Calibration factor of the simulated yield anomalies of crop `id` (`meta.yieldVar`, 1 when off or unknown).
pub(super) fn yield_var_of(farm: &PreparedFarm, cfg: &QuantConfig, id: &str) -> f64 {
    if cfg.variance_calibration {
        farm.meta.yield_var.get(id).copied().unwrap_or(1.0)
    } else {
        1.0
    }
}

/// The ledger's view of `cfg` for the rotation / crop with the given crop indices and yield calibration.
pub(super) fn ledger_cfg<'a>(
    cfg: &QuantConfig,
    crop_idx: &'a [usize],
    yield_var: &'a [f64],
    attribution: bool,
    path_w: &'a [f64],
) -> ledger::LedgerCfg<'a> {
    ledger::LedgerCfg {
        crop_idx,
        yield_var,
        tech_trend_yr: cfg.tech_trend_yr,
        subsidy_usd_ha: cfg.subsidy_usd_ha,
        land_rent_usd_ha: cfg.land_rent_usd_ha,
        forward_share: cfg.forward_share,
        coverage: cfg.insurance_coverage,
        revenue: cfg.insurance_type != InsuranceType::Yield,
        load: cfg.insurance_load,
        state_share: cfg.insurance_subsidy,
        attribution,
        path_w,
    }
}

/// Complete Owen-scrambled replicates (`n_models x BLOCK_SIZE` paths each) that fit in `n_paths`; the replicate
/// standard error needs at least `MIN_REPLICATES` of them.
pub(super) fn complete_replicates(sc: &Scenario, n_paths: usize) -> usize {
    n_paths / (sc.models.len().max(1) * rqmc::BLOCK_SIZE)
}

/// Fewest complete replicates for the replicate (batch = one independent net) standard error.
pub(super) const MIN_REPLICATES: usize = 4;
/// Independent re-randomisations behind the standard error of a run with too few complete replicates.
const SE_RERUNS: usize = 8;
/// Salt of the seeds of those re-randomisations (distinct streams from the run itself).
const SE_SEED_SALT: u64 = 0x5E5E_0000_0000_0000;

/// Standard errors of the headline statistics from [`SE_RERUNS`] independent re-randomisations of the whole run
/// (seed' = mix(seed, r), `paths / 8` paths each, same rotations, options and model), for runs whose single net is
/// too small to contain `MIN_REPLICATES` independent replicates: the batch means of one net are not independent
/// (they share the scramble), so they understate the error. The mean of the 8 estimates is an estimator with the
/// run's own path count, hence `se = sd / sqrt(8)`.
fn rerandomised_se(
    farm: &PreparedFarm,
    resolved: &[ResolvedRotation],
    opts: &SimOptions,
    cfg: &QuantConfig,
    model: &QuantModel,
    years: &[i32],
) -> Vec<McStdErr> {
    let n = cfg.paths.clamp(10, MAX_PATHS);
    let per = n.div_ceil(SE_RERUNS).max(10);
    let mut cols: Vec<[Vec<f64>; 4]> = vec![Default::default(); resolved.len()];
    for r in 0..SE_RERUNS {
        let sub = QuantConfig {
            paths: per,
            seed: mix(cfg.seed, SE_SEED_SALT + r as u64),
            sensitivity: false,
            adapt: false,
            attribution: false,
            mc_se_rerandomise: false,
            ..cfg.clone()
        };
        for (col, res) in cols
            .iter_mut()
            .zip(run_once(farm, resolved, opts, &sub, model, years))
        {
            col[0].push(res.mean_annual);
            col[1].push(res.var95);
            col[2].push(res.cvar95);
            col[3].push(res.p_ruin);
        }
    }
    cols.iter()
        .map(|c| McStdErr {
            mean_annual: round2(std_err(&c[0])),
            var95: round2(std_err(&c[1])),
            cvar95: round2(std_err(&c[2])),
            p_ruin: round3(std_err(&c[3])),
        })
        .collect()
}

pub(super) fn run_once(
    farm: &PreparedFarm,
    resolved: &[ResolvedRotation],
    opts: &SimOptions,
    cfg: &QuantConfig,
    model: &QuantModel,
    years: &[i32],
) -> Vec<QuantResult> {
    let sc = resolve_scenario(farm, opts, cfg);
    let worlds = build_worlds(farm, opts, cfg, model, &sc, years);
    let ki = key_index(&worlds);
    let pw = path_weights(&sc, &worlds);
    let mut all_nets: Vec<Vec<f64>> = Vec::with_capacity(resolved.len());
    let mut all_trans: Vec<policy::TransitionState> = Vec::with_capacity(resolved.len());
    let mut results: Vec<QuantResult> = resolved
        .iter()
        .map(|rot| {
            let seasons = rotation_seasons(farm, rot, opts, cfg, &sc, years, &worlds, &ki);
            let crop_idx: Vec<usize> = rot.crops.iter().map(|c| crop_index(c.id)).collect();
            let yield_var: Vec<f64> = rot
                .crops
                .iter()
                .map(|c| yield_var_of(farm, cfg, c.id))
                .collect();
            let lc = ledger_cfg(cfg, &crop_idx, &yield_var, cfg.attribution, &pw);
            let lg = ledger::build_ledger(&lc, &seasons, &worlds);
            let pn = PathNets {
                nets: lg.nets,
                n_years: years.len(),
                w: pw.clone(),
            };
            let mut r =
                evaluate_rotation(rot, opts, cfg, &sc, model.inputs.drift, years, &worlds, &pn);
            r.insurance = lg.insurance;
            r.risk_attribution = lg.attribution;
            all_nets.push(pn.nets);
            all_trans.push(policy::TransitionState {
                end_fill: seasons.end_fills,
                gross_rev: lg.gross_rev,
                aph_ratio: lg.aph_ratio,
            });
            r
        })
        .collect();
    if cfg.rng_mode == RngMode::Rqmc
        && cfg.mc_se_rerandomise
        && complete_replicates(&sc, worlds.len()) < MIN_REPLICATES
    {
        let se = rerandomised_se(farm, resolved, opts, cfg, model, years);
        for (r, s) in results.iter_mut().zip(se) {
            r.mc_se = s;
        }
    }
    if cfg.adapt && all_nets.len() >= 2 {
        let real_rate = if cfg.real {
            (cfg.credit_rate - model.inputs.drift).max(0.0)
        } else {
            cfg.credit_rate.max(0.0)
        };
        let pc = policy::PolicyCfg {
            risk_aversion: cfg.risk_aversion,
            switch_cost: cfg.switch_cost.max(0.0),
            cash_reserve: cfg.cash_reserve,
            outflow: cfg.debt_service + cfg.living_cost,
            credit: cfg.credit_limit.max(0.0),
            real_rate,
            fail_net: opts.fail_net,
            discount_rate: cfg.discount_rate,
        };
        results[0].adaptation = policy::plan(&all_nets, &pw, years, &pc, Some(&all_trans));
    }
    results
}
