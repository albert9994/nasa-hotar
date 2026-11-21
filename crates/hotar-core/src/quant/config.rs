//! C3 `QuantParams`: the configuration of a Monte Carlo run and its typed knobs.

use super::*;

/// Sampling mode of the Monte Carlo (`rngMode`): `"rqmc"` (default) or `"prng"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RngMode {
    /// Owen-scrambled Sobol' per GCM stratum.
    #[default]
    Rqmc,
    /// Plain ChaCha8.
    Prng,
}

/// How the GCMs of the pack are weighted (`gcmWeighting`): `"tcr"` (default) or `"equal"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GcmWeighting {
    /// AR6 TCR likelihood weights.
    #[default]
    Tcr,
    /// One model, one vote.
    Equal,
}

/// Insurance product (`insuranceType`): `"revenue"` (default, with harvest-price option) or `"yield"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InsuranceType {
    #[default]
    Revenue,
    Yield,
}

/// Emission scenario (`ssp`): `"ssp126"`, `"ssp245"` (default), `"ssp370"` or `"ssp585"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ssp {
    Ssp126,
    #[default]
    Ssp245,
    Ssp370,
    Ssp585,
}

impl Ssp {
    /// The scenario key used by the pack (`scenarios.<key>`) and the `&str` climate / CO2 APIs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Ssp::Ssp126 => "ssp126",
            Ssp::Ssp245 => "ssp245",
            Ssp::Ssp370 => "ssp370",
            Ssp::Ssp585 => "ssp585",
        }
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
    #[serde(default)]
    pub ssp: Ssp,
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
    #[serde(default)]
    pub gcm_weighting: GcmWeighting,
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
    #[serde(default)]
    pub insurance_type: InsuranceType,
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
    #[serde(default)]
    pub rng_mode: RngMode,
    /// Under RQMC with fewer than 4 complete Owen-scrambled replicates (`paths < 4 x 64 x n_models`), the batch means
    /// of one net are not independent and understate the error: report `mcSe` from 8 independent re-randomisations
    /// instead (about twice the work of such a run; default true). `false` keeps the batch means.
    #[serde(default = "d_true")]
    pub mc_se_rerandomise: bool,
    /// Draw one bootstrap replicate of the price-model parameters (`draws` of `quant_params.json`) per path, so the
    /// risk outputs include the estimation uncertainty of the 31-36 annual observations. Default true; models without
    /// `draws` (and `false`) use the point estimates, exactly as before.
    #[serde(default = "d_true")]
    pub param_uncertainty: bool,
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
pub(super) fn d_discount() -> f64 {
    0.06
}
pub(super) fn d_lambda() -> f64 {
    0.5
}
pub(super) fn d_switch_cost() -> f64 {
    40.0
}
pub(super) fn d_credit_rate() -> f64 {
    0.08
}
pub(super) fn d_ins_subsidy() -> f64 {
    0.5
}
pub(super) fn d_ins_load() -> f64 {
    0.10
}
pub(super) fn d_paths() -> usize {
    1000
}
pub(super) fn d_from() -> i32 {
    2026
}
pub(super) fn d_to() -> i32 {
    2050
}
pub(super) fn d_cash() -> f64 {
    500.0
}
pub(super) fn d_seed() -> u64 {
    42
}
pub(super) fn d_true() -> bool {
    true
}
pub(super) fn d_block() -> f64 {
    3.0
}
pub(super) fn d_nu() -> f64 {
    5.0
}
impl Default for QuantConfig {
    fn default() -> Self {
        Self {
            paths: d_paths(),
            from_year: d_from(),
            to_year: d_to(),
            ssp: Ssp::default(),
            cash_reserve: d_cash(),
            seed: d_seed(),
            debt_service: 0.0,
            living_cost: 0.0,
            sensitivity: false,
            co2: true,
            real: true,
            block_years: d_block(),
            t_df: d_nu(),
            gcm_weighting: GcmWeighting::default(),
            soil_memory: true,
            credit_limit: 0.0,
            credit_rate: d_credit_rate(),
            insurance_coverage: 0.0,
            insurance_type: InsuranceType::default(),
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
            rng_mode: RngMode::default(),
            param_uncertainty: true,
            mc_se_rerandomise: true,
            land_rent_usd_ha: 0.0,
            forward_share: 0.0,
            spot_prices: HashMap::new(),
            initial_soil_fill: None,
        }
    }
}
