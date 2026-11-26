//! Monte Carlo quant engine (C3 `quantSimulate`, C11 parameters). Method notes and references: `docs/SCIENCE.md`.
//!
//! Every path is one possible future `fromYear..=toYear`:
//! * **weather**: stationary bootstrap (Politis & Romano 1994; geometric blocks, mean 3 years, circular: the year after the last record year is the first) of the
//!   *real* simulated seasons of the pack. Each path draws one CMIP6 model (the pack's `perModel` trajectories, else a
//!   ΔT/ΔP pair drawn from the ensemble p10/p50/p90 with a warm-dry correlation) and follows its trajectory, its monthly
//!   shape and the SSP CO2 pathway to the horizon;
//! * **crop prices**: per-crop Ornstein-Uhlenbeck log-price (exact discretisation) toward a drifting long-run mean,
//!   shocks from a Student-t copula (nu = 5, Demarta & McNeil 2005) on a PSD-repaired C11 correlation matrix, plus a
//!   correlation with the regional yield shock (negative = natural hedge);
//!   When the model carries bootstrap replicates of the calibration (`crops.<c>.draws`), each path draws one replicate
//!   of `(vol, reversion)` for every crop (`QuantConfig::param_uncertainty`; `docs/SCIENCE.md` §2.10);
//! * **input costs**: geometric Brownian motion with drift plus a compound-Poisson jump process (fertiliser / energy
//!   spikes) whose effect persists and decays;
//! * **metrics**: income fan, P(bad year), VaR / CVaR 95 (annual and cumulative), probability of ruin with reserve, debt
//!   service and living costs, drawdown, margin year, and Monte-Carlo standard errors (batch means);
//! * **common random numbers**: path `i` is seeded from `(seed, i)` independently of the number of paths and of the
//!   rotations, and all rotations are evaluated on the *same* worlds, so differences between rotations are never noise.
//!
//! Engine v2 additions (all documented in `docs/SCIENCE.md`, "Quant engine v2"):
//! * **baseline-consistent climate** (`climate.rs`): CMIP6 deltas are relative to 1995-2014, so a replayed record year
//!   `h` in target year `t` gets `Δ(t) - Δ(h)` (detrended record, no double counting); single-anchor packs are
//!   pattern-scaled with the AR6 global warming of the SSP; GCMs are drawn with AR6 TCR likelihood weights;
//! * **soil-water memory**: every field carries its ending soil-water fill into the next season of the path. Each
//!   unique season is simulated exactly at 5 starting-fill knots and interpolated in between (exact daily physics at
//!   the knots, linear in the starting fill);
//! * **farm ledger** (`ledger.rs`): optional cultivar/agronomy trend, decoupled subsidy, yield or revenue insurance
//!   (rolling 5-year APH, harvest-price option, premium = fair premium x load x farmer share) and an operating credit
//!   line with interest;
//! * **risk outputs**: interquartile fan, per-GCM risk and the worst-model CVaR (robust bound), and an exact Shapley
//!   attribution of the bad-year tail to trend, weather, prices, input costs and insurance.
//!
//! Scenario probabilities, not forecasts.

#![allow(clippy::needless_range_loop)] // fixed-size matrix algebra reads clearer with indices

use crate::climate::{quantile_sample, ModelTrajectory, MonthlyShift};
use crate::co2;
use crate::crops::{season_crop, CROP_IDS};
use crate::rotation::{
    phase_carry, start_fill_base, start_fill_from_base, START_FILL_MAX, START_FILL_MIN,
};
use crate::season::{simulate_season_ctx, CarryOverContext};
use crate::{
    par_map, round1, round2, round3, EngineError, PreparedFarm, ResolvedRotation, Result,
    RotationStep, ScenarioPoint, SimOptions,
};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

mod climate;
mod ledger;
mod policy;
pub mod rqmc;
pub(crate) mod stats;

mod config;
mod copula;
mod evaluate;
#[cfg(test)]
mod golden;
mod model;
mod result;
mod seasons;
#[cfg(test)]
mod tests;
mod weather;
mod worlds;

use self::{copula::*, evaluate::*, seasons::*, weather::*, worlds::*};

pub use climate::{gsat, local_delta, model_tcr, tcr_weight};
pub use config::{GcmWeighting, InsuranceType, QuantConfig, RngMode, Ssp};
pub use copula::nearest_psd_corr;
pub use evaluate::ENGINE_ID;
pub use ledger::{InsuranceStats, RiskAttribution, RiskChannel};
pub use model::{
    default_quant_model, CropQuantParam, InputCostParam, ParamDraws, QuantModel, QUANT_PARAMS_JSON,
};
pub use policy::{AdaptationPlan, PolicyResult};
pub use result::{
    CreditMetrics, IncomeFan, IncomeIqr, MarginYearQuantiles, McStdErr, ModelRisk, QuantResult,
    RobustBounds, SensitivityRow,
};

const N_CROPS: usize = CROP_IDS.len();
/// Index of maize in `CROP_IDS` (the price that input costs co-move with).
const MAIZE: usize = 0;
/// Upper bound of `paths` (memory: ~0.5 kB per path-year of worlds and seasons).
pub const MAX_PATHS: usize = 50_000;
/// Upper bound of the simulated horizon, years (`toYear - fromYear + 1`).
pub const MAX_YEARS: i32 = 60;
/// Work budget of one call: paths x years x rotation steps (x 4 when `sensitivity` re-runs the Monte Carlo three
/// more times); a `crop_margin_scenarios` call counts one step per candidate crop. The full-size request
/// 50 000 paths x 60 years x 32 steps fits; anything larger is a typed error, not an out-of-memory kill.
pub const MAX_WORK: u64 = 50_000 * 60 * 32;

/// The simulated calendar years `from..=to` of `cfg`, rejecting reversed and over-long horizons.
fn horizon(cfg: &QuantConfig) -> Result<Vec<i32>> {
    let span = i64::from(cfg.to_year) - i64::from(cfg.from_year) + 1;
    if span < 1 {
        return Err(EngineError::Data(format!(
            "toYear {} is before fromYear {}",
            cfg.to_year, cfg.from_year
        )));
    }
    if span > i64::from(MAX_YEARS) {
        return Err(EngineError::HorizonTooLong {
            years: span,
            max: MAX_YEARS,
        });
    }
    Ok((cfg.from_year..=cfg.to_year).collect())
}

/// Rejects a call whose paths x years x `steps` (x 4 under `sensitivity`) exceeds [`MAX_WORK`].
fn check_work(cfg: &QuantConfig, n_years: usize, steps: usize) -> Result<()> {
    let runs: u64 = if cfg.sensitivity { 4 } else { 1 };
    let work = (cfg.paths.clamp(10, MAX_PATHS) as u64)
        .saturating_mul(n_years as u64)
        .saturating_mul(steps as u64)
        .saturating_mul(runs);
    if work > MAX_WORK {
        return Err(EngineError::WorkBudgetExceeded {
            work,
            max: MAX_WORK,
        });
    }
    Ok(())
}

/// Runs the Monte Carlo for one or more rotations on shared worlds (reproducible for a fixed `seed`).
pub fn quant_simulate(
    farm: &PreparedFarm,
    rotations: &[Vec<RotationStep>],
    opts: &SimOptions,
    cfg: &QuantConfig,
    model: Option<&QuantModel>,
) -> Result<Vec<QuantResult>> {
    let years = horizon(cfg)?;
    let resolved: Vec<ResolvedRotation> = rotations
        .iter()
        .map(|r| ResolvedRotation::new(r))
        .collect::<Result<_>>()?;
    let default = default_quant_model();
    let model = model.unwrap_or(&default);
    check_work(
        cfg,
        years.len(),
        resolved.iter().map(|r| r.steps.len()).sum(),
    )?;

    let mut results = run_once(farm, &resolved, opts, cfg, model, &years);
    if cfg.sensitivity {
        // the stress runs only need point estimates: no standard-error re-runs
        let cfg = &QuantConfig {
            mc_se_rerandomise: false,
            ..cfg.clone()
        };
        // tornado: same seeds, one assumption stressed at a time
        let mut vol_model = model.clone();
        vol_model.scale_price_vol(1.5);
        let warm_opts = SimOptions {
            d_t: opts.d_t + 0.5,
            ..opts.clone()
        };
        let mut jump_model = model.clone();
        jump_model.inputs.jump_size = (jump_model.inputs.jump_size * 2.0).min(1.5);
        let runs = [
            ("priceVol", "Price volatility x1.5", opts, &vol_model),
            ("warming", "Warming +0.5 °C", &warm_opts, model),
            ("costJumps", "Input cost jumps x2", opts, &jump_model),
        ];
        let mut rows: Vec<Vec<SensitivityRow>> = vec![Vec::new(); results.len()];
        for (factor, label, o, m) in runs {
            let alt = run_once(farm, &resolved, o, cfg, m, &years);
            for (i, a) in alt.iter().enumerate() {
                rows[i].push(SensitivityRow {
                    factor: factor.to_string(),
                    label: label.to_string(),
                    delta_mean_annual: round1(a.mean_annual - results[i].mean_annual),
                    delta_cvar95: round1(a.cvar95 - results[i].cvar95),
                    delta_p_ruin: round3(a.p_ruin - results[i].p_ruin),
                });
            }
        }
        for (r, s) in results.iter_mut().zip(rows) {
            r.sensitivity = Some(s);
        }
    }
    Ok(results)
}

/// Jointly correlated RQMC annual net-margin scenario matrix (`n_scenarios x n_crops`) shared across all crops
/// for exact convex Mean–CVaR acreage portfolio optimization (`portfolio.rs`).
pub(crate) struct CropMarginScenarios {
    pub crops: Vec<String>,
    /// Row-major `n_scenarios * n_crops`: `margins[s * n_crops + c]` = annual net ($/ha) of crop `c` in scenario `s`.
    pub margins: Vec<f64>,
    /// Normalized probability weights (`len == n_scenarios`, sum == 1.0).
    pub weights: Vec<f64>,
    pub n_scenarios: usize,
}

/// Evaluates every candidate crop in `pool` on the exact same shared RQMC stochastic worlds (climate, weather
/// bootstrap, Student-t prices, fertilizer jumps, land rent, forward hedge, insurance) assuming each parcel sits
/// in a diversified rotation (`rotation_factor = 1.0`, no monoculture penalty), returning the joint scenario matrix.
pub(crate) fn crop_margin_scenarios(
    farm: &PreparedFarm,
    pool: &[String],
    opts: &SimOptions,
    cfg: &QuantConfig,
    model: Option<&QuantModel>,
) -> Result<CropMarginScenarios> {
    let mut crops = Vec::new();
    for raw in pool {
        let id = crate::crops::canonical_id(raw)?;
        if !crops.iter().any(|c: &String| c == id) {
            crops.push(id.to_string());
        }
    }
    if crops.is_empty() {
        return Err(EngineError::EmptyRotation);
    }
    let default = default_quant_model();
    let model = model.unwrap_or(&default);
    let years = horizon(cfg)?;
    check_work(cfg, years.len(), crops.len())?;
    let sc = resolve_scenario(farm, opts, cfg);
    let worlds = build_worlds(farm, opts, cfg, model, &sc, &years);
    let ki = key_index(&worlds);
    let pw = path_weights(&sc, &worlds);
    let n_paths = worlds.len();
    let ny = years.len();
    let n_scenarios = n_paths * ny;
    let n_crops = crops.len();

    // Neutral rotated-parcel season simulator per crop (no artificial monoculture penalty)
    let per_crop_nets: Vec<Vec<f64>> = crops
        .iter()
        .map(|cid| {
            let scrop = season_crop(cid).expect("canonical crop");
            let carry = crate::rotation::PhaseCarry {
                rotation_factor: 1.0,
                cost_delta_usd_ha: 0.0,
                water_delta_fill: 0.0,
            };
            let sp = season_paths(
                farm,
                &[scrop],
                &[carry],
                opts,
                cfg,
                &sc,
                &years,
                &worlds,
                &ki,
            );
            let cidx = [crop_index(scrop.id)];
            let yv = [yield_var_of(farm, cfg, scrop.id)];
            let lc = ledger_cfg(cfg, &cidx, &yv, false, &pw);
            ledger::build_ledger(&lc, &sp, &worlds).nets
        })
        .collect();

    let mut margins = vec![0.0; n_scenarios * n_crops];
    for (c, nets) in per_crop_nets.iter().enumerate() {
        for (s, &val) in nets.iter().enumerate() {
            margins[s * n_crops + c] = val;
        }
    }
    let mut weights = Vec::with_capacity(n_scenarios);
    let sw: f64 = pw.iter().sum::<f64>().max(1e-12) * ny as f64;
    for &w in &pw {
        for _ in 0..ny {
            weights.push(w / sw);
        }
    }
    Ok(CropMarginScenarios {
        crops,
        margins,
        weights,
        n_scenarios,
    })
}
