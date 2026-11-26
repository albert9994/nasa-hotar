//! C11 market-model parameters (`quant_params.json`) and the literature fallback.

use super::*;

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
    /// Bootstrap replicates of `(vol, reversion)` from the calibration (parameter uncertainty of the 31-36 annual
    /// observations). `None` = the point estimates are used as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draws: Option<ParamDraws>,
    /// Where the market stood at the end of the calibration data: `ln(last price / mean of the last ten years)` of
    /// the crop's own series in year [`Self::last_year`]. Year 1 of every path starts from it (decayed toward the
    /// mean by `phi` per year between `last_year` and the year before `fromYear`) unless a live spot price is given.
    /// `None` = start from the stationary law (today's price unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_dev: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_year: Option<i32>,
}

/// Bootstrap replicates of a crop's OU parameters: replicate `i` is `(vol[i], reversion[i])`. Replicate `b` of every
/// crop comes from the same resampled years, so drawing one index per path keeps the crops' joint estimation error.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParamDraws {
    #[serde(default)]
    pub vol: Vec<f64>,
    #[serde(default)]
    pub reversion: Vec<f64>,
}

impl ParamDraws {
    /// Number of complete `(vol, reversion)` replicates.
    pub fn len(&self) -> usize {
        self.vol.len().min(self.reversion.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
pub(super) fn d_vol() -> f64 {
    0.25
}
pub(super) fn d_rev() -> f64 {
    0.50
}
pub(super) fn d_ycorr() -> f64 {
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
pub(super) fn d_drift() -> f64 {
    0.03
}
pub(super) fn d_cvol() -> f64 {
    0.06
}
pub(super) fn d_jprob() -> f64 {
    0.05
}
pub(super) fn d_jsize() -> f64 {
    0.40
}
pub(super) fn d_jpersist() -> f64 {
    0.80
}
pub(super) fn d_cost_rev() -> f64 {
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
        let v: serde_json::Value = serde_json::from_str(json)
            .map_err(|e| EngineError::Data(format!("quant params: {e}")))?;
        crate::check_schema_version(v.get("schemaVersion"), "quant params")?;
        let mut m: QuantModel = serde_json::from_value(v)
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

    /// Number of bootstrap replicates available to every crop that carries any (0 = none: point estimates).
    pub fn n_draws(&self) -> usize {
        self.crops
            .values()
            .filter_map(|c| c.draws.as_ref())
            .map(ParamDraws::len)
            .filter(|&n| n > 0)
            .min()
            .unwrap_or(0)
    }

    /// Multiplies every crop's price volatility (and its bootstrap replicates) by `f`, capped at 0.65.
    pub fn scale_price_vol(&mut self, f: f64) {
        for c in self.crops.values_mut() {
            c.vol = (c.vol * f).min(0.65);
            if let Some(d) = c.draws.as_mut() {
                for v in &mut d.vol {
                    *v = (*v * f).min(0.65);
                }
            }
        }
    }
}

/// The calibrated market model shipped with the app (`apps/web/public/data/quant_params.json`, written by
/// `pipeline/quant/calibrate.py`), embedded at compile time so the engine's defaults and the file can never differ.
pub const QUANT_PARAMS_JSON: &str =
    include_str!("../../../../apps/web/public/data/quant_params.json");

/// Defaults when no model is passed: the measured calibration (World Bank Pink Sheet real annual prices, see
/// `docs/SCIENCE.md`), i.e. exactly `quant_params.json`.
pub fn default_quant_model() -> QuantModel {
    static MODEL: once_cell::sync::Lazy<QuantModel> = once_cell::sync::Lazy::new(|| {
        QuantModel::from_json(QUANT_PARAMS_JSON).unwrap_or_else(|_| literature_quant_model())
    });
    MODEL.clone()
}

/// Literature fallback (FAO GIEWS / World Bank ranges) for crops or pairs missing from a parameter file.
pub(super) fn literature_quant_model() -> QuantModel {
    let c = |price_mean, vol, reversion, yield_corr| CropQuantParam {
        price_mean,
        vol,
        reversion,
        yield_corr,
        draws: None,
        last_dev: None,
        last_year: None,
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
