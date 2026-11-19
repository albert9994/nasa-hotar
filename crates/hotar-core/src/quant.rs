//! Monte Carlo quant engine (C3 `quantSimulate`, C11 parameters). Method notes and references: `docs/SCIENCE.md`.
//!
//! Every path is one possible future `fromYear..=toYear`:
//! * **weather**: stationary bootstrap (Politis & Romano 1994; geometric blocks, mean 3 years, no wrap-around) of the
//!   *real* simulated seasons of the pack. Each path draws one CMIP6 model (the pack's `perModel` trajectories, else a
//!   ΔT/ΔP pair drawn from the ensemble p10/p50/p90 with a warm-dry correlation) and follows its trajectory, its monthly
//!   shape and the SSP CO2 pathway to the horizon;
//! * **crop prices**: per-crop Ornstein-Uhlenbeck log-price (exact discretisation) toward a drifting long-run mean,
//!   shocks from a Student-t copula (nu = 5, Demarta & McNeil 2005) on a PSD-repaired C11 correlation matrix, plus a
//!   correlation with the regional yield shock (negative = natural hedge);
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

pub use climate::{gsat, local_delta, model_tcr, tcr_weight};
pub use ledger::{InsuranceStats, RiskAttribution, RiskChannel};
pub use policy::{AdaptationPlan, PolicyResult};

const N_CROPS: usize = CROP_IDS.len();
/// Index of maize in `CROP_IDS` (the price that input costs co-move with).
const MAIZE: usize = 0;
/// Upper bound of `paths` (memory: ~0.5 kB per path-year of worlds and seasons).
pub const MAX_PATHS: usize = 50_000;

// ---- C11 model parameters ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CropQuantParam {
    pub price_mean: f64,
    #[serde(default = "d_vol")]
    pub vol: f64,
    #[serde(default = "d_rev")]
    pub reversion: f64,
    #[serde(default = "d_ycorr")]
    pub yield_corr: f64,
}
fn d_vol() -> f64 {
    0.25
}
fn d_rev() -> f64 {
    0.50
}
fn d_ycorr() -> f64 {
    -0.30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputCostParam {
    /// Annual nominal drift of input costs *and* of the long-run mean crop prices (shared inflation).
    #[serde(default = "d_drift")]
    pub drift: f64,
    /// Annual volatility of the input-cost index (GBM part).
    #[serde(default = "d_cvol")]
    pub vol: f64,
    /// Extra real drift of costs over prices (cost-price squeeze), per year.
    #[serde(default)]
    pub real_drift: f64,
    #[serde(default = "d_jprob")]
    pub jump_prob: f64,
    #[serde(default = "d_jsize")]
    pub jump_size: f64,
    /// Share of an input-cost jump that persists to the next year (the rest decays).
    #[serde(default = "d_jpersist")]
    pub jump_persistence: f64,
    /// Mean reversion κ of the log input-cost index, per year (φ = e^-κ; 0 = random walk as in v1/v2).
    #[serde(default = "d_cost_rev")]
    pub reversion: f64,
    /// Correlation of the input-cost shock with the maize price shock (fertiliser and grain spike together:
    /// 0.69 measured on the Pink Sheet 1990-2025). 0 = independent (v1).
    #[serde(default)]
    pub price_corr: f64,
}
fn d_drift() -> f64 {
    0.03
}
fn d_cvol() -> f64 {
    0.06
}
fn d_jprob() -> f64 {
    0.05
}
fn d_jsize() -> f64 {
    0.40
}
fn d_jpersist() -> f64 {
    0.80
}
fn d_cost_rev() -> f64 {
    // AR(1) φ = 0.691 of the real input-cost index, Pink Sheet 1990-2025
    0.37
}
impl Default for InputCostParam {
    fn default() -> Self {
        Self {
            drift: d_drift(),
            vol: d_cvol(),
            real_drift: 0.0,
            jump_prob: d_jprob(),
            jump_size: d_jsize(),
            jump_persistence: d_jpersist(),
            reversion: d_cost_rev(),
            price_corr: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuantModel {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub crops: BTreeMap<String, CropQuantParam>,
    /// Pairwise price correlations keyed `"a|b"`.
    #[serde(default)]
    pub price_corr: BTreeMap<String, f64>,
    #[serde(default)]
    pub inputs: InputCostParam,
}

impl QuantModel {
    /// Parses a C11 `quant_params.json`; crops missing from it keep the literature defaults.
    pub fn from_json(json: &str) -> Result<QuantModel> {
        let mut m: QuantModel = serde_json::from_str(json)
            .map_err(|e| EngineError::Data(format!("quant params: {e}")))?;
        let d = literature_quant_model();
        for (k, v) in d.crops {
            m.crops.entry(k).or_insert(v);
        }
        for (k, v) in d.price_corr {
            m.price_corr.entry(k).or_insert(v);
        }
        if m.source.is_empty() {
            m.source = d.source;
        }
        Ok(m)
    }
}

/// The calibrated market model shipped with the app (`apps/web/public/data/quant_params.json`, written by
/// `pipeline/quant/calibrate.py`), embedded at compile time so the engine's defaults and the file can never differ.
pub const QUANT_PARAMS_JSON: &str = include_str!("../../../apps/web/public/data/quant_params.json");

/// Defaults when no model is passed: the measured calibration (World Bank Pink Sheet real annual prices, see
/// `docs/SCIENCE.md`), i.e. exactly `quant_params.json`.
pub fn default_quant_model() -> QuantModel {
    static MODEL: once_cell::sync::Lazy<QuantModel> = once_cell::sync::Lazy::new(|| {
        QuantModel::from_json(QUANT_PARAMS_JSON).unwrap_or_else(|_| literature_quant_model())
    });
    MODEL.clone()
}

/// Literature fallback (FAO GIEWS / World Bank ranges) for crops or pairs missing from a parameter file.
fn literature_quant_model() -> QuantModel {
    let c = |price_mean, vol, reversion, yield_corr| CropQuantParam {
        price_mean,
        vol,
        reversion,
        yield_corr,
    };
    let crops = [
        ("maize", c(190.0, 0.24, 0.55, -0.32)),
        ("soybean", c(420.0, 0.22, 0.50, -0.28)),
        ("wheat", c(230.0, 0.23, 0.50, -0.25)),
        ("barley", c(200.0, 0.22, 0.52, -0.22)),
        ("sorghum", c(175.0, 0.24, 0.55, -0.28)),
        ("sunflower", c(430.0, 0.26, 0.48, -0.30)),
        ("pea", c(300.0, 0.20, 0.55, -0.20)),
        ("millet", c(260.0, 0.21, 0.55, -0.20)),
        ("rapeseed", c(520.0, 0.25, 0.45, -0.26)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let price_corr = [
        ("maize|wheat", 0.70),
        ("maize|soybean", 0.62),
        ("maize|sorghum", 0.82),
        ("wheat|barley", 0.78),
        ("soybean|sunflower", 0.65),
        ("soybean|rapeseed", 0.68),
        ("sunflower|rapeseed", 0.71),
        ("wheat|rapeseed", 0.54),
        ("soybean|pea", 0.58),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    QuantModel {
        source: "literature fallback (FAO GIEWS / World Bank ranges)".to_string(),
        crops,
        price_corr,
        inputs: InputCostParam::default(),
    }
}

// ---- C3 input / output ----

/// C3 `QuantParams` (+ optional extensions: all new fields default to the previous behaviour).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuantConfig {
    #[serde(default = "d_paths")]
    pub paths: usize,
    #[serde(default = "d_from")]
    pub from_year: i32,
    #[serde(default = "d_to")]
    pub to_year: i32,
    #[serde(default = "d_ssp")]
    pub ssp: String,
    #[serde(default = "d_cash")]
    pub cash_reserve: f64,
    #[serde(default = "d_seed")]
    pub seed: u64,
    /// Annual debt service, $/ha/year in today's money (default 0).
    #[serde(default)]
    pub debt_service: f64,
    /// Annual household living costs drawn from the farm, $/ha/year in today's money (default 0).
    #[serde(default)]
    pub living_cost: f64,
    /// Also return the tornado `sensitivity` rows (re-runs the Monte Carlo 3 times).
    #[serde(default)]
    pub sensitivity: bool,
    /// Apply the SSP CO2 fertilisation pathway (default true; an explicit `opts.co2ppm` overrides it).
    #[serde(default = "d_true")]
    pub co2: bool,
    /// Report money in today's dollars (default true). `false` leaves the nominal inflated values.
    #[serde(default = "d_true")]
    pub real: bool,
    /// Mean block length of the stationary bootstrap, years.
    #[serde(default = "d_block")]
    pub block_years: f64,
    /// Degrees of freedom of the t copula (smaller = fatter joint tails). Clamped to 3..=60.
    #[serde(default = "d_nu")]
    pub t_df: f64,
    // ---- engine v2 (every default keeps the farm's finances unchanged) ----
    /// `"tcr"` (default): GCMs drawn with AR6 TCR likelihood weights; `"equal"`: one model, one vote.
    #[serde(default = "d_weighting")]
    pub gcm_weighting: String,
    /// Carry each field's ending soil water into its next season (default true; false = every season starts from the
    /// climatological 0.72 fill, the v1 behaviour).
    #[serde(default = "d_true")]
    pub soil_memory: bool,
    /// Operating credit line, $/ha: ruin is cash below `-creditLimit` (default 0 = cash below zero).
    #[serde(default)]
    pub credit_limit: f64,
    /// Nominal interest on the drawn credit line, per year (only used when `creditLimit > 0`).
    #[serde(default = "d_credit_rate")]
    pub credit_rate: f64,
    /// Insurance coverage level 0..0.9 of the APH yield / revenue guarantee (0 = no insurance).
    #[serde(default)]
    pub insurance_coverage: f64,
    /// `"revenue"` (default, with harvest-price option) or `"yield"`.
    #[serde(default = "d_ins_type")]
    pub insurance_type: String,
    /// Share of the premium paid by the state (US RMA ~0.55-0.65, EU CAP risk tools up to 0.70).
    #[serde(default = "d_ins_subsidy")]
    pub insurance_subsidy: f64,
    /// Loading of the gross premium over the fair (expected-indemnity) premium.
    #[serde(default = "d_ins_load")]
    pub insurance_load: f64,
    /// Decoupled direct payment, $/ha/year in today's money (CAP BISS, ...).
    #[serde(default)]
    pub subsidy_usd_ha: f64,
    /// Yield trend from cultivars and agronomy, fraction per year (0 isolates the climate signal).
    #[serde(default)]
    pub tech_trend_yr: f64,
    /// Return the bad-year risk attribution (default true).
    #[serde(default = "d_true")]
    pub attribution: bool,
    /// Scale simulated yield anomalies by the pack's `meta.yieldVar` (observed/simulated variability, default true).
    #[serde(default = "d_true")]
    pub variance_calibration: bool,
    /// Adaptation roadmap: with two or more rotations, the first result gets `adaptation` (keep / switch in year Y /
    /// switch on a trigger, to each of the other rotations, on the same futures). Default false.
    #[serde(default)]
    pub adapt: bool,
    /// Risk aversion λ of the roadmap score `(1-λ) mean + λ CVaR95` (default 0.5).
    #[serde(default = "d_lambda")]
    pub risk_aversion: f64,
    /// One-off cost of changing rotation, $/ha (default 40).
    #[serde(default = "d_switch_cost")]
    pub switch_cost: f64,
    /// Real discount rate of the roadmap score, per year (default 0.06, a farm's real cost of capital).
    #[serde(default = "d_discount")]
    pub discount_rate: f64,
    // ---- engine v4 / Phase 1 (all optional, default preserves previous finances) ----
    /// Sampling mode: `"rqmc"` (default: Owen-scrambled Sobol' per GCM stratum) or `"prng"` (plain ChaCha8).
    #[serde(default = "d_rng_mode")]
    pub rng_mode: String,
    /// Annual cash land rent, $/ha/year in today's money (fixed operating outflow, default 0).
    #[serde(default)]
    pub land_rent_usd_ha: f64,
    /// Fraction of expected harvest pre-sold on forward contract at planting (`proj_prices`), 0.0..=0.80.
    #[serde(default)]
    pub forward_share: f64,
    /// Live Year-0 spot prices per crop ($/t) to condition Year 1 OU state `x0 = ln(spot / mean)`.
    #[serde(default)]
    pub spot_prices: HashMap<String, f64>,
    /// Live Year-0 starting soil-water fill fraction (0.22..=0.94); `None` uses climatological 0.72.
    #[serde(default)]
    pub initial_soil_fill: Option<f64>,
}
fn d_rng_mode() -> String {
    "rqmc".to_string()
}
fn d_discount() -> f64 {
    0.06
}
fn d_lambda() -> f64 {
    0.5
}
fn d_switch_cost() -> f64 {
    40.0
}
fn d_weighting() -> String {
    "tcr".to_string()
}
fn d_credit_rate() -> f64 {
    0.08
}
fn d_ins_type() -> String {
    "revenue".to_string()
}
fn d_ins_subsidy() -> f64 {
    0.5
}
fn d_ins_load() -> f64 {
    0.10
}
fn d_paths() -> usize {
    1000
}
fn d_from() -> i32 {
    2026
}
fn d_to() -> i32 {
    2050
}
fn d_ssp() -> String {
    "ssp245".to_string()
}
fn d_cash() -> f64 {
    500.0
}
fn d_seed() -> u64 {
    42
}
fn d_true() -> bool {
    true
}
fn d_block() -> f64 {
    3.0
}
fn d_nu() -> f64 {
    5.0
}
impl Default for QuantConfig {
    fn default() -> Self {
        Self {
            paths: d_paths(),
            from_year: d_from(),
            to_year: d_to(),
            ssp: d_ssp(),
            cash_reserve: d_cash(),
            seed: d_seed(),
            debt_service: 0.0,
            living_cost: 0.0,
            sensitivity: false,
            co2: true,
            real: true,
            block_years: d_block(),
            t_df: d_nu(),
            gcm_weighting: d_weighting(),
            soil_memory: true,
            credit_limit: 0.0,
            credit_rate: d_credit_rate(),
            insurance_coverage: 0.0,
            insurance_type: d_ins_type(),
            insurance_subsidy: d_ins_subsidy(),
            insurance_load: d_ins_load(),
            subsidy_usd_ha: 0.0,
            tech_trend_yr: 0.0,
            attribution: true,
            variance_calibration: true,
            adapt: false,
            risk_aversion: d_lambda(),
            switch_cost: d_switch_cost(),
            discount_rate: d_discount(),
            rng_mode: d_rng_mode(),
            land_rent_usd_ha: 0.0,
            forward_share: 0.0,
            spot_prices: HashMap::new(),
            initial_soil_fill: None,
        }
    }
}

/// Lender / agri-bank credit stress-test outputs derived directly from the simulated cash-flow paths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditMetrics {
    /// Cumulative probability of insolvency (default) by year 5 (0..1).
    pub pd_5y: f64,
    /// Cumulative probability of insolvency by year 10 (0..1).
    pub pd_10y: f64,
    /// Cumulative probability of insolvency by the end of the horizon (0..1).
    pub pd_horizon: f64,
    /// 10th-percentile annual Debt Service Coverage Ratio `(net - livingCost) / debtService` (None when debtService == 0).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub dscr_p10: Option<f64>,
    /// Median annual Debt Service Coverage Ratio (None when debtService == 0).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub dscr_p50: Option<f64>,
}

/// Inner-quartile band of the income fan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncomeIqr {
    pub p25: Vec<f64>,
    pub p75: Vec<f64>,
}

/// Risk of the paths that follow one CMIP6 model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRisk {
    pub model: String,
    /// Sampling weight (normalised to sum to 1).
    pub weight: f64,
    pub paths: usize,
    pub mean_annual: f64,
    pub cvar95: f64,
    pub p_ruin: f64,
    /// Mean ΔT of the model's paths in the last year, °C vs 1995-2014 record-detrended.
    pub mean_dt_end: f64,
}

/// Robust bound over the CMIP6 models: the model whose world is worst for this rotation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RobustBounds {
    pub worst_model: String,
    pub worst_cvar95: f64,
    pub best_model: String,
    pub best_cvar95: f64,
    /// Worst-model CVaR minus the ensemble CVaR (the price of climate-model ambiguity, <= 0).
    pub ambiguity: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncomeFan {
    pub p10: Vec<f64>,
    pub p50: Vec<f64>,
    pub p90: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarginYearQuantiles {
    pub p10: Option<i32>,
    pub p50: Option<i32>,
    pub p90: Option<i32>,
}

/// Monte-Carlo standard errors (batch means over 20 groups of paths).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McStdErr {
    pub mean_annual: f64,
    pub var95: f64,
    pub cvar95: f64,
    pub p_ruin: f64,
}

/// One tornado bar: change of the headline metrics when one assumption is stressed (same random numbers).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SensitivityRow {
    /// `"priceVol"` (x1.5), `"warming"` (+0.5 C), `"costJumps"` (jump size x2).
    pub factor: String,
    pub label: String,
    pub delta_mean_annual: f64,
    pub delta_cvar95: f64,
    pub delta_p_ruin: f64,
}

/// C3 `QuantResult` (the first fields are the C3 contract; the rest are additive).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuantResult {
    pub rotation: Vec<RotationStep>,
    pub years: Vec<i32>,
    pub income: IncomeFan,
    pub p_bad_year: Vec<f64>,
    /// 5 % quantile of annual income over all paths and years, $/ha.
    pub var95: f64,
    /// Mean annual income below `var95`.
    pub cvar95: f64,
    pub p_ruin: f64,
    pub max_drawdown_p50: f64,
    pub margin_year: MarginYearQuantiles,
    pub mean_annual: f64,
    pub sd_annual: f64,
    pub risk_adjusted: f64,
    // ---- additive ----
    /// Fan of cumulative income since `fromYear`, $/ha.
    pub cumulative: IncomeFan,
    /// 5 % quantile / tail mean of the cumulative income at the horizon, $/ha.
    pub var95_cum: f64,
    pub cvar95_cum: f64,
    /// Median of the maximum drawdown as a share (0..1) of the running peak wealth.
    pub max_drawdown_pct_p50: f64,
    /// Share of paths ruined by each year (cash below zero at least once so far).
    pub p_ruin_by_year: Vec<f64>,
    pub mc_se: McStdErr,
    pub mean_dt_end: f64,
    pub mean_co2_end: f64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sensitivity: Option<Vec<SensitivityRow>>,
    // ---- engine v2 (additive) ----
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub income_iqr: Option<IncomeIqr>,
    /// Per-GCM risk (only when the pack carries per-model CMIP6 data).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub by_model: Option<Vec<ModelRisk>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub robust: Option<RobustBounds>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub risk_attribution: Option<RiskAttribution>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub insurance: Option<InsuranceStats>,
    /// Adaptation roadmap (first rotation only, `adapt: true`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub adaptation: Option<AdaptationPlan>,
    // ---- engine v4 / Phase 1 (additive) ----
    /// 1 % quantile of annual income over all paths and years (1-in-100-year VaR), $/ha.
    #[serde(default)]
    pub var99: f64,
    /// Tail mean of the worst 1 % of path-years (1-in-100-year Probable Maximum Loss), $/ha.
    #[serde(default)]
    pub cvar99: f64,
    /// Lender / agri-bank credit stress metrics (PD term structure + DSCR quantiles).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub credit: Option<CreditMetrics>,
    /// Engine id (`"hotar-quant-4"`).
    #[serde(default)]
    pub engine: String,
}

// ---- random-number helpers ----

fn mix(seed: u64, i: u64) -> u64 {
    // splitmix64 of (seed, i): independent streams per path, whatever the thread count
    let mut z = seed
        .wrapping_add(i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn std_normal(rng: &mut ChaCha8Rng) -> f64 {
    let u1: f64 = rng.random::<f64>().max(1e-12);
    let u2: f64 = rng.random::<f64>();
    (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
}

/// Gamma(shape, 1) sample (Marsaglia & Tsang 2000), shape >= 1.
fn gamma(rng: &mut ChaCha8Rng, shape: f64) -> f64 {
    let d = shape - 1.0 / 3.0;
    let c = 1.0 / (9.0 * d).sqrt();
    loop {
        let x = std_normal(rng);
        let v = (1.0 + c * x).powi(3);
        if v <= 0.0 {
            continue;
        }
        let u: f64 = rng.random::<f64>().max(1e-12);
        if u.ln() < 0.5 * x * x + d - d * v + d * v.ln() {
            return d * v;
        }
    }
}

fn norm_cdf(x: f64) -> f64 {
    // Abramowitz & Stegun 26.2.17 (|error| < 7.5e-8)
    let t = 1.0 / (1.0 + 0.231_641_9 * x.abs());
    let d = 0.398_942_280_4 * (-x * x / 2.0).exp();
    let p = d
        * t
        * (0.319_381_530
            + t * (-0.356_563_782
                + t * (1.781_477_937 + t * (-1.821_255_978 + t * 1.330_274_429))));
    if x >= 0.0 {
        1.0 - p
    } else {
        p
    }
}

// ---- price dependence ----

type Mat = [[f64; N_CROPS]; N_CROPS];

/// C11 price correlation matrix (default 0.30 between crops without a stated pair).
fn price_corr_matrix(model: &QuantModel) -> Mat {
    let mut corr = [[0.0; N_CROPS]; N_CROPS];
    for i in 0..N_CROPS {
        for j in 0..N_CROPS {
            corr[i][j] = if i == j { 1.0 } else { 0.30 };
        }
    }
    for (k, &v) in &model.price_corr {
        if let Some((a, b)) = k.split_once('|') {
            let ia = CROP_IDS.iter().position(|c| *c == a);
            let ib = CROP_IDS.iter().position(|c| *c == b);
            if let (Some(i), Some(j)) = (ia, ib) {
                let v = v.clamp(-0.95, 0.95);
                corr[i][j] = v;
                corr[j][i] = v;
            }
        }
    }
    corr
}

/// Eigen-decomposition of a symmetric matrix (cyclic Jacobi). Returns (eigenvalues, eigenvectors as columns).
fn jacobi_eigen(a: &Mat) -> ([f64; N_CROPS], Mat) {
    let mut m = *a;
    let mut v = [[0.0; N_CROPS]; N_CROPS];
    for (i, row) in v.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for _ in 0..60 {
        let mut off = 0.0;
        for i in 0..N_CROPS {
            for j in (i + 1)..N_CROPS {
                off += m[i][j] * m[i][j];
            }
        }
        if off < 1e-22 {
            break;
        }
        for p in 0..N_CROPS {
            for q in (p + 1)..N_CROPS {
                if m[p][q].abs() < 1e-15 {
                    continue;
                }
                let theta = (m[q][q] - m[p][p]) / (2.0 * m[p][q]);
                let t = if theta == 0.0 {
                    1.0
                } else {
                    theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt())
                };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for k in 0..N_CROPS {
                    let (mkp, mkq) = (m[k][p], m[k][q]);
                    m[k][p] = c * mkp - s * mkq;
                    m[k][q] = s * mkp + c * mkq;
                }
                for k in 0..N_CROPS {
                    let (mpk, mqk) = (m[p][k], m[q][k]);
                    m[p][k] = c * mpk - s * mqk;
                    m[q][k] = s * mpk + c * mqk;
                }
                for k in 0..N_CROPS {
                    let (vkp, vkq) = (v[k][p], v[k][q]);
                    v[k][p] = c * vkp - s * vkq;
                    v[k][q] = s * vkp + c * vkq;
                }
            }
        }
    }
    let mut ev = [0.0; N_CROPS];
    for i in 0..N_CROPS {
        ev[i] = m[i][i];
    }
    (ev, v)
}

/// Nearest positive-definite correlation matrix: clip eigenvalues at `eps`, rebuild and renormalise the diagonal
/// (repeated a few times, a light version of Higham's alternating projections). Identity-safe.
pub fn nearest_psd_corr(corr: &Mat, eps: f64) -> Mat {
    let mut c = *corr;
    for _ in 0..30 {
        let (ev, v) = jacobi_eigen(&c);
        if ev.iter().all(|&e| e >= eps * 0.999) {
            break;
        }
        let mut r = [[0.0; N_CROPS]; N_CROPS];
        for i in 0..N_CROPS {
            for j in 0..N_CROPS {
                r[i][j] = (0..N_CROPS)
                    .map(|k| v[i][k] * ev[k].max(eps) * v[j][k])
                    .sum();
            }
        }
        let d: Vec<f64> = (0..N_CROPS).map(|i| r[i][i].max(1e-12).sqrt()).collect();
        for i in 0..N_CROPS {
            for j in 0..N_CROPS {
                c[i][j] = if i == j { 1.0 } else { r[i][j] / (d[i] * d[j]) };
            }
        }
    }
    c
}

fn cholesky(m: &Mat) -> Option<Mat> {
    let mut l = [[0.0; N_CROPS]; N_CROPS];
    for i in 0..N_CROPS {
        for j in 0..=i {
            let s: f64 = (0..j).map(|k| l[i][k] * l[j][k]).sum();
            if i == j {
                let d = m[i][i] - s;
                if d <= 1e-10 {
                    return None;
                }
                l[i][j] = d.sqrt();
            } else {
                l[i][j] = (m[i][j] - s) / l[j][j];
            }
        }
    }
    Some(l)
}

/// Lower-triangular Cholesky factor of the (PSD-repaired) crop price correlation matrix.
fn cholesky_corr(model: &QuantModel) -> Mat {
    let fixed = nearest_psd_corr(&price_corr_matrix(model), 1e-6);
    cholesky(&fixed).unwrap_or_else(|| {
        let mut id = [[0.0; N_CROPS]; N_CROPS];
        for (i, row) in id.iter_mut().enumerate() {
            row[i] = 1.0;
        }
        id
    })
}

/// Principal-component (spectral) square root `A = V Λ^{1/2}` of the PSD-repaired crop price correlation matrix,
/// with columns ordered by descending eigenvalue (`A A^T = C`). Concentrates ~70% of cross-crop market variance
/// into factor 0 (the global grain/oilseed supercycle) and ~15% into factor 1, maximizing RQMC efficiency for
/// every crop rotation while preserving the exact multivariate Student-t copula law.
fn pca_corr(model: &QuantModel) -> Mat {
    let fixed = nearest_psd_corr(&price_corr_matrix(model), 1e-6);
    let (ev, v) = jacobi_eigen(&fixed);
    let mut order: Vec<usize> = (0..N_CROPS).collect();
    order.sort_by(|&a, &b| ev[b].total_cmp(&ev[a]));
    let mut a = [[0.0; N_CROPS]; N_CROPS];
    for (col, &k) in order.iter().enumerate() {
        let s = ev[k].max(0.0).sqrt();
        for i in 0..N_CROPS {
            a[i][col] = v[i][k] * s;
        }
    }
    a
}

/// One year of correlated, unit-variance, fat-tailed shocks from a Student-t copula with `nu` degrees of freedom:
/// `T = Z / sqrt(W/nu)`, `Z = L eps`, `W ~ chi2(nu)`, rescaled to unit variance. All crops share the same `W`, which
/// produces the joint tail dependence that a Gaussian copula lacks (Demarta & McNeil 2005).
fn t_copula_shocks(rng: &mut ChaCha8Rng, chol: &Mat, nu: f64) -> [f64; N_CROPS] {
    let indep: [f64; N_CROPS] = std::array::from_fn(|_| std_normal(rng));
    let w = 2.0 * gamma(rng, nu / 2.0) / nu; // chi2(nu) / nu
    let scale = ((nu - 2.0) / nu).sqrt() / w.sqrt();
    let mut out = [0.0; N_CROPS];
    for i in 0..N_CROPS {
        let z: f64 = (0..=i).map(|j| chol[i][j] * indep[j]).sum();
        out[i] = z * scale;
    }
    out
}

// ---- weather: stationary bootstrap ----

/// Stationary bootstrap of `n_years` indices into `0..n_hist` (Politis & Romano 1994): a block continues with
/// probability `1 - 1/mean_block`, otherwise a new random start; blocks never wrap around the end of the record
/// (hitting the end forces a restart).
fn stationary_bootstrap(
    rng: &mut ChaCha8Rng,
    n_hist: usize,
    n_years: usize,
    mean_block: f64,
) -> Vec<usize> {
    let p_new = (1.0 / mean_block.max(1.0)).clamp(0.0, 1.0);
    let mut out = Vec::with_capacity(n_years);
    let mut cur = rng.random_range(0..n_hist);
    out.push(cur);
    while out.len() < n_years {
        let restart = cur + 1 >= n_hist || rng.random::<f64>() < p_new;
        cur = if restart {
            rng.random_range(0..n_hist)
        } else {
            cur + 1
        };
        out.push(cur);
    }
    out
}

/// RQMC-stratified stationary bootstrap: each sequential weather block `b = 0, 1, 2, ...` draws its starting year
/// from its dedicated Sobol' dimension `block_dims[b]`, mapped through `severity_order` (historical starts sorted
/// by 3-year forward block severity). Because nearly every path consumes blocks `0..=6`, every leading weather
/// dimension stays ~100% occupied across the Owen-scrambled net (no Bernoulli thinning), while preserving the
/// exact Politis–Romano stationary bootstrap distribution (zero bias).
fn stationary_bootstrap_rqmc(
    qmc: &rqmc::RqmcPoint,
    block_dims: &[usize],
    rng: &mut ChaCha8Rng,
    severity_order: &[usize],
    n_years: usize,
    mean_block: f64,
) -> Vec<usize> {
    let n_hist = severity_order.len().max(1);
    let p_new = (1.0 / mean_block.max(1.0)).clamp(0.0, 1.0);
    let mut out = Vec::with_capacity(n_years);
    let mut block_idx = 0usize;
    let mut pick_start = |r: &mut ChaCha8Rng| -> usize {
        let b = block_idx;
        block_idx += 1;
        if let Some(&dim) = block_dims.get(b) {
            if let Some(u) = qmc.dim_u01(dim) {
                let rank = ((u * n_hist as f64).floor() as usize).min(n_hist - 1);
                return severity_order[rank];
            }
        }
        r.random_range(0..n_hist)
    };
    let mut cur = pick_start(rng);
    out.push(cur);
    for _ in 1..n_years {
        let restart = cur + 1 >= n_hist || rng.random::<f64>() < p_new;
        cur = if restart { pick_start(rng) } else { cur + 1 };
        out.push(cur);
    }
    out
}

/// z-scores of the growing-season rain and heat of each historical year and the scale of each.
struct HistClimate {
    /// Observed warming trend of the record (growing-season mean temperature).
    trend: Option<climate::RecordTrend>,
    z_rain: Vec<f64>,
    z_heat: Vec<f64>,
    /// Historical year indices sorted from worst drought (`z_rain - 0.7 z_heat` min) to best year (for RQMC).
    severity_order: Vec<usize>,
}

fn hist_climate(farm: &PreparedFarm) -> HistClimate {
    let south = farm.meta.lat < 0.0;
    let (r0, r1, h0, h1) = if south {
        (272, 455, 332, 420)
    } else {
        (90, 273, 150, 240)
    };
    let raw: Vec<(f64, f64)> = farm
        .record_years
        .iter()
        .filter_map(|y| farm.weather_by_year.get(y))
        .map(|w| {
            let n = w.span_days();
            let rain: f64 = (r0.min(n)..r1.min(n)).map(|d| w.day(d).prcp).sum();
            let hs = h0.min(n);
            let he = h1.min(n);
            let tmax = if he > hs {
                (hs..he).map(|d| w.day(d).tmax).sum::<f64>() / (he - hs) as f64
            } else {
                25.0
            };
            (rain, tmax)
        })
        .collect();
    let n = raw.len().max(1) as f64;
    let mr = raw.iter().map(|r| r.0).sum::<f64>() / n;
    let sr = (raw.iter().map(|r| (r.0 - mr).powi(2)).sum::<f64>() / n)
        .sqrt()
        .max(20.0);
    // observed warming trend: OLS of the growing-season mean temperature on the year (>= 15 record years)
    let gs: Vec<(f64, f64)> = farm
        .record_years
        .iter()
        .filter_map(|y| farm.weather_by_year.get(y).map(|w| (y, w)))
        .map(|(y, w)| {
            let n = w.span_days();
            let (a, b) = (r0.min(n), r1.min(n));
            let t = (a..b)
                .map(|d| {
                    let x = w.day(d);
                    0.5 * (x.tmax + x.tmin)
                })
                .sum::<f64>()
                / (b - a).max(1) as f64;
            (f64::from(*y), t)
        })
        .collect();
    let trend = (gs.len() >= 15).then(|| {
        let m = gs.len() as f64;
        let (my, mt2) = (
            gs.iter().map(|p| p.0).sum::<f64>() / m,
            gs.iter().map(|p| p.1).sum::<f64>() / m,
        );
        let sxx: f64 = gs.iter().map(|p| (p.0 - my).powi(2)).sum();
        let sxy: f64 = gs.iter().map(|p| (p.0 - my) * (p.1 - mt2)).sum();
        climate::RecordTrend {
            slope: if sxx > 0.0 {
                (sxy / sxx).clamp(-0.05, 0.15)
            } else {
                0.0
            },
            end_year: farm.record_years.last().copied().unwrap_or(2025),
        }
    });
    // heat anomalies of the detrended record (the 1980s are not "cool anomalies", they are an older climate), so the
    // price-moving yield shock has zero mean
    let heat: Vec<f64> = match trend {
        Some(tr) => raw
            .iter()
            .zip(&gs)
            .map(|(r, (y, _))| r.1 + tr.slope * (f64::from(tr.end_year) - y))
            .collect(),
        None => raw.iter().map(|r| r.1).collect(),
    };
    let mh = heat.iter().sum::<f64>() / n;
    let sh = (heat.iter().map(|h| (h - mh).powi(2)).sum::<f64>() / n)
        .sqrt()
        .max(0.8);
    let z_rain: Vec<f64> = raw.iter().map(|r| (r.0 - mr) / sr).collect();
    let z_heat: Vec<f64> = heat.iter().map(|h| (h - mh) / sh).collect();
    let nh = z_rain.len();
    let block_sev = |i: usize| -> f64 {
        let mut s = 0.0;
        let mut w = 0.0;
        // Geometric-weighted forward block severity matching mean_block ~ 3 yrs
        let weights = [1.0, 0.67, 0.44];
        for (k, &wk) in weights.iter().enumerate() {
            if i + k < nh {
                s += wk * (z_rain[i + k] - 0.7 * z_heat[i + k]);
                w += wk;
            }
        }
        if w > 0.0 { s / w } else { 0.0 }
    };
    let mut severity_order: Vec<usize> = (0..nh).collect();
    severity_order.sort_by(|&a, &b| block_sev(a).total_cmp(&block_sev(b)));
    HistClimate {
        trend,
        z_rain,
        z_heat,
        severity_order,
    }
}

// ---- stochastic worlds ----

#[derive(Clone)]
struct WorldYear {
    hist_idx: usize,
    /// Index of the path's CMIP6 model in `Scenario::models` (`u16::MAX` for the ensemble-spread fallback).
    model: u16,
    /// Total ΔT / ΔP of the year (user shift + CMIP6 path), annual means.
    d_t: f64,
    d_p: f64,
    /// Index into `Scenario::shapes` (monthly shape) or `usize::MAX` for a uniform shift.
    shape: usize,
    co2: f64,
    /// Price of every crop in `CROP_IDS` order, nominal $/t.
    prices: [f64; N_CROPS],
    /// Expected price at planting (conditional mean given last year), nominal $/t: the insurance projected price.
    proj_prices: [f64; N_CROPS],
    cost_mult: f64,
    /// Deflator to today's dollars (1 when `real` is off).
    deflator: f64,
}

/// Everything the world generator needs, resolved once per `quant_simulate` call.
struct Scenario {
    ssp: String,
    models: Vec<ModelTrajectory>,
    /// Normalised sampling weights of `models`.
    model_weight: Vec<f64>,
    /// Ensemble series (fallback trajectory and the trend contained in the historical record).
    series: Vec<ScenarioPoint>,
    /// Monthly shapes: the pack's (if any), then one per model that has its own.
    shapes: Vec<MonthlyShift>,
    model_shape: Vec<usize>,
    ens_shape: usize,
    /// (dT p10, p50, p90, dP p10, p50, p90) of the 2050 horizon.
    spread: (f64, f64, f64, f64, f64, f64),
    hist: HistClimate,
    /// Calendar year of every historical record index.
    hist_years: Vec<i32>,
}

fn resolve_scenario(farm: &PreparedFarm, opts: &SimOptions, cfg: &QuantConfig) -> Scenario {
    let series = farm.scenario_series(&cfg.ssp);
    let models = farm.scenario_models(&cfg.ssp);
    let mut shapes = Vec::new();
    let pack_shape = farm
        .scenario_monthly(&cfg.ssp)
        .or_else(|| opts.monthly.clone());
    let ens_shape = pack_shape.map_or(usize::MAX, |s| {
        shapes.push(s);
        shapes.len() - 1
    });
    let model_shape: Vec<usize> = models
        .iter()
        .map(|m| match &m.monthly {
            Some(s) => {
                shapes.push(s.clone());
                shapes.len() - 1
            }
            None => ens_shape,
        })
        .collect();
    let raw_w: Vec<f64> = models
        .iter()
        .map(|m| {
            if cfg.gcm_weighting == "equal" {
                1.0
            } else {
                tcr_weight(&m.name)
            }
        })
        .collect();
    let tot = raw_w.iter().sum::<f64>().max(1e-12);
    let model_weight: Vec<f64> = raw_w.iter().map(|w| w / tot).collect();
    let ens50 = local_delta(&series, &cfg.ssp, 2050);
    let sp = farm.scenario_spread_2050(&cfg.ssp);
    let (t10, t90, p10, p90) = sp.unwrap_or((ens50.0 - 0.6, ens50.0 + 0.7, -0.05, 0.05));
    Scenario {
        ssp: cfg.ssp.clone(),
        models,
        model_weight,
        series,
        shapes,
        model_shape,
        ens_shape,
        spread: (t10, ens50.0, t90, p10, ens50.1, p90),
        hist: hist_climate(farm),
        hist_years: farm.record_years.clone(),
    }
}

struct PriceParams {
    mean: [f64; N_CROPS],
    /// exp(-kappa)
    phi: [f64; N_CROPS],
    /// Innovation scale of the exact OU discretisation: sigma * sqrt((1 - e^{-2k}) / 2k).
    innov: [f64; N_CROPS],
    /// Stationary standard deviation sigma / sqrt(2k).
    stat_sd: [f64; N_CROPS],
    rho_y: [f64; N_CROPS],
    /// E[exp(innov · shock)] of the one-year price shock (fat-tailed), for the conditional expected price.
    shock_mgf: [f64; N_CROPS],
}

fn price_params(
    farm: &PreparedFarm,
    opts: &SimOptions,
    model: &QuantModel,
    nu: f64,
) -> PriceParams {
    let mut p = PriceParams {
        mean: [0.0; N_CROPS],
        phi: [0.0; N_CROPS],
        innov: [0.0; N_CROPS],
        stat_sd: [0.0; N_CROPS],
        rho_y: [-0.3; N_CROPS],
        shock_mgf: [1.0; N_CROPS],
    };
    for (i, id) in CROP_IDS.iter().enumerate() {
        let Ok(c) = season_crop(id) else { continue };
        let q = model.crops.get(*id);
        p.mean[i] = opts
            .prices
            .get(*id)
            .or_else(|| farm.meta.prices.get(*id))
            .copied()
            .or_else(|| q.map(|q| q.price_mean))
            .unwrap_or(c.default_price_usd_t);
        let (kappa, sigma) = match q {
            Some(q) => {
                p.rho_y[i] = q.yield_corr.clamp(-0.85, 0.85);
                (q.reversion.clamp(0.05, 3.0), q.vol.clamp(0.05, 0.65))
            }
            None => (0.5, 0.25),
        };
        p.phi[i] = (-kappa).exp();
        p.innov[i] = sigma * ((1.0 - (-2.0 * kappa).exp()) / (2.0 * kappa)).sqrt();
        p.stat_sd[i] = sigma / (2.0 * kappa).sqrt();
    }
    p.shock_mgf = shock_mgf(&p, nu);
    p
}

/// E[exp(innov_i · (ρ_i z + sqrt(1-ρ_i²) t_i))] by a fixed-seed Monte Carlo of the engine's own shocks (z = clamped
/// standard normal yield shock, t = unit-variance Student-t(ν) marginal; the same draws for every call).
fn shock_mgf(p: &PriceParams, nu: f64) -> [f64; N_CROPS] {
    const N: usize = 20_000;
    let mut rng = ChaCha8Rng::seed_from_u64(0x005E_ED0F_F1CE);
    let mut acc = [0.0_f64; N_CROPS];
    for _ in 0..N {
        let z = std_normal(&mut rng).clamp(-3.0, 3.0);
        let e = std_normal(&mut rng);
        let w = 2.0 * gamma(&mut rng, nu / 2.0) / nu;
        let t = e * ((nu - 2.0) / nu).sqrt() / w.sqrt();
        for i in 0..N_CROPS {
            let rho = p.rho_y[i];
            let shock = rho * z + (1.0 - rho * rho).sqrt() * t;
            acc[i] += (p.innov[i] * shock).min(3.0).exp();
        }
    }
    acc.map(|a| a / N as f64)
}

struct WorldCtx<'a> {
    cfg: &'a QuantConfig,
    opts: &'a SimOptions,
    model: &'a QuantModel,
    years: &'a [i32],
    sc: &'a Scenario,
    pp: PriceParams,
    chol: Mat,
    pca: Mat,
    n_hist: usize,
    nu: f64,
}

/// One path (independent of every other path and of the number of paths).
fn build_path(ctx: &WorldCtx, path_idx: usize) -> Vec<WorldYear> {
    let (cfg, sc) = (ctx.cfg, ctx.sc);
    let n_years = ctx.years.len();
    let mut rng = ChaCha8Rng::seed_from_u64(mix(cfg.seed, path_idx as u64));
    let use_rqmc = cfg.rng_mode != "prng";
    let (stratum, s_idx) = if !sc.models.is_empty() {
        (path_idx % sc.models.len(), path_idx / sc.models.len())
    } else {
        (0, path_idx)
    };
    let mut qmc = use_rqmc.then(|| rqmc::RqmcPoint::new(cfg.seed, stratum, s_idx));

    // --- climate model of this path: stratified (path i follows model i mod G); the TCR weights enter the
    // statistics as path weights, so every model is simulated on the same number of paths ---
    let (series, shape, model): (Vec<ScenarioPoint>, usize, u16) = if !sc.models.is_empty() {
        let k = path_idx % sc.models.len();
        (
            sc.models[k].series.clone(),
            sc.model_shape[k],
            u16::try_from(k).unwrap_or(u16::MAX - 1),
        )
    } else {
        // fit a skewed normal to the ensemble p10/p50/p90 of 2050 and scale the ensemble trajectory to the draw;
        // warmer models are drier in the mid-latitudes: correlation -0.5 between the two draws
        let (t10, t50, t90, p10, p50, p90) = sc.spread;
        let zt = qmc
            .as_mut()
            .and_then(rqmc::RqmcPoint::next_normal)
            .unwrap_or_else(|| std_normal(&mut rng));
        let z2 = qmc
            .as_mut()
            .and_then(rqmc::RqmcPoint::next_normal)
            .unwrap_or_else(|| std_normal(&mut rng));
        let zp = -0.5 * zt + (1.0f64 - 0.25).sqrt() * z2;
        let dt = quantile_sample(t10, t50, t90, norm_cdf(zt));
        let dp = quantile_sample(p10, p50, p90, norm_cdf(zp));
        let kt = if t50.abs() > 0.05 { dt / t50 } else { 1.0 };
        let kp = if p50.abs() > 0.004 { dp / p50 } else { 1.0 };
        (
            sc.series
                .iter()
                .map(|p| ScenarioPoint {
                    year: p.year,
                    d_t: p.d_t * kt,
                    d_p: p.d_p * kp,
                })
                .collect(),
            sc.ens_shape,
            u16::MAX,
        )
    };

    // --- weather years: stationary bootstrap, no wrap-around ---
    // Sobol' 32-dim priority allocation (low-index dims hold the highest-variance ANOVA components):
    //   base = 2 if fallback climate spread consumed dims 0..2, else 0
    //   base + 0 : g_pc0 mode 0 (horizon-average global commodity price supercycle)
    //   base + 1 : weather block 0 start
    //   base + 2 : initial Year-0 global commodity factor sh0[PC0]
    //   base + 3 : compound-Poisson fertilizer jump count Binomial(n_years, jp)
    //   base + 4 : g_cost mode 0 (horizon-average input cost level)
    //   base + 5 : g_pc1 mode 0 (horizon-average #2 crop spread factor)
    //   base + 6 : g_rad mode 0 (horizon-average Student-t tail scale)
    //   base + 7 : g_pc0 mode 1 (linear price trend)
    //   base + 8..22 : weather block starts 1..=14 (full 25-year path block coverage, ~100% net occupancy)
    //   base + 22..24 : sh0 radial tail W_0 and sh0[PC1]
    //   base + 24..26 : first two fertilizer jump sizes Exp(js)
    //   base + 26..30 : higher Legendre modes (g_pc0[2], g_pc1[1], g_rad[1], g_cost[1])
    //   base + 30 : g_pc2 mode 0 (#3 crop spread factor)
    //   base + 31 : weather block start 15
    let base = if sc.models.is_empty() { 2 } else { 0 };
    let weather_dims: [usize; 16] = [
        base + 1,
        base + 8,
        base + 9,
        base + 10,
        base + 11,
        base + 12,
        base + 13,
        base + 14,
        base + 15,
        base + 16,
        base + 17,
        base + 18,
        base + 19,
        base + 20,
        base + 21,
        base + 31,
    ];
    let boot = if let Some(ref q) = qmc {
        if !sc.hist.severity_order.is_empty() {
            stationary_bootstrap_rqmc(
                q,
                &weather_dims,
                &mut rng,
                &sc.hist.severity_order,
                n_years,
                cfg.block_years,
            )
        } else {
            stationary_bootstrap(&mut rng, ctx.n_hist, n_years, cfg.block_years)
        }
    } else {
        stationary_bootstrap(&mut rng, ctx.n_hist, n_years, cfg.block_years)
    };

    // --- prices / costs: spectral PCA + Karhunen-Loeve orthonormal RQMC modes + exact Binomial jump count ---
    let pp = &ctx.pp;
    let inp = &ctx.model.inputs;
    let sh0 = if let Some(ref q) = qmc {
        let mut indep: [f64; N_CROPS] = std::array::from_fn(|_| std_normal(&mut rng));
        if let Some(u) = q.dim_u01(base + 2) {
            indep[0] = crate::climate::inv_norm(u);
        }
        if let Some(u) = q.dim_u01(base + 23) {
            indep[1] = crate::climate::inv_norm(u);
        }
        let w = if let Some(u) = q.dim_u01(base + 22) {
            rqmc::inv_chi2_over_df(u, ctx.nu)
        } else {
            2.0 * gamma(&mut rng, ctx.nu / 2.0) / ctx.nu
        };
        let scale = ((ctx.nu - 2.0) / ctx.nu).sqrt() / w.sqrt();
        let mut out0 = [0.0; N_CROPS];
        for i in 0..N_CROPS {
            let z: f64 = (0..N_CROPS).map(|j| ctx.pca[i][j] * indep[j]).sum();
            out0[i] = z * scale;
        }
        out0
    } else {
        t_copula_shocks(&mut rng, &ctx.chol, ctx.nu)
    };
    let mut x = [0.0_f64; N_CROPS]; // log(price / drifting mean): starts in the stationary law or live spot
    for i in 0..N_CROPS {
        let id = CROP_IDS[i];
        if let Some(&spot) = cfg.spot_prices.get(id) {
            if spot > 0.0 && pp.mean[i] > 0.0 {
                // Live Year-0 conditioning: anchor initial log-deviation to today's observed market price
                x[i] = ((spot / pp.mean[i]).ln() + 0.5 * pp.stat_sd[i] * pp.stat_sd[i])
                    .clamp(-1.2, 1.2);
                continue;
            }
        }
        x[i] = pp.stat_sd[i] * sh0[i];
    }

    // Pre-draw annual Gaussian streams and inject exact orthonormal Sobol' principal modes over ALL `n_years`
    let mut g_pc0: Vec<f64> = (0..n_years).map(|_| std_normal(&mut rng)).collect();
    let mut g_pc1: Vec<f64> = (0..n_years).map(|_| std_normal(&mut rng)).collect();
    let mut g_pc2: Vec<f64> = (0..n_years).map(|_| std_normal(&mut rng)).collect();
    let mut g_rad: Vec<f64> = (0..n_years).map(|_| std_normal(&mut rng)).collect();
    let mut g_cost: Vec<f64> = (0..n_years).map(|_| std_normal(&mut rng)).collect();
    if let Some(ref q) = qmc {
        let pick_n = |dims: &[usize]| -> Vec<f64> {
            dims.iter()
                .filter_map(|&d| q.dim_u01(d).map(crate::climate::inv_norm))
                .collect()
        };
        rqmc::inject_orthonormal_modes(&mut g_pc0, &pick_n(&[base, base + 7, base + 26]));
        rqmc::inject_orthonormal_modes(&mut g_pc1, &pick_n(&[base + 5, base + 27]));
        rqmc::inject_orthonormal_modes(&mut g_pc2, &pick_n(&[base + 30]));
        rqmc::inject_orthonormal_modes(&mut g_rad, &pick_n(&[base + 6, base + 28]));
        rqmc::inject_orthonormal_modes(&mut g_cost, &pick_n(&[base + 4, base + 29]));
    }
    // log input-cost deviation from its drifting level and its variance (for the mean-preserving correction)
    let (mut cost_dev, mut cost_var) = (0.0_f64, 0.0_f64);
    let cost_phi = (-inp.reversion.clamp(0.0, 5.0)).exp();
    let mut jump = 0.0_f64;
    let persist = inp.jump_persistence.clamp(0.0, 0.99);
    let jp = inp.jump_prob.clamp(0.0, 0.5);
    let js = inp.jump_size.clamp(0.0, 1.5);
    // centring so that jumps add risk, not expected cost
    let e_jump = jp * js / (1.0 - persist);
    let cost_drift = inp.drift + inp.real_drift;
    let cvol = inp.vol.clamp(0.0, 0.5);

    // Under RQMC, draw total fertilizer jump count K ~ Binomial(n_years, jp) from Sobol' dim `base + 3` and pick
    // a uniformly random K-subset of years (exact i.i.d. Bernoulli(jp) marginal law, zero bias) with the first two
    // jump sizes drawn from Sobol' dims `base + 24..26`.
    let rqmc_jumps: Option<Vec<f64>> = qmc.as_ref().map(|q| {
        let mut sizes = vec![0.0; n_years];
        if jp > 0.0 && js > 0.0 && n_years > 0 {
            let k = if let Some(u) = q.dim_u01(base + 3) {
                rqmc::inv_binomial(u, n_years, jp)
            } else {
                (0..n_years).filter(|_| rng.random::<f64>() < jp).count()
            };
            let mut slots: Vec<usize> = (0..n_years).collect();
            for j in 0..k.min(n_years) {
                let pick = j + rng.random_range(0..(n_years - j));
                slots.swap(j, pick);
                let u_sz = if j < 2 {
                    q.dim_u01(base + 24 + j)
                        .unwrap_or_else(|| rng.random::<f64>())
                } else {
                    rng.random::<f64>()
                };
                let size = -js * (1.0 - u_sz).max(1e-12).ln();
                sizes[slots[j]] = size.min(1.5);
            }
        }
        sizes
    });

    let mut out = Vec::with_capacity(n_years);
    for (t, &yr) in ctx.years.iter().enumerate() {
        let hist_idx = boot[t].min(sc.hist.z_rain.len().saturating_sub(1));
        let hist_year = sc.hist_years.get(hist_idx).copied().unwrap_or(yr);
        // the record year already contains the ensemble warming of its own year: shift by the difference only
        let (sdt, sdp) =
            climate::shift_for(&series, &sc.series, &sc.ssp, yr, hist_year, sc.hist.trend);
        let d_t = ctx.opts.d_t + sdt;
        let d_p = ((1.0 + ctx.opts.d_p) * (1.0 + sdp) - 1.0).clamp(-0.75, 0.6);

        // regional yield shock that moves prices: the *weather anomaly* of the replayed (detrended) record year only.
        // The path's climate shift is deliberately left out: one region warming does not lift world prices, and a
        // non-zero-mean shock fed into the OU price would raise prices permanently (wheat +25-35 % by 2050 under
        // SSP5-8.5 in v3). A global climate-price trend, if wanted, belongs in its own explicit parameter.
        let zr = sc.hist.z_rain.get(hist_idx).copied().unwrap_or(0.0);
        let zh = sc.hist.z_heat.get(hist_idx).copied().unwrap_or(0.0);
        let z_yield = ((zr - 0.7 * zh) / 1.3).clamp(-3.0, 3.0);

        let sh = if use_rqmc {
            let mut indep = [0.0; N_CROPS];
            indep[0] = g_pc0[t];
            indep[1] = g_pc1[t];
            indep[2] = g_pc2[t];
            for item in indep.iter_mut().skip(3) {
                *item = std_normal(&mut rng);
            }
            let w = rqmc::inv_chi2_over_df(norm_cdf(g_rad[t]), ctx.nu);
            let scale = ((ctx.nu - 2.0) / ctx.nu).sqrt() / w.sqrt();
            let mut sh_t = [0.0; N_CROPS];
            for i in 0..N_CROPS {
                let z: f64 = (0..N_CROPS).map(|j| ctx.pca[i][j] * indep[j]).sum();
                sh_t[i] = z * scale;
            }
            sh_t
        } else {
            t_copula_shocks(&mut rng, &ctx.chol, ctx.nu)
        };
        let drift_t = ((t + 1) as f64 * inp.drift).exp();
        let mut prices = [0.0; N_CROPS];
        let mut proj_prices = [0.0; N_CROPS];
        for i in 0..N_CROPS {
            if CROP_IDS[i] == "fallow" {
                continue;
            }
            // E[P_t | x_{t-1}] = mean · drift · exp(phi x_{t-1} - stat_var/2) · E[exp(innov · shock)], the last factor
            // estimated once for the actual fat-tailed shock (t copula + yield link), not the Gaussian exp(innov²/2)
            let proj = pp.phi[i] * x[i] - 0.5 * pp.stat_sd[i] * pp.stat_sd[i];
            proj_prices[i] = pp.mean[i] * drift_t * (proj.exp() * pp.shock_mgf[i]).clamp(0.30, 3.5);
            let rho = pp.rho_y[i];
            let shock = rho * z_yield + (1.0 - rho * rho).sqrt() * sh[i];
            x[i] = pp.phi[i] * x[i] + pp.innov[i] * shock;
            // E[exp(x)] = exp(var/2): centre so the long-run mean price is exactly the (drifting) mean
            let centred = x[i] - 0.5 * pp.stat_sd[i] * pp.stat_sd[i];
            prices[i] = pp.mean[i] * drift_t * centred.exp().clamp(0.30, 3.5);
        }

        // costs: mean-reverting log deviation (OU, exact AR(1) with φ = e^-κ, as measured on the Pink Sheet input
        // index) around the drifting level, starting from today's known cost, plus persistent compound-Poisson
        // jumps. The cost shock shares the maize price shock with correlation `price_corr` (fertiliser and grain
        // spike together); the idiosyncratic part is drawn every year so CRN streams stay aligned.
        let rho_c = inp.price_corr.clamp(-0.95, 0.95);
        let z_own = if use_rqmc {
            g_cost[t]
        } else {
            std_normal(&mut rng)
        };
        let z_cost = rho_c * sh[MAIZE] + (1.0 - rho_c * rho_c).sqrt() * z_own;
        cost_dev = cost_phi * cost_dev + cvol * z_cost;
        cost_var = cost_phi * cost_phi * cost_var + cvol * cvol;
        let ln_cost = cost_drift * (t + 1) as f64 + cost_dev - 0.5 * cost_var;
        if let Some(ref sizes) = rqmc_jumps {
            jump = jump * persist + sizes[t];
        } else if rng.random::<f64>() < jp {
            let size = -js * (1.0 - rng.random::<f64>()).max(1e-12).ln(); // Exp(mean = js)
            jump = jump * persist + size.min(1.5);
        } else {
            jump *= persist;
        }
        let cost_mult = ln_cost.exp() * (1.0 + jump) / (1.0 + e_jump);

        let co2_ppm = match ctx.opts.co2_ppm {
            Some(v) => v,
            None if cfg.co2 => co2::ssp_co2_ppm(&cfg.ssp, yr),
            None => co2::CO2_REFERENCE_PPM,
        };
        out.push(WorldYear {
            hist_idx,
            model,
            d_t,
            d_p,
            shape,
            co2: co2_ppm,
            prices,
            proj_prices,
            cost_mult,
            deflator: if cfg.real {
                (-(t as f64 + 1.0) * inp.drift).exp()
            } else {
                1.0
            },
        });
    }
    out
}

fn build_worlds(
    farm: &PreparedFarm,
    opts: &SimOptions,
    cfg: &QuantConfig,
    model: &QuantModel,
    sc: &Scenario,
    years: &[i32],
) -> Vec<Vec<WorldYear>> {
    let n_paths = cfg.paths.clamp(10, MAX_PATHS);
    let nu = cfg.t_df.clamp(3.0, 60.0);
    let ctx = WorldCtx {
        cfg,
        opts,
        model,
        years,
        sc,
        pp: price_params(farm, opts, model, nu),
        chol: cholesky_corr(model),
        pca: pca_corr(model),
        n_hist: farm.record_years.len().max(1),
        nu,
    };
    let idx: Vec<usize> = (0..n_paths).collect();
    par_map(&idx, |&i| build_path(&ctx, i))
}

// ---- evaluation ----

fn percentile_sorted(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn crop_index(id: &str) -> usize {
    CROP_IDS.iter().position(|c| *c == id).unwrap_or(0)
}

/// Climate key of a world year: historical year, dT bucket (0.5 C), dP bucket (0.04), monthly shape, CO2 bucket
/// (25 ppm). The buckets quantise the climate shift without bias (rounding); against 0.25 C / 0.02 buckets the
/// headline numbers move by less than 1 $/ha while the number of unique seasons drops by ~35 %. A season is a (rotation step, climate key) pair.
type ClimateKey = (usize, i32, i32, usize, i32);

fn climate_key(wy: &WorldYear) -> ClimateKey {
    (
        wy.hist_idx,
        (wy.d_t * 2.0).round() as i32,
        (wy.d_p * 25.0).round() as i32,
        wy.shape,
        (wy.co2 / 25.0).round() as i32,
    )
}

/// Unique climate keys of all worlds and the key id of every path-year (`[path][year]`), shared by all rotations.
struct KeyIndex {
    keys: Vec<ClimateKey>,
    ids: Vec<u32>,
}

fn key_index(worlds: &[Vec<WorldYear>]) -> KeyIndex {
    let mut map: HashMap<ClimateKey, u32> = HashMap::new();
    let mut keys = Vec::new();
    let mut ids = Vec::with_capacity(worlds.len() * worlds.first().map_or(0, Vec::len));
    for path in worlds {
        for wy in path {
            let k = climate_key(wy);
            let id = *map.entry(k).or_insert_with(|| {
                keys.push(k);
                (keys.len() - 1) as u32
            });
            ids.push(id);
        }
    }
    KeyIndex { keys, ids }
}

/// 5 % VaR and CVaR of a (mutable, to be sorted) sample.
fn var_cvar(v: &mut [f64]) -> (f64, f64) {
    v.sort_unstable_by(f64::total_cmp);
    let var = percentile_sorted(v, 0.05);
    let cut = v.partition_point(|&x| x <= var);
    let tail = &v[..cut.max(1).min(v.len())];
    (var, tail.iter().sum::<f64>() / tail.len().max(1) as f64)
}

/// Net income per path-year, flattened `[path][year]`, for one rotation.
struct PathNets {
    nets: Vec<f64>,
    n_years: usize,
    /// Weight of every path (mean 1): `W_model x N / n_model` under stratified model allocation, else 1.
    w: Vec<f64>,
}

impl PathNets {
    /// Weight of every path-year, flattened like `nets`.
    fn year_weights(&self, lo: usize, hi: usize) -> Vec<f64> {
        self.w[lo..hi]
            .iter()
            .flat_map(|&w| std::iter::repeat_n(w, self.n_years))
            .collect()
    }
}

/// Path weights of stratified model allocation: `W_g x N / n_g` (mean 1; all 1 without per-model data).
fn path_weights(sc: &Scenario, worlds: &[Vec<WorldYear>]) -> Vec<f64> {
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

/// Starting soil-water fills at which every unique season is simulated with the full daily model.
const N_KNOTS: usize = 5;
const KNOT_STEP: f64 = (START_FILL_MAX - START_FILL_MIN) / (N_KNOTS - 1) as f64;

/// One unique season with its exact daily-model outcome `(yield t/ha, cost $/ha, ending fill)` at every starting-fill
/// knot (test helper; the engine evaluates the knots lazily).
#[cfg(test)]
#[derive(Clone, Copy)]
struct SeasonCell {
    at: [(f64, f64, f64); N_KNOTS],
}

#[cfg(test)]
impl SeasonCell {
    /// Piecewise-linear interpolation in the starting fill (exact at the knots).
    fn at_fill(&self, init: f64) -> (f64, f64, f64) {
        interp_knots(|j| self.at[j], init)
    }
}

/// Piecewise-linear interpolation in the starting fill between the knot outcomes `at(j)` (exact at the knots; only
/// the two knots around `init` are evaluated).
fn interp_knots(at: impl Fn(usize) -> (f64, f64, f64), init: f64) -> (f64, f64, f64) {
    let x = ((init - START_FILL_MIN) / KNOT_STEP).clamp(0.0, (N_KNOTS - 1) as f64);
    let i = (x.floor() as usize).min(N_KNOTS - 2);
    let t = x - i as f64;
    let a = at(i);
    if t <= 1e-12 {
        return a;
    }
    let b = at(i + 1);
    (
        a.0 + t * (b.0 - a.0),
        a.1 + t * (b.1 - a.1),
        a.2 + t * (b.2 - a.2),
    )
}

/// The fill-independent part of one unique season: its weather, options and the base of its starting fill.
struct SeasonJob<'a> {
    s: usize,
    w: Option<&'a crate::WeatherYear>,
    o: SimOptions,
    base: f64,
}

/// Yield (t/ha, before the technology trend), cost ($/ha, before the input-cost index) of every rotation step in
/// every path-year (`[path][year][step]`), plus farm-average ending soil-water fill (`[path][year]`).
pub(crate) struct SeasonPaths {
    pub k: usize,
    pub n_years: usize,
    pub yields: Vec<f64>,
    pub costs: Vec<f64>,
    pub end_fills: Vec<f64>,
}

impl SeasonPaths {
    #[inline]
    pub fn idx(&self, p: usize, t: usize, s: usize) -> usize {
        (p * self.n_years + t) * self.k + s
    }
}

/// The initial fill of a path's first season (the deterministic engine's climatological start).
const FIRST_FILL: f64 = 0.72;

#[allow(clippy::too_many_arguments)]
fn rotation_seasons(
    farm: &PreparedFarm,
    rot: &ResolvedRotation,
    opts: &SimOptions,
    cfg: &QuantConfig,
    sc: &Scenario,
    years: &[i32],
    worlds: &[Vec<WorldYear>],
    ki: &KeyIndex,
) -> SeasonPaths {
    let k = rot.steps.len();
    let carry = phase_carry(farm, rot);
    let n_years = years.len();
    let memory = cfg.soil_memory;

    // stage 1: every (rotation step, unique climate key) season: options and the base of its starting fill
    let jobs: Vec<(usize, ClimateKey)> = ki
        .keys
        .iter()
        .flat_map(|&ck| (0..k).map(move |s| (s, ck)))
        .collect();
    let setups: Vec<SeasonJob> = par_map(&jobs, |&(s, (hi, tb, pb, shape, cb))| {
        let (d_t, d_p) = (f64::from(tb) / 2.0, f64::from(pb) / 25.0);
        let mut o = SimOptions {
            co2_ppm: Some(f64::from(cb) * 25.0),
            ..opts.clone()
        };
        if shape == usize::MAX {
            o.d_t = d_t;
            o.d_p = d_p;
            o.monthly = None;
        } else {
            o.d_t = 0.0;
            o.d_p = 0.0;
            o.monthly = Some(sc.shapes[shape].scaled_to(d_t, d_p));
        }
        let w = farm.weather_by_year.get(&farm.record_years[hi]);
        let base = w.map_or(0.0, |w| {
            let gwet = farm.year_mean_gwet_anomaly(w);
            start_fill_base(farm, w.off_season_precip_shifted(&o), gwet, &carry[s])
        });
        SeasonJob { s, w, o, base }
    });
    // the daily model at a starting-fill knot, run lazily the first time a path needs it (thread-safe: in parallel
    // builds a knot is computed once, the other threads wait for it)
    let knots: Vec<OnceLock<(f64, f64, f64)>> =
        (0..jobs.len() * N_KNOTS).map(|_| OnceLock::new()).collect();
    let run = |job: usize, init: f64| -> (f64, f64, f64) {
        let sj = &setups[job];
        let Some(w) = sj.w else {
            return (0.0, 0.0, FIRST_FILL);
        };
        let ctx = CarryOverContext {
            initial_fill: init,
            rotation_factor: carry[sj.s].rotation_factor,
            cost_delta_usd_ha: carry[sj.s].cost_delta_usd_ha,
        };
        let r = simulate_season_ctx(farm, rot.crops[sj.s], w, &sj.o, false, ctx);
        (r.yield_t_ha, r.cost, r.ending_fill_fraction)
    };
    let season = |job: usize, prev_fill: f64| -> (f64, f64, f64) {
        if memory {
            let init = start_fill_from_base(prev_fill, setups[job].base);
            interp_knots(
                |j| {
                    *knots[job * N_KNOTS + j]
                        .get_or_init(|| run(job, START_FILL_MIN + j as f64 * KNOT_STEP))
                },
                init,
            )
        } else {
            // v1: every season starts from the climatological fill (one exact run)
            *knots[job * N_KNOTS]
                .get_or_init(|| run(job, start_fill_from_base(FIRST_FILL, setups[job].base)))
        }
    };

    // stage 2: walk every path in time; field p grows step (t + p) % k in year t and keeps its own soil water
    let start_fill = cfg
        .initial_soil_fill
        .map_or(FIRST_FILL, |f| f.clamp(START_FILL_MIN, START_FILL_MAX));
    let kf = k.max(1) as f64;
    let idx: Vec<usize> = (0..worlds.len()).collect();
    let rows: Vec<(Vec<f64>, Vec<f64>, Vec<f64>)> = par_map(&idx, |&pi| {
        let mut fill = vec![start_fill; k];
        let mut ys = vec![0.0; n_years * k];
        let mut cs = vec![0.0; n_years * k];
        let mut ef = vec![start_fill; n_years];
        for t in 0..worlds[pi].len() {
            let id = ki.ids[pi * n_years + t] as usize;
            let mut fsum = 0.0;
            for (p, f) in fill.iter_mut().enumerate() {
                let s = (t + p) % k;
                let (y, c, end) = season(id * k + s, *f);
                ys[t * k + s] = y;
                cs[t * k + s] = c;
                *f = end;
                fsum += end;
            }
            ef[t] = fsum / kf;
        }
        (ys, cs, ef)
    });
    let mut yields = Vec::with_capacity(worlds.len() * n_years * k);
    let mut costs = Vec::with_capacity(worlds.len() * n_years * k);
    let mut end_fills = Vec::with_capacity(worlds.len() * n_years);
    for (y, c, ef) in rows {
        yields.extend(y);
        costs.extend(c);
        end_fills.extend(ef);
    }
    SeasonPaths {
        k,
        n_years,
        yields,
        costs,
        end_fills,
    }
}

/// Weighted headline statistics of the paths `lo..hi`: (mean annual, VaR95, CVaR95, P(ruin)).
fn headline(pn: &PathNets, ruined: &[bool], lo: usize, hi: usize) -> (f64, f64, f64, f64) {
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

fn std_err(vals: &[f64]) -> f64 {
    let b = vals.len() as f64;
    if vals.len() < 2 {
        return 0.0;
    }
    let m = vals.iter().sum::<f64>() / b;
    let var = vals.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (b - 1.0);
    (var / b).sqrt()
}

#[allow(clippy::too_many_arguments)]
fn evaluate_rotation(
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
    let g_strata = sc.models.len().max(1);
    let rep_stride = g_strata * rqmc::BLOCK_SIZE;
    let n_reps = n_paths / rep_stride;
    let (n_batches, usable_paths) = if cfg.rng_mode != "prng" && n_reps >= 4 {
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
fn model_risk(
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

fn run_once(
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
                .map(|c| {
                    if cfg.variance_calibration {
                        farm.meta.yield_var.get(c.id).copied().unwrap_or(1.0)
                    } else {
                        1.0
                    }
                })
                .collect();
            let lc = ledger::LedgerCfg {
                crop_idx: &crop_idx,
                yield_var: &yield_var,
                tech_trend_yr: cfg.tech_trend_yr,
                subsidy_usd_ha: cfg.subsidy_usd_ha,
                land_rent_usd_ha: cfg.land_rent_usd_ha,
                forward_share: cfg.forward_share,
                coverage: cfg.insurance_coverage,
                revenue: cfg.insurance_type != "yield",
                load: cfg.insurance_load,
                state_share: cfg.insurance_subsidy,
                attribution: cfg.attribution,
                path_w: &pw,
            };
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

/// Runs the Monte Carlo for one or more rotations on shared worlds (reproducible for a fixed `seed`).
pub fn quant_simulate(
    farm: &PreparedFarm,
    rotations: &[Vec<RotationStep>],
    opts: &SimOptions,
    cfg: &QuantConfig,
    model: Option<&QuantModel>,
) -> Result<Vec<QuantResult>> {
    let resolved: Vec<ResolvedRotation> = rotations
        .iter()
        .map(|r| ResolvedRotation::new(r))
        .collect::<Result<_>>()?;
    let default = default_quant_model();
    let model = model.unwrap_or(&default);
    let from = cfg.from_year.min(cfg.to_year);
    let to = cfg.to_year.max(from);
    let years: Vec<i32> = (from..=to).collect();

    let mut results = run_once(farm, &resolved, opts, cfg, model, &years);
    if cfg.sensitivity {
        // tornado: same seeds, one assumption stressed at a time
        let mut vol_model = model.clone();
        for c in vol_model.crops.values_mut() {
            c.vol = (c.vol * 1.5).min(0.65);
        }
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
    let from = cfg.from_year.min(cfg.to_year);
    let to = cfg.to_year.max(from);
    let years: Vec<i32> = (from..=to).collect();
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
            let rot = ResolvedRotation {
                steps: vec![RotationStep::new(cid, false)],
                crops: vec![scrop],
            };
            let carry = crate::rotation::PhaseCarry {
                rotation_factor: 1.0,
                cost_delta_usd_ha: 0.0,
                water_delta_fill: 0.0,
            };
            let jobs: Vec<ClimateKey> = ki.keys.clone();
            let setups: Vec<SeasonJob> = par_map(&jobs, |&(hi, tb, pb, shape, cb)| {
                let (d_t, d_p) = (f64::from(tb) / 2.0, f64::from(pb) / 25.0);
                let mut o = SimOptions {
                    co2_ppm: Some(f64::from(cb) * 25.0),
                    ..opts.clone()
                };
                if shape == usize::MAX {
                    o.d_t = d_t;
                    o.d_p = d_p;
                    o.monthly = None;
                } else {
                    o.d_t = 0.0;
                    o.d_p = 0.0;
                    o.monthly = Some(sc.shapes[shape].scaled_to(d_t, d_p));
                }
                let w = farm.weather_by_year.get(&farm.record_years[hi]);
                let base = w.map_or(0.0, |w| {
                    let gwet = farm.year_mean_gwet_anomaly(w);
                    start_fill_base(farm, w.off_season_precip_shifted(&o), gwet, &carry)
                });
                SeasonJob { s: 0, w, o, base }
            });
            let knots: Vec<OnceLock<(f64, f64, f64)>> =
                (0..jobs.len() * N_KNOTS).map(|_| OnceLock::new()).collect();
            let run = |job: usize, init: f64| -> (f64, f64, f64) {
                let sj = &setups[job];
                let Some(w) = sj.w else {
                    return (0.0, 0.0, FIRST_FILL);
                };
                let ctx = CarryOverContext {
                    initial_fill: init,
                    rotation_factor: 1.0,
                    cost_delta_usd_ha: 0.0,
                };
                let r = simulate_season_ctx(farm, rot.crops[0], w, &sj.o, false, ctx);
                (r.yield_t_ha, r.cost, r.ending_fill_fraction)
            };
            let season = |job: usize, prev_fill: f64| -> (f64, f64, f64) {
                if cfg.soil_memory {
                    let init = start_fill_from_base(prev_fill, setups[job].base);
                    interp_knots(
                        |j| {
                            *knots[job * N_KNOTS + j]
                                .get_or_init(|| run(job, START_FILL_MIN + j as f64 * KNOT_STEP))
                        },
                        init,
                    )
                } else {
                    *knots[job * N_KNOTS]
                        .get_or_init(|| run(job, start_fill_from_base(FIRST_FILL, setups[job].base)))
                }
            };
            let start_fill = cfg
                .initial_soil_fill
                .map_or(FIRST_FILL, |f| f.clamp(START_FILL_MIN, START_FILL_MAX));
            let idx: Vec<usize> = (0..n_paths).collect();
            let rows: Vec<(Vec<f64>, Vec<f64>, Vec<f64>)> = par_map(&idx, |&pi| {
                let mut fill = start_fill;
                let mut ys = vec![0.0; ny];
                let mut cs = vec![0.0; ny];
                let mut ef = vec![start_fill; ny];
                for t in 0..ny {
                    let id = ki.ids[pi * ny + t] as usize;
                    let (y, c, end) = season(id, fill);
                    ys[t] = y;
                    cs[t] = c;
                    fill = end;
                    ef[t] = end;
                }
                (ys, cs, ef)
            });
            let mut yields = Vec::with_capacity(n_scenarios);
            let mut costs = Vec::with_capacity(n_scenarios);
            let mut end_fills = Vec::with_capacity(n_scenarios);
            for (y, c, ef) in rows {
                yields.extend(y);
                costs.extend(c);
                end_fills.extend(ef);
            }
            let sp = SeasonPaths {
                k: 1,
                n_years: ny,
                yields,
                costs,
                end_fills,
            };
            let cidx = [crop_index(scrop.id)];
            let yv = [if cfg.variance_calibration {
                farm.meta.yield_var.get(scrop.id).copied().unwrap_or(1.0)
            } else {
                1.0
            }];
            let lc = ledger::LedgerCfg {
                crop_idx: &cidx,
                yield_var: &yv,
                tech_trend_yr: cfg.tech_trend_yr,
                subsidy_usd_ha: cfg.subsidy_usd_ha,
                land_rent_usd_ha: cfg.land_rent_usd_ha,
                forward_share: cfg.forward_share,
                coverage: cfg.insurance_coverage,
                revenue: cfg.insurance_type != "yield",
                load: cfg.insurance_load,
                state_share: cfg.insurance_subsidy,
                attribution: false,
                path_w: &pw,
            };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prepare_farm_json;

    fn iowa() -> PreparedFarm {
        let p = format!(
            "{}/../../apps/web/public/data/mock/farms/iowa.json",
            env!("CARGO_MANIFEST_DIR")
        );
        prepare_farm_json(&std::fs::read_to_string(p).expect("mock pack")).expect("prepare")
    }

    fn rot(c: &[&str]) -> Vec<RotationStep> {
        c.iter().map(|s| RotationStep::new(*s, false)).collect()
    }

    fn cfg(paths: usize) -> QuantConfig {
        QuantConfig {
            paths,
            from_year: 2026,
            to_year: 2045,
            ..Default::default()
        }
    }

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
    fn stationary_bootstrap_has_geometric_blocks_and_never_wraps() {
        let mut rng = ChaCha8Rng::seed_from_u64(5);
        let (mut runs, mut blocks) = (0usize, 0usize);
        for _ in 0..4000 {
            let b = stationary_bootstrap(&mut rng, 25, 25, 3.0);
            assert!(b.iter().all(|&i| i < 25));
            blocks += 1;
            for w in b.windows(2) {
                if w[1] == w[0] + 1 {
                    runs += 1;
                } else {
                    blocks += 1;
                }
            }
        }
        let mean_block = (runs + blocks) as f64 / blocks as f64;
        assert!((2.3..3.4).contains(&mean_block), "mean block {mean_block}");
        // a block ending at the last year restarts instead of wrapping to year 0
        let b = stationary_bootstrap(&mut ChaCha8Rng::seed_from_u64(9), 3, 400, 50.0);
        assert!(b.iter().all(|&i| i < 3));
        assert!(b
            .windows(2)
            .all(|w| w[1] == w[0] + 1 || w[0] == 2 || w[1] < 3));
    }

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

    fn real(id: &str) -> PreparedFarm {
        let p = format!(
            "{}/../../apps/web/public/data/farms/{id}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        prepare_farm_json(&std::fs::read_to_string(p).expect("real pack")).expect("prepare")
    }

    fn one(f: &PreparedFarm, r: &[&str], c: &QuantConfig) -> QuantResult {
        quant_simulate(f, &[rot(r)], &SimOptions::default(), c, None)
            .unwrap()
            .remove(0)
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
                gcm_weighting: "equal".into(),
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
        let c = QuantConfig {
            paths: 3000,
            ssp: "ssp585".into(),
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
                insurance_type: "yield".into(),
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
        // Run across 12 independent seeds to measure true empirical RMSE of mean_annual & cvar95
        let run_mode = |mode: &str| -> (Vec<f64>, Vec<f64>, Vec<f64>) {
            let (mut means, mut cvars, mut ses) = (vec![], vec![], vec![]);
            for s in 1u64..=12 {
                let c = QuantConfig {
                    paths: 1280, // 4 complete 64-pt Owen-Sobol replicates x 5 GCMs
                    seed: 1000 + s * 17,
                    rng_mode: mode.into(),
                    ..cfg(1280)
                };
                let res = quant_simulate(&f, std::slice::from_ref(&r), &o, &c, None).unwrap();
                means.push(res[0].mean_annual);
                cvars.push(res[0].cvar95);
                ses.push(res[0].mc_se.mean_annual);
            }
            (means, cvars, ses)
        };
        let (m_prng, _, se_prng) = run_mode("prng");
        let (m_rqmc, _, se_rqmc) = run_mode("rqmc");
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
        assert!(ch.dscr_p50.unwrap() < cl.dscr_p50.unwrap(), "{ch:?} vs {cl:?}");
        assert!(ch.dscr_p10.unwrap() <= ch.dscr_p50.unwrap());
    }

    #[test]
    fn rapeseed_simulates_cleanly_in_fao56_canopy_and_quant() {
        let f = real("baragan");
        let yr = *f.record_years.last().unwrap();
        let s = crate::season::simulate_season(&f, "rapeseed", yr, &SimOptions::default(), false)
            .expect("fao56 rapeseed");
        assert!(s.yield_t_ha > 0.5 && s.yield_t_ha < 7.0, "fao56 rapeseed: {}", s.yield_t_ha);
        let c = crate::canopy::simulate(&f, "rapeseed", yr, &crate::canopy::CanopyOptions::default())
            .expect("canopy rapeseed");
        assert!(c.yield_t_ha > 0.5 && c.yield_t_ha < 8.0, "canopy rapeseed: {}", c.yield_t_ha);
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
}
