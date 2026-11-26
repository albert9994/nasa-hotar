//! Adaptation roadmap: *when* should the farm change rotation?
//!
//! Policies are evaluated on the same simulated futures as the rotations themselves (common random numbers), so the
//! differences between "keep", "switch in year Y" and "switch when a trigger fires" are never sampling noise. This is
//! simulation-based policy search (a direct, transparent alternative to dynamic programming over discretised states,
//! Powell 2011 ch. 7): every candidate policy is an explicit rule a farmer can follow, and its score is computed on
//! paths that keep the full detail of the engine (soil memory, prices, costs, insurance, credit).
//!
//! Policies, for every alternative rotation `A`:
//! * `keep` - the current rotation all along;
//! * `static` - `A` from the first year;
//! * `switchAt` - switch to `A` in year `Y` (every other year of the horizon);
//! * `switchWhenCash` - switch the year after cash falls below a threshold (share of the starting reserve);
//! * `switchAfterBadYears` - switch the year after `k` bad years in the last 5 (the farmer's own failure rule).
//!
//! Every change of rotation (including `static`) costs `switch_cost` $/ha once (equipment, learning, marketing).
//! On a mid-horizon switch (`t > 0`), the first transition year carries over the prior rotation's realized ending
//! soil-water fill and APH loss history (`TransitionState`), avoiding unrealistic teleportation onto the alternative's
//! standalone path.
//! Score: `(1 - λ) mean + λ CVaR95` of annual income (λ = risk aversion, 0.5 by default; Rockafellar & Uryasev 2000
//! mean-CVaR), with path-years discounted at a real rate (default 6 %), reported with P(ruin). The value of
//! flexibility is cross-fitted (Chernozhukov et al. 2018 style sample splitting): rules are chosen on half of the
//! futures and scored on the other half, so the best-of-40 selection does not inflate it.

use super::stats;
use serde::{Deserialize, Serialize};

/// One evaluated policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyResult {
    /// `keep` | `static` | `switchAt` | `switchWhenCash` | `switchAfterBadYears`
    pub kind: String,
    /// Index of the target rotation in the request (1.. = alternatives), `None` for `keep`.
    pub target: Option<usize>,
    /// Switch year (`switchAt`), cash threshold $/ha (`switchWhenCash`) or bad years in 5 (`switchAfterBadYears`).
    pub param: Option<f64>,
    pub mean_annual: f64,
    pub cvar95: f64,
    pub p_ruin: f64,
    /// `(1 - λ) mean + λ CVaR95`, $/ha.
    pub objective: f64,
    /// Share of paths that switched (adaptive policies), 0..1.
    pub p_switch: f64,
    /// Median switch year among the paths that switched.
    pub median_switch_year: Option<i32>,
    /// Objective on the even / odd half of the paths (for cross-fitting; not serialised).
    #[serde(skip)]
    pub objective_halves: [f64; 2],
}

/// The adaptation roadmap of the first rotation of a `quant_simulate` call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdaptationPlan {
    pub risk_aversion: f64,
    pub switch_cost: f64,
    pub keep: PolicyResult,
    /// Best policy that never adapts (keep, or an alternative from the first year).
    pub best_static: PolicyResult,
    /// Best policy overall.
    pub best: PolicyResult,
    /// What the option to wait and adapt is worth, $/ha/yr: best rule minus best fixed choice, **cross-fitted**
    /// (each choice made on one half of the futures and scored on the other, so picking the luckiest of ~40 rules
    /// does not inflate it). >= 0.
    pub value_of_flexibility: f64,
    /// Real discount rate applied to the yearly incomes (path-year weights `(1 + r)^-t`).
    #[serde(default)]
    pub discount_rate: f64,
    /// Objective of switching to the best alternative in each candidate year, `[year, objective]`.
    pub switch_year_curve: Vec<[f64; 2]>,
    /// The 8 best policies.
    pub ranking: Vec<PolicyResult>,
}

pub(crate) struct PolicyCfg {
    pub risk_aversion: f64,
    pub switch_cost: f64,
    pub cash_reserve: f64,
    pub outflow: f64,
    pub credit: f64,
    pub real_rate: f64,
    pub fail_net: f64,
    pub discount_rate: f64,
}

/// Per-rotation state carried across the transition year of a mid-horizon switch (`[path][year]`).
pub(crate) struct TransitionState {
    /// Farm-average ending soil-water fill fraction (0..1).
    pub end_fill: Vec<f64>,
    /// Farm-average gross revenue (today's money, $/ha) used to scale soil/APH carry-over impact.
    pub gross_rev: Vec<f64>,
    /// Rolling realized APH yield relative to baseline (1.0 when insurance is off).
    pub aph_ratio: Vec<f64>,
}

/// `nets[r]` = annual nets `[path][year]` of rotation `r` (0 = current), `w` = path weights.
pub(crate) fn plan(
    nets: &[Vec<f64>],
    w: &[f64],
    years: &[i32],
    pc: &PolicyCfg,
    trans: Option<&[TransitionState]>,
) -> Option<AdaptationPlan> {
    let ny = years.len();
    let np = w.len();
    if nets.len() < 2 || ny == 0 || np == 0 {
        return None;
    }
    let lam = pc.risk_aversion.clamp(0.0, 1.0);
    let r = pc.discount_rate.clamp(0.0, 0.3);
    let df: Vec<f64> = (0..ny).map(|t| (1.0 + r).powi(-(t as i32))).collect();

    // evaluate a policy given as "switch year index per path" (usize::MAX = never) or a rule
    type Rule<'a> = &'a dyn Fn(usize, usize, f64, &[bool]) -> bool;
    let eval = |kind: &str, target: Option<usize>, param: Option<f64>, rule: Rule| {
        let mut row = Vec::with_capacity(np * ny);
        let mut ruined = vec![false; np];
        let mut switched_at: Vec<Option<usize>> = vec![None; np];
        for p in 0..np {
            let mut cash = pc.cash_reserve;
            let mut on_alt = false;
            let mut bad = Vec::with_capacity(ny);
            for t in 0..ny {
                if !on_alt && target.is_some() && rule(p, t, cash, &bad) {
                    on_alt = true;
                    switched_at[p] = Some(t);
                }
                let r = if on_alt { target.unwrap_or(0) } else { 0 };
                let mut net = nets[r][p * ny + t];
                if switched_at[p] == Some(t) {
                    net -= pc.switch_cost; // every change of rotation costs once
                                           // Mid-horizon switch: carry prior rotation's soil moisture and realized APH into transition year
                    if t > 0 {
                        if let (Some(ts), Some(a)) = (trans, target) {
                            if a < ts.len() {
                                let prev = p * ny + (t - 1);
                                let cur = p * ny + t;
                                let dfill = ts[0].end_fill[prev] - ts[a].end_fill[prev];
                                let daph = (ts[0].aph_ratio[prev] - ts[a].aph_ratio[prev]).min(0.0);
                                let rev = ts[a].gross_rev[cur].max(0.0);
                                let soil_adj = (0.45 * dfill).clamp(-0.22, 0.12) * rev;
                                let aph_adj = (0.25 * daph).clamp(-0.12, 0.0) * rev;
                                net += soil_adj + aph_adj;
                            }
                        }
                    }
                }
                row.push(net);
                if pc.credit > 0.0 && cash < 0.0 {
                    cash += cash * pc.real_rate;
                }
                cash += net - pc.outflow;
                if cash < -pc.credit {
                    ruined[p] = true;
                }
                bad.push(net < pc.fail_net);
            }
        }
        // discounted path-year weights: a dollar in 2049 counts (1 + r)^-23 of one in 2026
        let yw: Vec<f64> = w
            .iter()
            .flat_map(|&x| df.iter().map(move |d| x * d))
            .collect();
        let mean = stats::wmean(&row, &yw);
        let (_, cvar) = stats::wvar_cvar(&row, &yw, 0.05);
        // the same objective on the even and the odd paths (cross-fitting)
        let half = |parity: usize| {
            let (mut v, mut hw) = (Vec::new(), Vec::new());
            for p in (parity..np).step_by(2) {
                for t in 0..ny {
                    v.push(row[p * ny + t]);
                    hw.push(yw[p * ny + t]);
                }
            }
            let m = stats::wmean(&v, &hw);
            let (_, c) = stats::wvar_cvar(&v, &hw, 0.05);
            (1.0 - lam) * m + lam * c
        };
        let objective_halves = [half(0), half(1)];
        let sw: f64 = w.iter().sum::<f64>().max(1e-12);
        let pr = ruined
            .iter()
            .zip(w)
            .filter(|(r, _)| **r)
            .map(|(_, x)| x)
            .sum::<f64>()
            / sw;
        let ps = switched_at
            .iter()
            .zip(w)
            .filter(|(s, _)| s.is_some())
            .map(|(_, x)| x)
            .sum::<f64>()
            / sw;
        let sy: Vec<f64> = switched_at
            .iter()
            .map(|s| s.map_or(f64::INFINITY, |t| f64::from(years[t])))
            .collect();
        let med = (ps > 0.0)
            .then(|| stats::wquantile(&sy, w, 0.5 * ps))
            .filter(|v| v.is_finite())
            .map(|v| v as i32);
        PolicyResult {
            kind: kind.to_string(),
            target,
            param,
            mean_annual: r1(mean),
            cvar95: r1(cvar),
            p_ruin: r3(pr),
            objective: r1((1.0 - lam) * mean + lam * cvar),
            p_switch: r3(ps),
            median_switch_year: med,
            objective_halves,
        }
    };

    let keep = eval("keep", None, None, &|_, _, _, _| false);
    let mut all = vec![keep.clone()];
    let mut statics = vec![keep.clone()];
    let mut curves: Vec<(usize, Vec<[f64; 2]>)> = Vec::new();
    for a in 1..nets.len() {
        let st = eval("static", Some(a), None, &|_, t, _, _| t == 0);
        statics.push(st.clone());
        all.push(st);
        let mut curve = Vec::new();
        for t in (2..ny).step_by(2) {
            let r = eval(
                "switchAt",
                Some(a),
                Some(f64::from(years[t])),
                &move |_, tt, _, _| tt >= t,
            );
            curve.push([f64::from(years[t]), r.objective]);
            all.push(r);
        }
        curves.push((a, curve));
        for share in [0.5, 0.0] {
            let thr = pc.cash_reserve * share;
            all.push(eval(
                "switchWhenCash",
                Some(a),
                Some(r1(thr)),
                &move |_, t, cash, _| t > 0 && cash < thr,
            ));
        }
        for k in [2usize, 3] {
            all.push(eval(
                "switchAfterBadYears",
                Some(a),
                Some(k as f64),
                &move |_, t, _, bad: &[bool]| {
                    t >= 1 && bad[t.saturating_sub(5)..t].iter().filter(|&&b| b).count() >= k
                },
            ));
        }
    }
    // cross-fitted value of the best choice in a set: choose on one half, score on the other, average both ways
    let oos = |set: &[PolicyResult]| -> f64 {
        let pick = |h: usize| {
            set.iter()
                .max_by(|a, b| a.objective_halves[h].total_cmp(&b.objective_halves[h]))
                .map_or(0.0, |p| p.objective_halves[1 - h])
        };
        0.5 * (pick(0) + pick(1))
    };
    let cross_fit = np >= 40;
    let flexibility = if cross_fit {
        (oos(&all) - oos(&statics)).max(0.0)
    } else {
        f64::NAN
    };
    let by = |a: &PolicyResult, b: &PolicyResult| b.objective.total_cmp(&a.objective);
    statics.sort_by(by);
    all.sort_by(by);
    let best_static = statics[0].clone();
    let best = all[0].clone();
    let best_alt = best.target.or(best_static.target).unwrap_or(1);
    let switch_year_curve = curves
        .into_iter()
        .find(|(a, _)| *a == best_alt)
        .map(|(_, c)| c)
        .unwrap_or_default();
    Some(AdaptationPlan {
        risk_aversion: lam,
        switch_cost: pc.switch_cost,
        value_of_flexibility: if flexibility.is_finite() {
            r1(flexibility)
        } else {
            r1((best.objective - best_static.objective).max(0.0))
        },
        discount_rate: r,
        keep,
        best_static,
        best,
        switch_year_curve,
        ranking: all.into_iter().take(8).collect(),
    })
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0 + 0.0
}
fn r3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0 + 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc() -> PolicyCfg {
        PolicyCfg {
            risk_aversion: 0.5,
            switch_cost: 0.0,
            cash_reserve: 100.0,
            outflow: 0.0,
            credit: 0.0,
            real_rate: 0.0,
            fail_net: 0.0,
            discount_rate: 0.0,
        }
    }

    #[test]
    fn a_rotation_that_degrades_is_switched_at_the_crossing() {
        // current: 100 then -100 from year 5; alternative: 50 always. Best: switch in year 5.
        let years: Vec<i32> = (2026..2036).collect();
        let np = 40;
        let cur: Vec<f64> = (0..np)
            .flat_map(|_| (0..10).map(|t| if t < 5 { 100.0 } else { -100.0 }))
            .collect();
        let alt: Vec<f64> = vec![50.0; np * 10];
        let p = plan(&[cur, alt], &vec![1.0; np], &years, &pc(), None).unwrap();
        assert_eq!(p.best.kind, "switchAt");
        assert_eq!(p.best.param, Some(2030.0));
        assert!(p.value_of_flexibility > 0.0);
        assert_eq!(p.keep.kind, "keep");
        assert!(p.best.objective >= p.best_static.objective);
    }

    #[test]
    fn discounting_moves_weight_to_the_early_years() {
        // current: good early, bad late; alternative: flat. Discounting favours keeping longer.
        let years: Vec<i32> = (2026..2046).collect();
        let np = 40;
        let cur: Vec<f64> = (0..np)
            .flat_map(|_| (0..20).map(|t| if t < 10 { 120.0 } else { 20.0 }))
            .collect();
        let alt = vec![70.0; np * 20];
        let flat = plan(
            &[cur.clone(), alt.clone()],
            &vec![1.0; np],
            &years,
            &pc(),
            None,
        )
        .unwrap();
        let disc = plan(
            &[cur, alt],
            &vec![1.0; np],
            &years,
            &PolicyCfg {
                discount_rate: 0.08,
                ..pc()
            },
            None,
        )
        .unwrap();
        assert!(disc.keep.objective > flat.keep.objective);
        assert_eq!(disc.discount_rate, 0.08);
    }

    #[test]
    fn noise_alone_gives_no_cross_fitted_flexibility() {
        // two rotations with the same distribution: any in-sample "best rule" is luck
        let years: Vec<i32> = (2026..2046).collect();
        let np = 400;
        let mut s = 12345u64;
        let mut draw = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((s >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 400.0
        };
        let a: Vec<f64> = (0..np * 20).map(|_| 100.0 + draw()).collect();
        let b: Vec<f64> = (0..np * 20).map(|_| 100.0 + draw()).collect();
        let p = plan(&[a, b], &vec![1.0; np], &years, &pc(), None).unwrap();
        assert!(p.value_of_flexibility < 8.0, "{}", p.value_of_flexibility);
    }

    #[test]
    fn with_a_dominant_alternative_the_static_switch_wins() {
        let years: Vec<i32> = (2026..2036).collect();
        let np = 3;
        let cur = vec![10.0; np * 10];
        let alt = vec![80.0; np * 10];
        let p = plan(&[cur, alt], &vec![1.0; np], &years, &pc(), None).unwrap();
        assert_eq!(p.best_static.kind, "static");
        assert!((p.best.objective - 80.0).abs() < 1e-9);
        assert_eq!(p.value_of_flexibility, 0.0);
    }

    #[test]
    fn transition_year_carries_prior_soil_water_deficit() {
        let years: Vec<i32> = (2026..2032).collect();
        let np = 10;
        let ny = years.len();
        let cur = vec![50.0; np * ny];
        let alt = vec![60.0; np * ny];
        // Prior rotation leaves soil 0.30 drier than alternative's steady state -> transition year loses revenue
        let ts = vec![
            TransitionState {
                end_fill: vec![0.35; np * ny],
                gross_rev: vec![1000.0; np * ny],
                aph_ratio: vec![0.85; np * ny],
            },
            TransitionState {
                end_fill: vec![0.65; np * ny],
                gross_rev: vec![1000.0; np * ny],
                aph_ratio: vec![1.0; np * ny],
            },
        ];
        let no_t = plan(
            &[cur.clone(), alt.clone()],
            &vec![1.0; np],
            &years,
            &pc(),
            None,
        )
        .unwrap();
        let with_t = plan(&[cur, alt], &vec![1.0; np], &years, &pc(), Some(&ts)).unwrap();
        // Switch-at-year-2 curve point must be strictly lower with the dry soil & lower APH carry-over
        assert!(
            with_t.switch_year_curve[0][1] < no_t.switch_year_curve[0][1] - 5.0,
            "{:?} vs {:?}",
            with_t.switch_year_curve[0],
            no_t.switch_year_curve[0]
        );
    }
}
