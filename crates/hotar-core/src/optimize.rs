//! Rotation optimizer and `pickThree` (C3).
//!
//! Candidates: the farmer's baseline, every single crop (± rye), every 2-crop and 3-crop cyclic rotation
//! without back-to-back repeats (± rye). Each is simulated today and under +2 °C / -20 % rain, run through
//! the rules and scored. All candidates see the same weather years (common random numbers by construction).
//!
//! The candidate set is complete: it is built directly from rotation-equivalence (necklace) classes, one per class, so
//! there is no cap and no dependence on the order of the crop pool. For a pool of `k` non-fallow crops plus `h` (0 or 1)
//! fallow it holds `2k + 4·C(k,2) + 2kh + 8·C(k,3) + 6·C(k,2)h` rotations (1068 for the 10-crop pool).

use crate::crops::{canonical_id, CROP_IDS};
use crate::quant::{quant_simulate, QuantModel};
use crate::rotation::{simulate_resolved, RotationResult};
use crate::rules::evaluate_rules;
use crate::score::{
    financial_risk_from_quant, normalize_weights, score_from_parts, scoring_quant_config,
};
use crate::stress::{STRESS_DP_FRAC, STRESS_DT_C};
use crate::{
    par_map, rotation_label, round1, round2, Constraints, PreparedFarm, ReasonCode,
    ResolvedRotation, Result, RotationStep, SimOptions, Weights,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Stage 2 of `optimize_ranked`: how many leading viable candidates are re-ranked on Monte Carlo futures ...
pub const TAIL_RERANK_TOP_N: usize = 10;
/// ... and how many shared futures that re-rank uses.
pub const TAIL_RERANK_PATHS: usize = 400;

/// C3 `RankedRotation`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedRotation {
    pub rot: Vec<RotationStep>,
    pub base: RotationResult,
    pub stress: RotationResult,
    pub score: f64,
    /// Sub-scores 0..100 (`profit`, `stability`, `soil`, `water` plus `climate`, `financialRisk`,
    /// `feasibility`) and the `base` / `rules` points of the score waterfall.
    pub parts: BTreeMap<String, f64>,
    pub viable: bool,
    /// Stage-2 tail risk on shared Monte Carlo futures (only for the candidates re-ranked by
    /// `rerank_by_tail_risk`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<TailRisk>,
    /// Rules that failed to run for this candidate (`"<rule id>: <error>"`); absent when every rule ran.
    #[serde(default, rename = "ruleErrors", skip_serializing_if = "Vec::is_empty")]
    pub rule_errors: Vec<String>,
}

/// Tail risk of a candidate rotation on the shared futures (2026-2045), $/ha in today's money.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailRisk {
    pub paths: usize,
    pub mean_annual: f64,
    pub cvar95: f64,
    pub p_ruin: f64,
    /// CVaR95 under the climate model that is worst for this rotation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worst_model_cvar95: Option<f64>,
}

/// C3 `PickResult`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PickResult {
    pub rot: Vec<RotationStep>,
    pub label: String,
    pub why: String,
    /// Structured form of `why` (`best_vs_baseline`, `best_score`, `drought_shield`, `soil_builder`) for i18n.
    #[serde(default, rename = "whyCode", skip_serializing_if = "Option::is_none")]
    pub why_code: Option<crate::ReasonCode>,
    pub base: RotationResult,
    pub stress: RotationResult,
}

fn key(rot: &[RotationStep]) -> String {
    rot.iter()
        .map(|s| format!("{}{}", s.crop, if s.cover { "+" } else { "" }))
        .collect::<Vec<_>>()
        .join("|")
}

/// Cyclic canonical form: `A-B-C == B-C-A == C-A-B`.
pub fn canonicalize_rotation(rot: &[RotationStep]) -> Vec<RotationStep> {
    let n = rot.len();
    (0..n.max(1))
        .map(|shift| {
            (0..n)
                .map(|i| rot[(i + shift) % n].clone())
                .collect::<Vec<_>>()
        })
        .min_by_key(|r| key(r))
        .unwrap_or_default()
}

/// Candidate rotations for a crop pool (canonical ids; unknown ids are an error).
///
/// One canonical (cyclic-minimum) representative per rotation-equivalence class, sorted by key, so the result does not
/// depend on the order of `pool`. Families: single crops (`a`, `a+`; never a bare-fallow monoculture), every unordered pair
/// with every cover pattern, and every 3-crop cycle (both cyclic orders) with no cover or exactly one covered step.
/// Fallow never carries a cover crop.
pub fn enumerate_candidates(pool: &[String]) -> Result<Vec<Vec<RotationStep>>> {
    let mut crops: Vec<&'static str> = Vec::new();
    for c in pool {
        let id = canonical_id(c)?;
        if !crops.contains(&id) {
            crops.push(id);
        }
    }
    if crops.is_empty() {
        crops = CROP_IDS.to_vec();
    }
    crops.sort_unstable();
    let st = |c: &str, cover: bool| RotationStep::new(c, cover);
    let mut out: Vec<Vec<RotationStep>> = Vec::new();

    for &a in crops.iter().filter(|&&c| c != "fallow") {
        out.push(vec![st(a, false)]);
        out.push(vec![st(a, true)]);
    }
    for (i, &a) in crops.iter().enumerate() {
        for &b in &crops[i + 1..] {
            for ca in [false, true] {
                for cb in [false, true] {
                    if (ca && a == "fallow") || (cb && b == "fallow") {
                        continue;
                    }
                    out.push(canonicalize_rotation(&[st(a, ca), st(b, cb)]));
                }
            }
        }
    }
    for (i, &a) in crops.iter().enumerate() {
        for (j, &b) in crops.iter().enumerate().skip(i + 1) {
            for &c in &crops[j + 1..] {
                // the two cyclic orders of a 3-set: a→b→c and a→c→b
                for order in [[a, b, c], [a, c, b]] {
                    out.push(canonicalize_rotation(&order.map(|x| st(x, false))));
                    for covered in 0..3 {
                        if order[covered] != "fallow" {
                            let mut steps = order.map(|x| st(x, false));
                            steps[covered].cover = true;
                            out.push(canonicalize_rotation(&steps));
                        }
                    }
                }
            }
        }
    }
    out.sort_by_cached_key(|r| key(r));
    debug_assert!(out.windows(2).all(|w| key(&w[0]) != key(&w[1])));
    Ok(out)
}

fn evaluate_candidate(
    farm: &PreparedFarm,
    rot: &[RotationStep],
    opts: &SimOptions,
    weights: &Weights,
    constraints: &Constraints,
) -> Option<RankedRotation> {
    let resolved = ResolvedRotation::new(rot).ok()?;
    let base = simulate_resolved(farm, &resolved, opts, None);
    let stress = simulate_resolved(
        farm,
        &resolved,
        &opts.shifted(STRESS_DT_C, STRESS_DP_FRAC),
        None,
    );
    let rules = evaluate_rules(farm, &resolved, opts, constraints);
    let score = score_from_parts(
        farm,
        &resolved.steps,
        opts,
        weights,
        &base,
        &stress,
        None,
        &rules,
        None,
    );
    let s = &score.subscores;
    let stability = 0.55 * f64::from(s.climate) + 0.45 * f64::from(s.financial_risk);
    let parts: BTreeMap<String, f64> = [
        ("profit", f64::from(s.profit)),
        ("stability", stability.round()),
        ("soil", f64::from(s.soil)),
        ("water", f64::from(s.water)),
        ("climate", f64::from(s.climate)),
        ("financialRisk", f64::from(s.financial_risk)),
        ("feasibility", f64::from(s.feasibility)),
        ("base", f64::from(score.base)),
        ("rules", f64::from(rules.total_delta)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let viable = rules.excluded_by.is_none() && rules.fits_budget && base.mean_net > opts.fail_net;
    Some(RankedRotation {
        rot: resolved.steps,
        base,
        stress,
        score: f64::from(score.score),
        parts,
        viable,
        tail: None,
        rule_errors: rules.rule_errors,
    })
}

/// Stage 1: ranks all candidate rotations deterministically (viable first, then by score). Unknown crop ids in `pool` / `baseline` are errors.
pub fn optimize(
    farm: &PreparedFarm,
    pool: &[String],
    opts: &SimOptions,
    weights: &Weights,
    baseline: &[RotationStep],
    constraints: &Constraints,
) -> Result<Vec<RankedRotation>> {
    let mut pool = pool.to_vec();
    if pool.is_empty() {
        pool = farm.meta.crop_pool.clone();
    }
    let mut candidates = enumerate_candidates(&pool)?;
    if !baseline.is_empty() {
        let canon = canonicalize_rotation(&ResolvedRotation::new(baseline)?.steps);
        if !candidates.iter().any(|c| key(c) == key(&canon)) {
            candidates.push(canon);
        }
    }
    let evaluated = par_map(&candidates, |rot| {
        evaluate_candidate(farm, rot, opts, weights, constraints)
    });
    let mut ranked: Vec<RankedRotation> = evaluated.into_iter().flatten().collect();
    ranked.sort_by(|a, b| {
        b.viable
            .cmp(&a.viable)
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| b.stress.mean_net.total_cmp(&a.stress.mean_net))
            .then_with(|| key(&a.rot).cmp(&key(&b.rot)))
    });
    Ok(ranked)
}

/// The optimizer as every front door (WASM, server, desktop) runs it: the deterministic screen of all candidates, then
/// the stage-2 tail-risk re-rank of the leaders (`TAIL_RERANK_TOP_N` candidates on `TAIL_RERANK_PATHS` shared futures).
/// `model` is the resolved C11 quant model (`None` = literature defaults).
pub fn optimize_ranked(
    farm: &PreparedFarm,
    pool: &[String],
    opts: &SimOptions,
    weights: &Weights,
    baseline: &[RotationStep],
    constraints: &Constraints,
    model: Option<&QuantModel>,
) -> Result<Vec<RankedRotation>> {
    let mut ranked = optimize(farm, pool, opts, weights, baseline, constraints)?;
    rerank_by_tail_risk(
        farm,
        &mut ranked,
        opts,
        weights,
        baseline,
        TAIL_RERANK_TOP_N,
        TAIL_RERANK_PATHS,
        model,
    )?;
    Ok(ranked)
}

/// Stage 2 of the optimizer: the `top_n` best viable candidates (and the baseline, if ranked) are re-evaluated on
/// `paths` shared Monte Carlo futures (common random numbers, so differences between candidates are not noise). Their
/// financial-risk sub-score is replaced by the stochastic one (CVaR95, P(ruin), bad-year odds), the score updated,
/// and the re-ranked block re-sorted. The deterministic screen stays the first stage (cheap, all candidates).
#[allow(clippy::too_many_arguments)]
pub fn rerank_by_tail_risk(
    farm: &PreparedFarm,
    ranked: &mut [RankedRotation],
    opts: &SimOptions,
    weights: &Weights,
    baseline: &[RotationStep],
    top_n: usize,
    paths: usize,
    model: Option<&QuantModel>,
) -> Result<()> {
    let base_key = key(&canonicalize_rotation(baseline));
    let mut idx: Vec<usize> = (0..ranked.len())
        .filter(|&i| ranked[i].viable)
        .take(top_n)
        .collect();
    if let Some(b) = ranked
        .iter()
        .position(|r| key(&canonicalize_rotation(&r.rot)) == base_key)
    {
        if !idx.contains(&b) {
            idx.push(b);
        }
    }
    if idx.is_empty() {
        return Ok(());
    }
    let rots: Vec<Vec<RotationStep>> = idx.iter().map(|&i| ranked[i].rot.clone()).collect();
    let cfg = scoring_quant_config(paths);
    let qs = quant_simulate(farm, &rots, opts, &cfg, model)?;
    let w = normalize_weights(weights)
        .get("financialRisk")
        .copied()
        .unwrap_or(0.0);
    for (&i, q) in idx.iter().zip(&qs) {
        let c = &mut ranked[i];
        let new_fin = f64::from(financial_risk_from_quant(q, opts.fail_net));
        let old_fin = c.parts.get("financialRisk").copied().unwrap_or(new_fin);
        c.score = (c.score + ((new_fin - old_fin) * w).round()).clamp(0.0, 100.0);
        c.parts.insert("financialRisk".into(), new_fin);
        let climate = c.parts.get("climate").copied().unwrap_or(0.0);
        c.parts.insert(
            "stability".into(),
            (0.55 * climate + 0.45 * new_fin).round(),
        );
        c.tail = Some(TailRisk {
            paths: cfg.paths,
            mean_annual: q.mean_annual,
            cvar95: q.cvar95,
            p_ruin: q.p_ruin,
            worst_model_cvar95: q.robust.as_ref().map(|r| r.worst_cvar95),
        });
    }
    // re-sort the leading block (viable first, then score, then the tail as a tie-break)
    let end = idx.iter().copied().max().unwrap_or(0) + 1;
    ranked[..end].sort_by(|a, b| {
        b.viable
            .cmp(&a.viable)
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| {
                let (ta, tb) = (
                    a.tail.as_ref().map_or(f64::MIN, |t| t.cvar95),
                    b.tail.as_ref().map_or(f64::MIN, |t| t.cvar95),
                );
                tb.total_cmp(&ta)
            })
            .then_with(|| key(&a.rot).cmp(&key(&b.rot)))
    });
    Ok(())
}

/// Best balance / Drought shield / Soil builder, distinct from each other and from the baseline.
pub fn pick_three(ranked: &[RankedRotation], baseline: &[RotationStep]) -> Vec<PickResult> {
    let base_key = key(&canonicalize_rotation(baseline));
    let same_as_baseline = |r: &&RankedRotation| key(&canonicalize_rotation(&r.rot)) == base_key;
    let baseline_cand = ranked.iter().find(same_as_baseline);

    let viable: Vec<&RankedRotation> = ranked
        .iter()
        .filter(|r| r.viable && !same_as_baseline(r))
        .collect();
    let pool: Vec<&RankedRotation> = if viable.len() >= 3 {
        viable
    } else {
        ranked.iter().filter(|r| !same_as_baseline(r)).collect()
    };
    if pool.is_empty() {
        return Vec::new();
    }

    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut picks = Vec::with_capacity(3);

    let best = pool.first().copied();
    if let Some(c) = best {
        used.insert(key(&c.rot));
        picks.push(build_pick(c, baseline_cand, "Best balance"));
    }
    let drought = pool
        .iter()
        .copied()
        .filter(|c| !used.contains(&key(&c.rot)))
        .min_by(|a, b| {
            a.stress
                .p_fail
                .total_cmp(&b.stress.p_fail)
                .then_with(|| b.stress.mean_net.total_cmp(&a.stress.mean_net))
        });
    if let Some(c) = drought {
        used.insert(key(&c.rot));
        picks.push(build_pick(c, baseline_cand, "Drought shield"));
    }
    let soil = pool
        .iter()
        .copied()
        .filter(|c| !used.contains(&key(&c.rot)))
        .max_by(|a, b| {
            let sa = a.base.soil_score + a.base.soc_change_pct * 20.0;
            let sb = b.base.soil_score + b.base.soc_change_pct * 20.0;
            sa.total_cmp(&sb)
        });
    if let Some(c) = soil {
        picks.push(build_pick(c, baseline_cand, "Soil builder"));
    }
    picks
}

fn build_pick(c: &RankedRotation, baseline: Option<&RankedRotation>, label: &str) -> PickResult {
    let name = rotation_label(&c.rot);
    let n_years = c.base.years.len().max(1);
    let (why, why_code) = match label {
        "Best balance" => match baseline {
            Some(b) => (
                format!(
                    "{name}: {:+.0} $/ha vs your rotation, {}/{} bad years under +2 °C and 20 % less rain, soil score {:.0}",
                    round1(c.base.mean_net - b.base.mean_net),
                    c.stress.fails,
                    n_years,
                    c.base.soil_score
                ),
                ReasonCode::new(
                    "best_vs_baseline",
                    &[
                        ("deltaNet", round1(c.base.mean_net - b.base.mean_net).into()),
                        ("fails", c.stress.fails.into()),
                        ("years", n_years.into()),
                        ("soil", c.base.soil_score.round().into()),
                    ],
                ),
            ),
            None => (
                format!(
                    "{name}: highest overall score for your priorities ({:.0}/100)",
                    c.score
                ),
                ReasonCode::new("best_score", &[("score", c.score.round().into())]),
            ),
        },
        "Drought shield" => (
            format!(
                "{name}: only {}/{} bad years at +2 °C and 20 % less rain (stress net {:.0} $/ha)",
                c.stress.fails, n_years, c.stress.mean_net
            ),
            ReasonCode::new(
                "drought_shield",
                &[
                    ("fails", c.stress.fails.into()),
                    ("years", n_years.into()),
                    ("stressNet", c.stress.mean_net.round().into()),
                ],
            ),
        ),
        _ => (
            format!(
                "{name}: soil score {:.0}/100 ({:+.2} %/yr soil carbon, {:.2} t/ha/yr erosion)",
                c.base.soil_score, c.base.soc_change_pct, c.base.erosion
            ),
            ReasonCode::new(
                "soil_builder",
                &[
                    ("soil", c.base.soil_score.round().into()),
                    ("carbonPct", round2(c.base.soc_change_pct).into()),
                    ("erosion", round2(c.base.erosion).into()),
                ],
            ),
        ),
    };
    PickResult {
        rot: c.rot.clone(),
        label: label.to_string(),
        why,
        why_code: Some(why_code),
        base: c.base.clone(),
        stress: c.stress.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_are_canonical_and_unique() {
        let pool: Vec<String> = ["maize", "soybean", "wheat"].map(String::from).to_vec();
        let c = enumerate_candidates(&pool).unwrap();
        let keys: BTreeSet<_> = c.iter().map(|r| key(r)).collect();
        assert_eq!(keys.len(), c.len());
        // single crops are present
        assert!(c
            .iter()
            .any(|r| r.len() == 1 && r[0].crop == "maize" && !r[0].cover));
        // no back-to-back repeats in 2/3-crop rotations
        for r in c.iter().filter(|r| r.len() > 1) {
            for i in 0..r.len() {
                assert_ne!(r[i].crop, r[(i + 1) % r.len()].crop);
            }
        }
    }

    #[test]
    fn unknown_pool_crop_is_an_error() {
        assert!(enumerate_candidates(&["quinoa".to_string()]).is_err());
    }
}
