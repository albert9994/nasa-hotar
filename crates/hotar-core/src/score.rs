//! Hybrid Hotar Score (C12): simulator + risk + rules + data confidence. The score is fully deterministic; an LLM
//! may attach a bounded *advisory* note (`ScoreResult::llm`) that is shown next to the score and never changes it.

use crate::quant::{quant_simulate, QuantConfig, QuantResult};
use crate::rotation::{simulate_resolved, RotationResult};
use crate::rules::{evaluate_rules, RuleHit, RulesEvaluation};
use crate::stress::{adaptation_margin_with, STRESS_DP_FRAC, STRESS_DT_C};
use crate::{
    round3, Constraints, PreparedFarm, ResolvedRotation, Result, RotationStep, SimOptions, Weights,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The six 0..=100 sub-scores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscores {
    pub climate: i32,
    pub financial_risk: i32,
    pub profit: i32,
    pub soil: i32,
    pub water: i32,
    pub feasibility: i32,
}

/// Bounded qualitative note proposed by the LLM (C12): `delta` must be within ±10 with a reason. It is advisory: it is
/// reported next to the score but never added to it (the lender-facing 0-100 number is reproducible from the inputs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmAdjustment {
    #[serde(alias = "adjust")]
    pub delta: i32,
    pub reason: String,
    #[serde(default = "medium")]
    pub confidence: String,
}

fn medium() -> String {
    "medium".to_string()
}

impl LlmAdjustment {
    /// Out of `[-10, 10]` or no justification -> `delta = 0`.
    pub fn validated(mut self) -> Self {
        if !(-10..=10).contains(&self.delta) || self.reason.trim().is_empty() {
            self.delta = 0;
            if self.reason.trim().is_empty() {
                self.reason = "adjustment reset to 0 (missing justification)".to_string();
            }
        }
        let c = self.confidence.to_lowercase();
        self.confidence = if matches!(c.as_str(), "low" | "medium" | "high") {
            c
        } else {
            medium()
        };
        self
    }

    /// Parses raw LLM JSON; anything malformed is a neutral adjustment (never an error).
    pub fn from_json(raw: &str) -> Option<Self> {
        serde_json::from_str::<LlmAdjustment>(raw)
            .ok()
            .map(LlmAdjustment::validated)
    }
}

/// C12 `ScoreResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreResult {
    pub rotation: String,
    pub score: i32,
    pub confidence: String,
    pub subscores: Subscores,
    pub weights: BTreeMap<String, f64>,
    pub base: i32,
    pub rules: Vec<RuleHit>,
    pub excluded_by: Option<String>,
    /// Advisory note from the model (never changes `score`; the `llm` waterfall step is always 0).
    pub llm: Option<LlmAdjustment>,
    pub waterfall: Vec<(String, i32)>,
    /// Rules that failed to run for this rotation (`"<rule id>: <error>"`); absent when all rules ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Splits the four UI priority sliders into the six score weights (sum to 1).
pub fn normalize_weights(p: &Weights) -> BTreeMap<String, f64> {
    let stab = p.stability.max(0.1);
    let prof = p.profit.max(0.1);
    let soil = p.soil.max(0.1);
    let water = p.water.max(0.1);
    // stability = physical climate resilience (55 %) + financial tail risk (45 %); 5 % is reserved for feasibility
    let raw = [
        ("climate", stab * 0.55),
        ("financialRisk", stab * 0.45),
        ("profit", prof),
        ("soil", soil),
        ("water", water * 0.5),
    ];
    let sum: f64 = raw.iter().map(|(_, v)| v).sum::<f64>().max(1e-3);
    let mut out: BTreeMap<String, f64> = raw
        .iter()
        .map(|(k, v)| ((*k).to_string(), round3(v * 0.95 / sum)))
        .collect();
    out.insert("feasibility".to_string(), 0.05);
    out
}

/// `low` / `medium` / `high` from how many real data layers the pack carries.
pub fn data_confidence(farm: &PreparedFarm) -> String {
    let signals = 1 // daily weather is always real (prepare_farm refuses packs without it)
        + usize::from(farm.soil.has_observed_soil)
        + usize::from(farm.has_ndvi)
        + usize::from(farm.has_scenarios);
    match signals {
        4 => "high",
        2..=3 => "medium",
        _ => "low",
    }
    .to_string()
}

/// Score from precomputed simulations (the optimizer already has them).
#[allow(clippy::too_many_arguments)]
pub fn score_from_parts(
    farm: &PreparedFarm,
    rotation: &[RotationStep],
    opts: &SimOptions,
    priorities: &Weights,
    base: &RotationResult,
    stress: &RotationResult,
    margin_dt: Option<f64>,
    rules: &RulesEvaluation,
    llm: Option<LlmAdjustment>,
) -> ScoreResult {
    let stress_survival = (1.0 - stress.p_fail).clamp(0.0, 1.0) * 70.0;
    let margin_bonus = margin_dt
        .unwrap_or_else(|| ((1.0 - stress.p_fail) * 3.5).clamp(0.0, 6.0))
        .clamp(0.0, 6.0)
        * 5.0;
    let climate = (stress_survival + margin_bonus).round().clamp(0.0, 100.0) as i32;

    let today_survival = (1.0 - base.p_fail).clamp(0.0, 1.0) * 60.0;
    let cushion = ((base.min_net - opts.fail_net + 250.0) / 600.0).clamp(0.0, 1.0) * 40.0;
    let financial_risk = (today_survival + cushion).round().clamp(0.0, 100.0) as i32;

    let profit = (30.0 + (base.mean_net / 650.0) * 65.0)
        .round()
        .clamp(0.0, 100.0) as i32;
    let soil = base.soil_score.round().clamp(0.0, 100.0) as i32;
    let water = (100.0 - ((base.water_use - 200.0).max(0.0) / 420.0) * 65.0)
        .round()
        .clamp(10.0, 100.0) as i32;

    let mut feasibility = 95;
    if !rules.fits_budget {
        feasibility -= 45;
    }
    feasibility -= (rules.missing_equipment.len() as i32) * 25;
    if rules.excluded_by.is_some() {
        feasibility = feasibility.min(35);
    }
    let subscores = Subscores {
        climate,
        financial_risk,
        profit,
        soil,
        water,
        feasibility: feasibility.clamp(0, 100),
    };

    let weights = normalize_weights(priorities);
    let w = |k: &str| weights.get(k).copied().unwrap_or(0.0);
    let weighted = f64::from(subscores.climate) * w("climate")
        + f64::from(subscores.financial_risk) * w("financialRisk")
        + f64::from(subscores.profit) * w("profit")
        + f64::from(subscores.soil) * w("soil")
        + f64::from(subscores.water) * w("water")
        + f64::from(subscores.feasibility) * w("feasibility");
    let base_score = weighted.round().clamp(0.0, 100.0) as i32;

    // the LLM note is advisory: validated and reported, never part of the score
    let llm = llm.map(LlmAdjustment::validated);
    let final_score = (base_score + rules.total_delta).clamp(0, 100);

    ScoreResult {
        rotation: crate::rotation_label(rotation),
        score: final_score,
        confidence: data_confidence(farm),
        subscores,
        weights,
        base: base_score,
        rules: rules.rules.clone(),
        excluded_by: rules.excluded_by.clone(),
        llm,
        waterfall: vec![
            ("base".to_string(), base_score),
            ("rules".to_string(), rules.total_delta),
            ("llm".to_string(), 0),
            ("final".to_string(), final_score),
        ],
        warnings: rules.rule_errors.clone(),
    }
}

/// Financial-risk sub-score (0..100) from the Monte Carlo futures, the stochastic counterpart of the deterministic
/// one in `score_from_parts`: 40 points for survival (1 - P(ruin)), 20 for the share of good years, 40 for the tail
/// cushion (CVaR95 against the bad-year line, the role `min_net` plays in the deterministic version).
pub fn financial_risk_from_quant(q: &QuantResult, fail_net: f64) -> i32 {
    let survival = (1.0 - q.p_ruin).clamp(0.0, 1.0) * 40.0;
    let p_bad = q.p_bad_year.iter().sum::<f64>() / q.p_bad_year.len().max(1) as f64;
    let good = (1.0 - p_bad).clamp(0.0, 1.0) * 20.0;
    let cushion = ((q.cvar95 - fail_net + 250.0) / 600.0).clamp(0.0, 1.0) * 40.0;
    (survival + good + cushion).round().clamp(0.0, 100.0) as i32
}

/// Replaces the deterministic financial-risk sub-score of `score` by the Monte Carlo one and updates the weighted
/// base score and the final score (rules and LLM deltas unchanged).
pub fn apply_quant_financial_risk(score: &mut ScoreResult, q: &QuantResult, fail_net: f64) {
    let new_fin = financial_risk_from_quant(q, fail_net);
    let w = score.weights.get("financialRisk").copied().unwrap_or(0.0);
    let delta = (f64::from(new_fin) - f64::from(score.subscores.financial_risk)) * w;
    score.subscores.financial_risk = new_fin;
    let base = (f64::from(score.base) + delta).round().clamp(0.0, 100.0) as i32;
    let shift = base - score.base;
    score.base = base;
    score.score = (score.score + shift).clamp(0, 100);
    for (k, v) in &mut score.waterfall {
        match k.as_str() {
            "base" => *v = base,
            "final" => *v = score.score,
            _ => {}
        }
    }
}

/// Monte Carlo settings used by the score and the optimizer's stage 2 (2026-2045, shared futures).
pub fn scoring_quant_config(paths: usize) -> QuantConfig {
    QuantConfig {
        paths,
        from_year: 2026,
        to_year: 2045,
        attribution: false,
        // internal runs (score, optimizer stage 2) never read the standard errors, so skip the 8 independent re-runs
        mc_se_rerandomise: false,
        ..Default::default()
    }
}

/// C12 score of one rotation (runs today, +2 °C / -20 % rain, the adaptation margin and the rules). `llm` is attached
/// as an advisory note and does not move the score.
pub fn compute_score(
    farm: &PreparedFarm,
    rotation: &[RotationStep],
    opts: &SimOptions,
    priorities: &Weights,
    constraints: &Constraints,
    llm: Option<LlmAdjustment>,
) -> Result<ScoreResult> {
    let rot = ResolvedRotation::new(rotation)?;
    let sim = |o: &SimOptions| simulate_resolved(farm, &rot, o, None);
    let base = sim(opts);
    let stress = sim(&opts.shifted(STRESS_DT_C, STRESS_DP_FRAC));
    let margin = adaptation_margin_with(opts, &sim);
    let rules = evaluate_rules(farm, &rot, opts, constraints);
    let mut score = score_from_parts(
        farm,
        &rot.steps,
        opts,
        priorities,
        &base,
        &stress,
        Some(margin.d_t),
        &rules,
        llm,
    );
    // C12 financial risk from the futures (CVaR95, P(ruin)), not only from the 25 record years
    if let Ok(q) = quant_simulate(
        farm,
        std::slice::from_ref(&rot.steps),
        opts,
        &scoring_quant_config(500),
        None,
    ) {
        if let Some(q) = q.first() {
            apply_quant_financial_risk(&mut score, q, opts.fail_net);
        }
    }
    Ok(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llm_adjustment_is_bounded() {
        let bad = LlmAdjustment {
            delta: 25,
            reason: "boost".into(),
            confidence: "HIGH".into(),
        }
        .validated();
        assert_eq!((bad.delta, bad.confidence.as_str()), (0, "high"));
        let empty = LlmAdjustment {
            delta: 4,
            reason: "  ".into(),
            confidence: "x".into(),
        }
        .validated();
        assert_eq!(empty.delta, 0);
        assert!(LlmAdjustment::from_json("not json").is_none());
    }

    #[test]
    fn llm_note_is_advisory_and_never_moves_the_score() {
        let farm = crate::prepare_farm_json(include_str!(
            "../../../apps/web/public/data/mock/farms/iowa.json"
        ))
        .unwrap();
        let rot = [
            RotationStep::new("maize", false),
            RotationStep::new("soybean", false),
        ];
        let run = |llm| {
            compute_score(
                &farm,
                &rot,
                &SimOptions::default(),
                &Weights::default(),
                &Constraints::default(),
                llm,
            )
            .unwrap()
        };
        let plain = run(None);
        let note = LlmAdjustment {
            delta: 9,
            reason: "x".into(),
            confidence: "high".into(),
        };
        let with = run(Some(note.clone()));
        assert_eq!(with.score, plain.score);
        assert_eq!(with.waterfall, plain.waterfall);
        assert_eq!(with.waterfall[2], ("llm".to_string(), 0));
        assert_eq!(with.llm, Some(note));
        assert_eq!(plain.llm, None);
    }

    #[test]
    fn weights_sum_to_one() {
        let w = normalize_weights(&Weights::default());
        let s: f64 = w.values().sum();
        assert!((s - 1.0).abs() < 0.01, "{s}");
        assert_eq!(w.len(), 6);
    }
}
