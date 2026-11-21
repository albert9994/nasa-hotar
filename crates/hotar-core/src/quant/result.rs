//! C3 `QuantResult` and its component DTOs.

use super::*;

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
