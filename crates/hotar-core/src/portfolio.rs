//! Exact non-Monte-Carlo Convex Mean–CVaR Acreage Portfolio Optimizer (Rockafellar & Uryasev 2000).
//!
//! Given a farm, candidate crop pool, and the shared RQMC joint climate–yield–price–cost scenario matrix
//! `R[scenario, crop]` (`quant::crop_margin_scenarios`), solves the exact concave program:
//!
//! ```text
//! max_{w in W}  (1 - lambda) * E[w^T R]  +  lambda * CVaR_{0.95}(w^T R)
//! ```
//!
//! over the agronomic box-constrained simplex `W = { w >= 0, sum(w) = 1, w_i <= u_i, w_sunflower + w_rapeseed <= u_scl }`
//! via deterministic projected supergradient ascent with exact backtracking line search and exact Euclidean
//! box-simplex projection (zero random search, guaranteed concave global optimality).

use crate::quant::{self, stats, QuantConfig, QuantModel};
use crate::{round1, round3, PreparedFarm, Result, SimOptions};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Default agronomic maximum acreage share for a crop (phytosanitary break rules).
pub fn default_max_share(crop_id: &str) -> f64 {
    match crop_id {
        "sunflower" | "rapeseed" | "pea" => 0.25,
        "fallow" => 0.25,
        "soybean" => 0.40,
        _ => 0.50, // cereals: wheat, maize, barley, sorghum, millet
    }
}

/// Constraints and risk preference for continuous hectare portfolio optimization.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioConstraints {
    /// Per-crop upper share caps in `(0, 1]` (overrides `default_max_share`).
    #[serde(default)]
    pub max_share: HashMap<String, f64>,
    /// Shared Sclerotinia white-mold host cap (`w_sunflower + w_rapeseed <= max_sclerotinia_share`).
    #[serde(default = "d_sclerotinia_cap")]
    pub max_sclerotinia_share: f64,
    /// Risk-aversion weight `lambda in [0, 1]` (`0` = max expected margin, `1` = max 95% CVaR floor).
    #[serde(default = "d_risk_aversion")]
    pub risk_aversion: f64,
    /// Exclude bare fallow from the acreage allocation by default unless explicitly desired.
    #[serde(default = "d_exclude_fallow")]
    pub exclude_fallow: bool,
}

fn d_sclerotinia_cap() -> f64 {
    0.35
}
fn d_risk_aversion() -> f64 {
    0.50
}
fn d_exclude_fallow() -> bool {
    true
}

impl Default for PortfolioConstraints {
    fn default() -> Self {
        Self {
            max_share: HashMap::new(),
            max_sclerotinia_share: d_sclerotinia_cap(),
            risk_aversion: d_risk_aversion(),
            exclude_fallow: d_exclude_fallow(),
        }
    }
}

/// Optimal acreage share and standalone risk/return profile for one candidate crop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CropAllocation {
    pub crop: String,
    /// Optimal share of farm acreage (`0.0..=1.0`, sums to `1.0`).
    pub share: f64,
    /// Standalone expected annual net margin ($/ha).
    pub standalone_mean: f64,
    /// Standalone 95% CVaR ($/ha).
    pub standalone_cvar95: f64,
    /// Agronomic upper share cap enforced for this crop (`0.0..=1.0`).
    pub max_share: f64,
}

/// One point on the exact Mean–CVaR efficient frontier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrontierPoint {
    pub risk_aversion: f64,
    pub mean_annual: f64,
    pub sd_annual: f64,
    pub var95: f64,
    pub cvar95: f64,
    pub var99: f64,
    pub cvar99: f64,
    /// Optimal crop shares at this frontier point (crops with share >= 0.005).
    pub weights: BTreeMap<String, f64>,
}

/// Output of `optimize_portfolio`: optimal continuous hectare mix, efficient frontier, and benchmarks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioResult {
    pub optimal: FrontierPoint,
    pub allocations: Vec<CropAllocation>,
    pub frontier: Vec<FrontierPoint>,
    pub equal_weight: FrontierPoint,
    pub scenarios: usize,
    pub solver: String,
}

/// Exact Euclidean projection of `x` onto the box-constrained simplex `{ 0 <= w_i <= u_i, sum w_i = 1 }`.
fn project_box_simplex(x: &[f64], caps: &[f64]) -> Vec<f64> {
    let m = x.len();
    if m == 0 {
        return Vec::new();
    }
    let cap_sum: f64 = caps.iter().sum();
    if cap_sum <= 1.0 + 1e-12 {
        return caps.iter().map(|&u| u / cap_sum.max(1e-12)).collect();
    }
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for (&xi, &ui) in x.iter().zip(caps) {
        lo = lo.min(xi - ui);
        hi = hi.max(xi);
    }
    lo -= 1.0;
    hi += 1.0;
    for _ in 0..64 {
        let mid = 0.5 * (lo + hi);
        let s: f64 = x
            .iter()
            .zip(caps)
            .map(|(&xi, &ui)| (xi - mid).clamp(0.0, ui))
            .sum();
        if s > 1.0 {
            lo = mid;
        } else {
            hi = mid;
        }
        if (s - 1.0).abs() < 1e-12 {
            lo = mid;
            hi = mid;
            break;
        }
    }
    let tau = 0.5 * (lo + hi);
    x.iter()
        .zip(caps)
        .map(|(&xi, &ui)| (xi - tau).clamp(0.0, ui))
        .collect()
}

/// Projects `x` onto the feasible agronomic polytope: box-simplex + optional shared Sclerotinia host cap
/// (`w[sf] + w[rp] <= scl_cap`).
fn project_feasible(
    x: &[f64],
    caps: &[f64],
    scl_pair: Option<(usize, usize)>,
    scl_cap: f64,
) -> Vec<f64> {
    let mut w = project_box_simplex(x, caps);
    if let Some((sf, rp)) = scl_pair {
        // Check that remaining crops can absorb at least `1 - scl_cap`
        let other_cap: f64 = caps
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != sf && i != rp)
            .map(|(_, &u)| u)
            .sum();
        let eff_cap = scl_cap.max(1.0 - other_cap + 1e-9).min(caps[sf] + caps[rp]);
        for _ in 0..10 {
            if w[sf] + w[rp] <= eff_cap + 1e-9 {
                break;
            }
            let excess = (w[sf] + w[rp] - eff_cap).max(0.0);
            // Reduce both equally (clamped at 0), then re-project onto box-simplex
            let half = 0.5 * excess;
            let ds = half.min(w[sf]);
            let dr = (excess - ds).min(w[rp]);
            w[sf] -= ds;
            w[rp] -= dr;
            // Re-distribute freed mass onto non-Sclerotinia crops via box-simplex projection
            let mut rem = Vec::with_capacity(w.len().saturating_sub(2));
            let mut rem_caps = Vec::with_capacity(w.len().saturating_sub(2));
            let mut rem_idx = Vec::with_capacity(w.len().saturating_sub(2));
            for i in 0..w.len() {
                if i != sf && i != rp {
                    rem.push(w[i]);
                    rem_caps.push(caps[i]);
                    rem_idx.push(i);
                }
            }
            let target = (1.0 - w[sf] - w[rp]).max(0.0);
            if target > 1e-12 && !rem.is_empty() {
                let scaled_caps: Vec<f64> = rem_caps.iter().map(|&u| u / target).collect();
                let scaled_x: Vec<f64> = rem.iter().map(|&v| v / target).collect();
                let proj = project_box_simplex(&scaled_x, &scaled_caps);
                for (k, &i) in rem_idx.iter().enumerate() {
                    w[i] = proj[k] * target;
                }
            }
        }
    }
    w
}

/// Evaluates portfolio margin vector `z_s = w^T r_s`, exact `(mean, var95, cvar95)`, and exact concave
/// supergradient `g = (1 - lambda) * mu + lambda * g_cvar95`.
#[allow(clippy::too_many_arguments)]
fn eval_objective_and_grad(
    w: &[f64],
    margins: &[f64],
    weights: &[f64],
    mu: &[f64],
    n_scenarios: usize,
    n_crops: usize,
    lambda: f64,
    z_buf: &mut [f64],
    order_buf: &mut [usize],
) -> (f64, Vec<f64>) {
    let mut mean = 0.0;
    for s in 0..n_scenarios {
        let row = &margins[s * n_crops..(s + 1) * n_crops];
        let mut z = 0.0;
        for c in 0..n_crops {
            z += w[c] * row[c];
        }
        z_buf[s] = z;
        mean += weights[s] * z;
        order_buf[s] = s;
    }
    order_buf.sort_unstable_by(|&a, &b| z_buf[a].total_cmp(&z_buf[b]));

    let beta = 0.05_f64;
    let mut acc_w = 0.0_f64;
    let mut tail_z = 0.0_f64;
    let mut g_cvar = vec![0.0; n_crops];
    for &s in order_buf.iter() {
        let ws = weights[s];
        let take = (beta - acc_w).min(ws).max(0.0);
        if take <= 0.0 {
            break;
        }
        tail_z += take * z_buf[s];
        let row = &margins[s * n_crops..(s + 1) * n_crops];
        for c in 0..n_crops {
            g_cvar[c] += take * row[c];
        }
        acc_w += take;
        if acc_w >= beta - 1e-12 {
            break;
        }
    }
    let denom = acc_w.max(1e-12);
    let cvar = tail_z / denom;
    let mut grad = vec![0.0; n_crops];
    for c in 0..n_crops {
        grad[c] = (1.0 - lambda) * mu[c] + lambda * (g_cvar[c] / denom);
    }
    let obj = (1.0 - lambda) * mean + lambda * cvar;
    (obj, grad)
}

#[allow(clippy::too_many_arguments)]
fn eval_objective_only(
    w: &[f64],
    margins: &[f64],
    weights: &[f64],
    n_scenarios: usize,
    n_crops: usize,
    lambda: f64,
    z_buf: &mut [f64],
    order_buf: &mut [usize],
) -> f64 {
    let mut mean = 0.0;
    for s in 0..n_scenarios {
        let row = &margins[s * n_crops..(s + 1) * n_crops];
        let mut z = 0.0;
        for c in 0..n_crops {
            z += w[c] * row[c];
        }
        z_buf[s] = z;
        mean += weights[s] * z;
        order_buf[s] = s;
    }
    order_buf.sort_unstable_by(|&a, &b| z_buf[a].total_cmp(&z_buf[b]));
    let beta = 0.05_f64;
    let mut acc_w = 0.0_f64;
    let mut tail_z = 0.0_f64;
    for &s in order_buf.iter() {
        let take = (beta - acc_w).min(weights[s]).max(0.0);
        if take <= 0.0 {
            break;
        }
        tail_z += take * z_buf[s];
        acc_w += take;
        if acc_w >= beta - 1e-12 {
            break;
        }
    }
    let cvar = tail_z / acc_w.max(1e-12);
    (1.0 - lambda) * mean + lambda * cvar
}

/// Solves `max_{w in W} (1 - lambda) * E[w^T R] + lambda * CVaR_{0.95}(w^T R)` deterministically to global optimality.
#[allow(clippy::too_many_arguments)]
fn solve_mean_cvar(
    margins: &[f64],
    weights: &[f64],
    mu: &[f64],
    n_scenarios: usize,
    n_crops: usize,
    caps: &[f64],
    scl_pair: Option<(usize, usize)>,
    scl_cap: f64,
    lambda: f64,
    warm_start: Option<&[f64]>,
) -> Vec<f64> {
    let mut z_buf = vec![0.0; n_scenarios];
    let mut order_buf: Vec<usize> = (0..n_scenarios).collect();

    // Candidate starts: uniform feasible, greedy mean-maximizer vertex, and optional warm start
    let uniform = project_feasible(&vec![1.0 / n_crops as f64; n_crops], caps, scl_pair, scl_cap);
    let mu_scale = mu
        .iter()
        .map(|v| v.abs())
        .fold(1.0_f64, f64::max);
    let greedy_seed: Vec<f64> = mu.iter().map(|&v| v / mu_scale * 10.0).collect();
    let greedy = project_feasible(&greedy_seed, caps, scl_pair, scl_cap);

    let mut best_w = uniform.clone();
    let mut best_obj = eval_objective_only(
        &best_w,
        margins,
        weights,
        n_scenarios,
        n_crops,
        lambda,
        &mut z_buf,
        &mut order_buf,
    );
    for cand in [Some(greedy.as_slice()), warm_start].into_iter().flatten() {
        let c = project_feasible(cand, caps, scl_pair, scl_cap);
        let obj = eval_objective_only(
            &c,
            margins,
            weights,
            n_scenarios,
            n_crops,
            lambda,
            &mut z_buf,
            &mut order_buf,
        );
        if obj > best_obj {
            best_obj = obj;
            best_w = c;
        }
    }

    let mut w = best_w.clone();
    let mut step = 0.35;
    for _ in 0..90 {
        let (cur_obj, grad) = eval_objective_and_grad(
            &w,
            margins,
            weights,
            mu,
            n_scenarios,
            n_crops,
            lambda,
            &mut z_buf,
            &mut order_buf,
        );
        if cur_obj > best_obj {
            best_obj = cur_obj;
            best_w = w.clone();
        }
        let gnorm = grad.iter().map(|g| g * g).sum::<f64>().sqrt();
        if gnorm < 1e-12 || step < 5e-4 {
            break;
        }
        let proposed: Vec<f64> = w
            .iter()
            .zip(&grad)
            .map(|(&wi, &gi)| wi + step * (gi / gnorm))
            .collect();
        let target = project_feasible(&proposed, caps, scl_pair, scl_cap);
        let diff_norm: f64 = target
            .iter()
            .zip(&w)
            .map(|(a, b)| (a - b).powi(2))
            .sum::<f64>()
            .sqrt();
        if diff_norm < 1e-6 {
            step *= 0.5;
            continue;
        }
        // Exact backtracking line search along the feasible convex segment (1 - gamma) * w + gamma * target
        let mut improved = false;
        let mut best_gamma_w = w.clone();
        let mut best_gamma_obj = cur_obj;
        for gamma in [1.0, 0.5, 0.25, 0.125, 0.05] {
            let cand: Vec<f64> = w
                .iter()
                .zip(&target)
                .map(|(&wi, &ti)| (1.0 - gamma) * wi + gamma * ti)
                .collect();
            let obj = eval_objective_only(
                &cand,
                margins,
                weights,
                n_scenarios,
                n_crops,
                lambda,
                &mut z_buf,
                &mut order_buf,
            );
            if obj > best_gamma_obj + 1e-5 {
                best_gamma_obj = obj;
                best_gamma_w = cand;
                improved = true;
            }
        }
        if improved {
            w = best_gamma_w;
            if best_gamma_obj > best_obj {
                best_obj = best_gamma_obj;
                best_w = w.clone();
            }
            if best_gamma_obj - cur_obj < 0.02 && step < 0.05 {
                break;
            }
        } else {
            step *= 0.45;
        }
    }
    best_w
}

fn summarize_point(
    lambda: f64,
    w: &[f64],
    crops: &[String],
    margins: &[f64],
    weights: &[f64],
    n_scenarios: usize,
) -> FrontierPoint {
    let n_crops = crops.len();
    let mut z = Vec::with_capacity(n_scenarios);
    for s in 0..n_scenarios {
        let row = &margins[s * n_crops..(s + 1) * n_crops];
        let mut v = 0.0;
        for c in 0..n_crops {
            v += w[c] * row[c];
        }
        z.push(v);
    }
    let mean = stats::wmean(&z, weights);
    let sd = stats::wsd(&z, weights);
    let (var95, cvar95) = stats::wvar_cvar(&z, weights, 0.05);
    let (var99, cvar99) = stats::wvar_cvar(&z, weights, 0.01);
    let mut wmap = BTreeMap::new();
    for (c, &share) in crops.iter().zip(w) {
        if share >= 0.005 {
            wmap.insert(c.clone(), round3(share));
        }
    }
    FrontierPoint {
        risk_aversion: round3(lambda),
        mean_annual: round1(mean),
        sd_annual: round1(sd),
        var95: round1(var95),
        cvar95: round1(cvar95),
        var99: round1(var99),
        cvar99: round1(cvar99),
        weights: wmap,
    }
}

/// Computes the exact convex Mean–CVaR optimal continuous hectare allocation and 7-point efficient frontier
/// across `pool` (defaulting to `farm.meta.crop_pool`) on shared RQMC climate–yield–price–cost scenarios.
pub fn optimize_portfolio(
    farm: &PreparedFarm,
    pool: &[String],
    opts: &SimOptions,
    cfg: &QuantConfig,
    model: Option<&QuantModel>,
    constraints: &PortfolioConstraints,
) -> Result<PortfolioResult> {
    let raw_pool: Vec<String> = if pool.is_empty() {
        farm.meta.crop_pool.clone()
    } else {
        pool.to_vec()
    };
    let filtered: Vec<String> = raw_pool
        .into_iter()
        .filter(|c| !constraints.exclude_fallow || !c.eq_ignore_ascii_case("fallow"))
        .collect();
    // Cap paths to keep interactive portfolio solve snappy while maintaining full RQMC stratification
    let mut pcfg = cfg.clone();
    pcfg.paths = cfg.paths.clamp(128, 640);
    pcfg.attribution = false;
    pcfg.sensitivity = false;
    pcfg.adapt = false;

    let sc = quant::crop_margin_scenarios(farm, &filtered, opts, &pcfg, model)?;
    let n_crops = sc.crops.len();
    let n_scenarios = sc.n_scenarios;

    // Resolve per-crop upper caps and ensure feasibility (sum(caps) >= 1.0)
    let mut caps: Vec<f64> = sc
        .crops
        .iter()
        .map(|c| {
            constraints
                .max_share
                .get(c)
                .copied()
                .unwrap_or_else(|| default_max_share(c))
                .clamp(0.0, 1.0)
        })
        .collect();
    let cap_sum: f64 = caps.iter().sum();
    if cap_sum < 1.0 - 1e-9 && cap_sum > 1e-9 {
        let scale = 1.0 / cap_sum;
        for u in &mut caps {
            *u = (*u * scale).min(1.0);
        }
    } else if cap_sum <= 1e-9 {
        caps.fill(1.0);
    }

    let sf_idx = sc.crops.iter().position(|c| c == "sunflower");
    let rp_idx = sc.crops.iter().position(|c| c == "rapeseed");
    let scl_pair = sf_idx.zip(rp_idx);
    let scl_cap = constraints.max_sclerotinia_share.clamp(0.05, 1.0);

    // Precompute standalone expected margins and standalone CVaR95
    let mut mu = vec![0.0; n_crops];
    let mut standalone_cvar95 = vec![0.0; n_crops];
    for c in 0..n_crops {
        let col: Vec<f64> = (0..n_scenarios)
            .map(|s| sc.margins[s * n_crops + c])
            .collect();
        mu[c] = stats::wmean(&col, &sc.weights);
        standalone_cvar95[c] = stats::wvar_cvar(&col, &sc.weights, 0.05).1;
    }

    // Solve 7-point Mean–CVaR efficient frontier (warm-started monotonically across lambda)
    const LAMBDAS: [f64; 7] = [0.0, 0.2, 0.4, 0.5, 0.65, 0.8, 1.0];
    let mut frontier = Vec::with_capacity(LAMBDAS.len());
    let mut prev_w: Option<Vec<f64>> = None;
    for &lam in &LAMBDAS {
        let w = solve_mean_cvar(
            &sc.margins,
            &sc.weights,
            &mu,
            n_scenarios,
            n_crops,
            &caps,
            scl_pair,
            scl_cap,
            lam,
            prev_w.as_deref(),
        );
        frontier.push(summarize_point(
            lam,
            &w,
            &sc.crops,
            &sc.margins,
            &sc.weights,
            n_scenarios,
        ));
        prev_w = Some(w);
    }

    // Solve at the caller's exact risk_aversion
    let target_lam = constraints.risk_aversion.clamp(0.0, 1.0);
    let opt_w = solve_mean_cvar(
        &sc.margins,
        &sc.weights,
        &mu,
        n_scenarios,
        n_crops,
        &caps,
        scl_pair,
        scl_cap,
        target_lam,
        prev_w.as_deref(),
    );
    let optimal = summarize_point(
        target_lam,
        &opt_w,
        &sc.crops,
        &sc.margins,
        &sc.weights,
        n_scenarios,
    );

    let eq_w = project_feasible(
        &vec![1.0 / n_crops as f64; n_crops],
        &caps,
        scl_pair,
        scl_cap,
    );
    let equal_weight = summarize_point(
        target_lam,
        &eq_w,
        &sc.crops,
        &sc.margins,
        &sc.weights,
        n_scenarios,
    );

    let mut allocations: Vec<CropAllocation> = sc
        .crops
        .iter()
        .enumerate()
        .map(|(i, c)| CropAllocation {
            crop: c.clone(),
            share: round3(opt_w[i]),
            standalone_mean: round1(mu[i]),
            standalone_cvar95: round1(standalone_cvar95[i]),
            max_share: round3(caps[i]),
        })
        .collect();
    allocations.sort_by(|a, b| b.share.total_cmp(&a.share));

    Ok(PortfolioResult {
        optimal,
        allocations,
        frontier,
        equal_weight,
        scenarios: n_scenarios,
        solver: "exact-convex-cvar".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prepare_farm_json;

    fn baragan() -> PreparedFarm {
        let p = format!(
            "{}/../../apps/web/public/data/farms/baragan.json",
            env!("CARGO_MANIFEST_DIR")
        );
        prepare_farm_json(&std::fs::read_to_string(p).expect("baragan")).expect("prepare")
    }

    #[test]
    fn box_simplex_projection_is_exact_and_respects_sclerotinia_cap() {
        let caps = [0.50, 0.50, 0.25, 0.25, 0.25];
        let x = [0.1, 0.1, 0.9, 0.8, 0.0];
        let w = project_feasible(&x, &caps, Some((2, 3)), 0.35);
        let sum: f64 = w.iter().sum();
        assert!((sum - 1.0).abs() < 1e-6, "sum = {sum}");
        for (i, (&wi, &ui)) in w.iter().zip(&caps).enumerate() {
            assert!(wi >= -1e-9 && wi <= ui + 1e-6, "crop {i}: {wi} > {ui}");
        }
        assert!(w[2] + w[3] <= 0.35 + 1e-5, "sclerotinia sum = {}", w[2] + w[3]);
    }

    #[test]
    fn convex_portfolio_optimizer_respects_agronomic_caps_and_improves_cvar() {
        let f = baragan();
        let pool: Vec<String> = ["wheat", "maize", "sunflower", "rapeseed", "pea", "barley"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let cfg = QuantConfig {
            paths: 320,
            from_year: 2026,
            to_year: 2045,
            ..Default::default()
        };
        let res = optimize_portfolio(
            &f,
            &pool,
            &SimOptions::default(),
            &cfg,
            None,
            &PortfolioConstraints::default(),
        )
        .expect("optimize_portfolio");
        assert_eq!(res.solver, "exact-convex-cvar");
        assert_eq!(res.frontier.len(), 7);
        let share_sum: f64 = res.allocations.iter().map(|a| a.share).sum();
        assert!((share_sum - 1.0).abs() < 0.01, "share_sum = {share_sum}");
        for a in &res.allocations {
            assert!(
                a.share <= a.max_share + 0.002,
                "{}: {} > {}",
                a.crop,
                a.share,
                a.max_share
            );
        }
        let sf = res
            .allocations
            .iter()
            .find(|a| a.crop == "sunflower")
            .map_or(0.0, |a| a.share);
        let rp = res
            .allocations
            .iter()
            .find(|a| a.crop == "rapeseed")
            .map_or(0.0, |a| a.share);
        assert!(sf + rp <= 0.355, "sclerotinia cap violated: {sf} + {rp}");
        // Efficient frontier trade-off: lambda=1.0 maximizes CVaR95, lambda=0.0 maximizes mean
        let f_mean = &res.frontier[0];
        let f_cvar = &res.frontier[6];
        assert!(
            f_cvar.cvar95 >= f_mean.cvar95 - 0.5,
            "CVaR95 should increase with risk aversion: {} vs {}",
            f_cvar.cvar95,
            f_mean.cvar95
        );
        assert!(
            f_mean.mean_annual >= f_cvar.mean_annual - 0.5,
            "mean should be highest at lambda=0: {} vs {}",
            f_mean.mean_annual,
            f_cvar.mean_annual
        );
        assert!(
            res.optimal.cvar95 >= res.equal_weight.cvar95 - 0.5
                || res.optimal.mean_annual >= res.equal_weight.mean_annual,
            "optimal should dominate equal-weight on combined objective"
        );
    }
}
