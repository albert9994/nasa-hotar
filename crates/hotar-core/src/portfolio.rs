//! Mean–CVaR acreage portfolio optimizer (Rockafellar & Uryasev 2000 objective on shared RQMC scenarios).
//!
//! Given a farm, candidate crop pool, and the shared RQMC joint climate–yield–price–cost scenario matrix
//! `R[scenario, crop]` (`quant::crop_margin_scenarios`), maximises the concave program
//!
//! ```text
//! max_{w in W}  (1 - lambda) * E[w^T R]  +  lambda * CVaR_{0.95}(w^T R)
//! ```
//!
//! over the agronomic polytope `W = { w >= 0, sum(w) = 1, w_i <= u_i, w_sunflower + w_rapeseed <= u_scl }` by deterministic
//! projected supergradient ascent. The projection onto `W` is the exact Euclidean one (single-multiplier KKT bisection for the
//! shared Sclerotinia cap), so every iterate and the result are feasible. The ascent itself stops on an iteration / step
//! budget: it is a heuristic whose gap to the exact Rockafellar–Uryasev LP is checked in the tests (< 1e-3 relative), not a
//! certified optimum. When the requested caps cannot hold the whole farm they are relaxed and the result says so
//! (`constraints_relaxed`, `relaxation_notes`).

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

/// One point on the Mean–CVaR efficient frontier.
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
    /// `true` when the requested share caps could not hold the whole farm (or the shared Sclerotinia cap left no feasible
    /// mix) and were relaxed; `allocations[].max_share` and `relaxation_notes` then show what was enforced instead.
    #[serde(default)]
    pub constraints_relaxed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relaxation_notes: Vec<String>,
}

/// Multiplier `tau` with `sum_i clamp(x_i - tau, 0, u_i) = target` (bisection; `0 <= target <= sum(u)`).
fn box_simplex_tau(x: &[f64], caps: &[f64], target: f64) -> f64 {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for (&xi, &ui) in x.iter().zip(caps) {
        lo = lo.min(xi - ui);
        hi = hi.max(xi);
    }
    lo -= 1.0;
    hi += 1.0;
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        let s: f64 = x
            .iter()
            .zip(caps)
            .map(|(&xi, &ui)| (xi - mid).clamp(0.0, ui))
            .sum();
        if s > target {
            lo = mid;
        } else {
            hi = mid;
        }
        if (s - target).abs() < 1e-13 || hi - lo < 1e-15 {
            return mid;
        }
    }
    0.5 * (lo + hi)
}

fn clamp_shift(x: &[f64], caps: &[f64], tau: f64) -> Vec<f64> {
    x.iter()
        .zip(caps)
        .map(|(&xi, &ui)| (xi - tau).clamp(0.0, ui))
        .collect()
}

/// Exact Euclidean projection of `x` onto the box-constrained simplex `{ 0 <= w_i <= u_i, sum w_i = 1 }`.
fn project_box_simplex(x: &[f64], caps: &[f64]) -> Vec<f64> {
    if x.is_empty() {
        return Vec::new();
    }
    let cap_sum: f64 = caps.iter().sum();
    if cap_sum <= 1.0 + 1e-12 {
        return caps.iter().map(|&u| u / cap_sum.max(1e-12)).collect();
    }
    clamp_shift(x, caps, box_simplex_tau(x, caps, 1.0))
}

/// Exact Euclidean projection of `x` onto the feasible agronomic polytope
/// `{ 0 <= w_i <= u_i, sum w = 1, w[sf] + w[rp] <= scl_cap }` (`scl_pair = (sf, rp)`).
///
/// If the plain box-simplex projection already satisfies the shared cap it is the answer. Otherwise the cap binds and the
/// problem splits on the pair total `s = w[sf] + w[rp]`: `g(s) = d1(s) + d2(1 - s)`, the squared distances of the pair
/// (to the box with sum `s`) and of the other crops (to the box with sum `1 - s`), is convex in `s` and its derivative is
/// `2 (tau_other(1 - s) - tau_pair(s))`, increasing in `s`; the minimiser on `[max(0, 1 - sum_other_u), min(scl_cap,
/// u_sf + u_rp)]` is found by bisection on that derivative. The result is feasible by construction. The constraint set must
/// be feasible (`resolve_feasible` guarantees it).
fn project_feasible(
    x: &[f64],
    caps: &[f64],
    scl_pair: Option<(usize, usize)>,
    scl_cap: f64,
) -> Vec<f64> {
    let w = project_box_simplex(x, caps);
    let Some((sf, rp)) = scl_pair else { return w };
    if w[sf] + w[rp] <= scl_cap {
        return w;
    }
    let (xp, up) = ([x[sf], x[rp]], [caps[sf], caps[rp]]);
    let others: Vec<usize> = (0..x.len()).filter(|&i| i != sf && i != rp).collect();
    let xo: Vec<f64> = others.iter().map(|&i| x[i]).collect();
    let uo: Vec<f64> = others.iter().map(|&i| caps[i]).collect();
    let other_cap: f64 = uo.iter().sum();
    let mut lo = (1.0 - other_cap).max(0.0);
    let mut hi = scl_cap.min(up[0] + up[1]).max(lo);
    for _ in 0..64 {
        let s = 0.5 * (lo + hi);
        let tau_pair = box_simplex_tau(&xp, &up, s);
        let tau_other = if others.is_empty() {
            0.0
        } else {
            box_simplex_tau(&xo, &uo, 1.0 - s)
        };
        // g'(s) = 2 (tau_other - tau_pair) > 0: the optimum lies below s
        if tau_other > tau_pair {
            hi = s;
        } else {
            lo = s;
        }
        if hi - lo < 1e-15 {
            break;
        }
    }
    // `lo` is on the feasible side of the optimum only when the cap binds (hi == scl_cap); `hi` never exceeds the cap
    let s = hi.min(scl_cap);
    let wp = clamp_shift(&xp, &up, box_simplex_tau(&xp, &up, s));
    let mut out = vec![0.0; x.len()];
    out[sf] = wp[0];
    out[rp] = wp[1];
    if !others.is_empty() {
        let wo = clamp_shift(&xo, &uo, box_simplex_tau(&xo, &uo, 1.0 - s));
        for (k, &i) in others.iter().enumerate() {
            out[i] = wo[k];
        }
    }
    out
}

/// Makes the agronomic constraints feasible (never silently): returns the caps and Sclerotinia cap actually enforced and a
/// human-readable note for every relaxation applied (empty when the request was feasible as given).
///
/// Feasible means `sum(u) >= 1` and `sum_{i not in pair} u_i + min(scl_cap, u_sf + u_rp) >= 1`.
fn resolve_feasible(
    crops: &[String],
    mut caps: Vec<f64>,
    scl_pair: Option<(usize, usize)>,
    scl_cap: f64,
) -> (Vec<f64>, f64, Vec<String>) {
    let mut notes = Vec::new();
    let cap_sum: f64 = caps.iter().sum();
    if cap_sum <= 1e-9 {
        notes.push("all per-crop share caps are zero; every cap was set to 1".to_string());
        caps.fill(1.0);
    } else if cap_sum < 1.0 - 1e-9 {
        notes.push(format!(
            "per-crop share caps sum to {cap_sum:.3} < 1 and cannot hold the whole farm; every cap was scaled up by {:.3}",
            1.0 / cap_sum
        ));
        let scale = 1.0 / cap_sum;
        for u in &mut caps {
            *u = (*u * scale).min(1.0);
        }
    }
    let mut scl = scl_cap;
    if let Some((sf, rp)) = scl_pair {
        let other: f64 = caps
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != sf && i != rp)
            .map(|(_, &u)| u)
            .sum();
        let need = 1.0 - other;
        if need > scl + 1e-9 {
            notes.push(format!(
                "the other crops can hold at most {other:.3} of the farm, so the {}+{} cap was raised from {scl:.3} to {need:.3}",
                crops[sf], crops[rp]
            ));
            scl = need.min(caps[sf] + caps[rp]);
        }
    }
    (caps, scl, notes)
}

/// Scenario matrix, weights and the feasible set of one portfolio problem.
struct Problem<'a> {
    margins: &'a [f64],
    weights: &'a [f64],
    mu: &'a [f64],
    n_scenarios: usize,
    n_crops: usize,
    caps: &'a [f64],
    scl_pair: Option<(usize, usize)>,
    scl_cap: f64,
}

/// Reusable buffers of the objective evaluation.
struct Scratch {
    z: Vec<f64>,
    /// `(portfolio margin, scenario index)`; contiguous so the tail selection is cache friendly.
    keys: Vec<(f64, u32)>,
}

impl Scratch {
    fn new(n_scenarios: usize) -> Self {
        Self {
            z: vec![0.0; n_scenarios],
            keys: Vec::with_capacity(n_scenarios),
        }
    }
}

const TAIL_BETA: f64 = 0.05;

/// Fills `scratch.z` with the portfolio margins `w^T r_s`, returns the mean, and leaves the scenarios of the lowest
/// `TAIL_BETA` probability mass sorted ascending in `scratch.keys[..k]` (returns `k`). Only that tail is sorted: a
/// `select_nth_unstable_by` partition isolates the `k` smallest in O(S), `k` grows until their weight covers the tail.
fn portfolio_tail(p: &Problem, w: &[f64], scratch: &mut Scratch) -> (f64, usize) {
    let (n, m) = (p.n_scenarios, p.n_crops);
    let mut mean = 0.0;
    scratch.keys.clear();
    for s in 0..n {
        let row = &p.margins[s * m..(s + 1) * m];
        let mut z = 0.0;
        for c in 0..m {
            z += w[c] * row[c];
        }
        scratch.z[s] = z;
        mean += p.weights[s] * z;
        scratch.keys.push((z, s as u32));
    }
    let cmp = |a: &(f64, u32), b: &(f64, u32)| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
    let mut k = ((TAIL_BETA * 1.5 * n as f64).ceil() as usize + 1).min(n);
    loop {
        if k >= n {
            scratch.keys.sort_unstable_by(cmp);
            k = n;
            break;
        }
        scratch.keys.select_nth_unstable_by(k - 1, cmp);
        let covered: f64 = scratch.keys[..k]
            .iter()
            .map(|&(_, s)| p.weights[s as usize])
            .sum();
        if covered >= TAIL_BETA {
            scratch.keys[..k].sort_unstable_by(cmp);
            break;
        }
        k = (k * 2).min(n);
    }
    (mean, k)
}

/// Objective `(1 - lambda) * E[w^T R] + lambda * CVaR_95(w^T R)` and, when `grad` is set, a supergradient of it.
fn eval_objective(
    p: &Problem,
    w: &[f64],
    lambda: f64,
    scratch: &mut Scratch,
    grad: Option<&mut Vec<f64>>,
) -> f64 {
    let (mean, k) = portfolio_tail(p, w, scratch);
    let want_grad = grad.is_some();
    let mut acc_w = 0.0_f64;
    let mut tail_z = 0.0_f64;
    let mut g_cvar = if want_grad {
        vec![0.0; p.n_crops]
    } else {
        Vec::new()
    };
    for &(z, s) in &scratch.keys[..k] {
        let s = s as usize;
        let take = (TAIL_BETA - acc_w).min(p.weights[s]).max(0.0);
        if take <= 0.0 {
            break;
        }
        tail_z += take * z;
        if want_grad {
            let row = &p.margins[s * p.n_crops..(s + 1) * p.n_crops];
            for c in 0..p.n_crops {
                g_cvar[c] += take * row[c];
            }
        }
        acc_w += take;
        if acc_w >= TAIL_BETA - 1e-12 {
            break;
        }
    }
    let denom = acc_w.max(1e-12);
    if let Some(g) = grad {
        g.clear();
        g.extend((0..p.n_crops).map(|c| (1.0 - lambda) * p.mu[c] + lambda * (g_cvar[c] / denom)));
    }
    (1.0 - lambda) * mean + lambda * (tail_z / denom)
}

/// Maximises `(1 - lambda) * E[w^T R] + lambda * CVaR_{0.95}(w^T R)` over the feasible polytope by projected
/// supergradient ascent (normalised steps, fixed backtracking set, best-iterate tracking) from the best of three starts.
/// The objective is concave and the projection exact, but the stopping rule is an iteration/step budget, not an
/// optimality certificate: the result is a high-quality heuristic (checked against an exact LP in the tests).
fn solve_mean_cvar(p: &Problem, lambda: f64, warm_start: Option<&[f64]>) -> Vec<f64> {
    let (n_crops, caps, scl_pair, scl_cap, mu) = (p.n_crops, p.caps, p.scl_pair, p.scl_cap, p.mu);
    let mut scratch = Scratch::new(p.n_scenarios);

    // Candidate starts: uniform feasible, greedy mean-maximizer vertex, and optional warm start
    let uniform = project_feasible(
        &vec![1.0 / n_crops as f64; n_crops],
        caps,
        scl_pair,
        scl_cap,
    );
    let mu_scale = mu.iter().map(|v| v.abs()).fold(1.0_f64, f64::max);
    let greedy_seed: Vec<f64> = mu.iter().map(|&v| v / mu_scale * 10.0).collect();
    let greedy = project_feasible(&greedy_seed, caps, scl_pair, scl_cap);

    let mut best_w = uniform.clone();
    let mut best_obj = eval_objective(p, &best_w, lambda, &mut scratch, None);
    for cand in [Some(greedy.as_slice()), warm_start].into_iter().flatten() {
        let c = project_feasible(cand, caps, scl_pair, scl_cap);
        let obj = eval_objective(p, &c, lambda, &mut scratch, None);
        if obj > best_obj {
            best_obj = obj;
            best_w = c;
        }
    }

    let mut w = best_w.clone();
    let mut grad: Vec<f64> = Vec::with_capacity(n_crops);
    let mut step = 0.35;
    for _ in 0..90 {
        let cur_obj = eval_objective(p, &w, lambda, &mut scratch, Some(&mut grad));
        if cur_obj > best_obj {
            best_obj = cur_obj;
            best_w = w.clone();
        }
        // The projection onto `sum(w) = 1` ignores a common shift of the gradient, so the step direction is the
        // mean-centred supergradient: without centring the (large, nearly equal) margins make a normalised step move almost
        // nowhere and the ascent crawls.
        let g_mean = grad.iter().sum::<f64>() / n_crops as f64;
        let gnorm = grad
            .iter()
            .map(|g| (g - g_mean).powi(2))
            .sum::<f64>()
            .sqrt();
        if gnorm < 1e-12 || step < 5e-4 {
            break;
        }
        let proposed: Vec<f64> = w
            .iter()
            .zip(&grad)
            .map(|(&wi, &gi)| wi + step * ((gi - g_mean) / gnorm))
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
        // Backtracking line search along the feasible convex segment (1 - gamma) * w + gamma * target
        let mut improved = false;
        let mut best_gamma_w = w.clone();
        let mut best_gamma_obj = cur_obj;
        for gamma in [1.0, 0.5, 0.25, 0.125, 0.05] {
            let cand: Vec<f64> = w
                .iter()
                .zip(&target)
                .map(|(&wi, &ti)| (1.0 - gamma) * wi + gamma * ti)
                .collect();
            let obj = eval_objective(p, &cand, lambda, &mut scratch, None);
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
            if best_gamma_obj - cur_obj < 0.0005 && step < 0.05 {
                break;
            }
        } else {
            step *= 0.45;
        }
    }
    polish_pairwise(p, lambda, best_w, best_obj, &mut scratch)
}

/// Pairwise-exchange polish. A supergradient ascent can stall at a kink of the piecewise-linear CVaR; moving mass from one
/// held crop to another along a feasible edge direction `e_j - e_i` is a concave 1-D problem (golden section), so repeated
/// sweeps leave a kink only when no single exchange improves the objective.
fn polish_pairwise(
    p: &Problem,
    lambda: f64,
    mut w: Vec<f64>,
    mut obj: f64,
    scratch: &mut Scratch,
) -> Vec<f64> {
    const PHI: f64 = 0.618_033_988_749_894_9;
    let m = p.n_crops;
    let mut rng =
        <rand_chacha::ChaCha8Rng as rand::SeedableRng>::seed_from_u64(0x0068_6f74_6172 + m as u64);
    let in_pair = |i: usize| p.scl_pair.is_some_and(|(a, b)| i == a || i == b);
    for _ in 0..3 {
        let mut improved = false;
        for i in 0..m {
            if w[i] <= 1e-12 {
                continue;
            }
            for j in 0..m {
                if i == j {
                    continue;
                }
                let mut dmax = w[i].min(p.caps[j] - w[j]);
                if let Some((a, b)) = p.scl_pair {
                    if in_pair(j) && !in_pair(i) {
                        dmax = dmax.min(p.scl_cap - (w[a] + w[b]));
                    }
                }
                if dmax <= 1e-9 {
                    continue;
                }
                let base = w.clone();
                let at = |d: f64, scratch: &mut Scratch| {
                    let mut c = base.clone();
                    c[i] -= d;
                    c[j] += d;
                    (eval_objective(p, &c, lambda, scratch, None), c)
                };
                // golden section for the max of the concave `d -> f(w + d (e_j - e_i))` on [0, dmax]
                let (mut lo, mut hi) = (0.0_f64, dmax);
                let mut x1 = hi - PHI * (hi - lo);
                let mut x2 = lo + PHI * (hi - lo);
                let (mut f1, mut f2) = (at(x1, scratch).0, at(x2, scratch).0);
                for _ in 0..14 {
                    if f1 < f2 {
                        lo = x1;
                        x1 = x2;
                        f1 = f2;
                        x2 = lo + PHI * (hi - lo);
                        f2 = at(x2, scratch).0;
                    } else {
                        hi = x2;
                        x2 = x1;
                        f2 = f1;
                        x1 = hi - PHI * (hi - lo);
                        f1 = at(x1, scratch).0;
                    }
                }
                let d_best = 0.5 * (lo + hi);
                let mut cands = vec![d_best, dmax];
                if f1.max(f2) < obj {
                    cands.clear();
                }
                for d in cands {
                    let (f, c) = at(d, scratch);
                    if f > obj + 1e-9 {
                        obj = f;
                        w = c;
                        improved = true;
                    }
                }
            }
        }
        if !improved {
            // kink that no single exchange leaves: gradient sampling. Supergradients taken at nearby feasible points
            // pick up the other faces of the kink; each candidate direction gets an exact (golden) line search.
            improved = sampled_direction_step(p, lambda, &mut w, &mut obj, scratch, &mut rng);
        }
        if !improved {
            break;
        }
    }
    w
}

/// One gradient-sampling ascent attempt from `w` (see `polish_pairwise`); returns whether `w` improved.
///
/// Supergradients at `w` and at nearby feasible points are collected; the ascent direction is the minimum-norm element of
/// their convex hull (the steepest-ascent direction of a kinked concave function, found by Frank–Wolfe on the hull), tried
/// at three step sizes with an exact golden-section line search each.
fn sampled_direction_step(
    p: &Problem,
    lambda: f64,
    w: &mut Vec<f64>,
    obj: &mut f64,
    scratch: &mut Scratch,
    rng: &mut rand_chacha::ChaCha8Rng,
) -> bool {
    use rand::Rng;
    const PHI: f64 = 0.618_033_988_749_894_9;
    let m = p.n_crops;
    // Only coordinates strictly inside their bounds can both gain and lose mass: the hull is taken over those, centred on
    // them (components at a bound would dominate the norm without being movable).
    let free: Vec<bool> = (0..m)
        .map(|i| w[i] > 1e-9 && w[i] < p.caps[i] - 1e-9)
        .collect();
    let n_free = free.iter().filter(|&&f| f).count();
    if n_free < 2 {
        return false;
    }
    let centred = |g: &[f64]| -> Vec<f64> {
        let mean = (0..m).filter(|&i| free[i]).map(|i| g[i]).sum::<f64>() / n_free as f64;
        (0..m)
            .map(|i| if free[i] { g[i] - mean } else { 0.0 })
            .collect()
    };
    let mut grads: Vec<Vec<f64>> = Vec::new();
    let mut grad = Vec::with_capacity(m);
    eval_objective(p, w, lambda, scratch, Some(&mut grad));
    grads.push(centred(&grad));
    for radius in [1e-6, 1e-5, 1e-4, 1e-3, 5e-3, 0.02] {
        for _ in 0..8 {
            let probe: Vec<f64> = w
                .iter()
                .map(|&v| v + radius * rng.random_range(-1.0..1.0))
                .collect();
            let c = project_feasible(&probe, p.caps, p.scl_pair, p.scl_cap);
            eval_objective(p, &c, lambda, scratch, Some(&mut grad));
            grads.push(centred(&grad));
        }
    }
    // minimum-norm point of the hull of `grads`
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let mut cur = grads[0].clone();
    for _ in 0..200 {
        let k = (0..grads.len())
            .min_by(|&a, &b| dot(&cur, &grads[a]).total_cmp(&dot(&cur, &grads[b])))
            .unwrap_or(0);
        let diff: Vec<f64> = grads[k].iter().zip(&cur).map(|(a, b)| a - b).collect();
        let dd = dot(&diff, &diff);
        if dd < 1e-24 {
            break;
        }
        let t = (-dot(&cur, &diff) / dd).clamp(0.0, 1.0);
        if t < 1e-9 {
            break;
        }
        for (c, d) in cur.iter_mut().zip(&diff) {
            *c += t * d;
        }
    }
    let norm = dot(&cur, &cur).sqrt();
    if norm < 1e-12 {
        return false;
    }
    for step in [0.3, 0.1, 0.03] {
        let proposed: Vec<f64> = w
            .iter()
            .zip(&cur)
            .map(|(&wi, &ci)| wi + step * ci / norm)
            .collect();
        let target = project_feasible(&proposed, p.caps, p.scl_pair, p.scl_cap);
        let at = |g: f64, scratch: &mut Scratch| {
            let cand: Vec<f64> = w
                .iter()
                .zip(&target)
                .map(|(&a, &b)| (1.0 - g) * a + g * b)
                .collect();
            (eval_objective(p, &cand, lambda, scratch, None), cand)
        };
        let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
        let mut x1 = hi - PHI * (hi - lo);
        let mut x2 = lo + PHI * (hi - lo);
        let (mut f1, mut f2) = (at(x1, scratch).0, at(x2, scratch).0);
        for _ in 0..16 {
            if f1 < f2 {
                lo = x1;
                x1 = x2;
                f1 = f2;
                x2 = lo + PHI * (hi - lo);
                f2 = at(x2, scratch).0;
            } else {
                hi = x2;
                x2 = x1;
                f2 = f1;
                x1 = hi - PHI * (hi - lo);
                f1 = at(x1, scratch).0;
            }
        }
        let (f, cand) = at(0.5 * (lo + hi), scratch);
        if f > *obj + 1e-9 {
            *obj = f;
            *w = cand;
            return true;
        }
    }
    false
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

/// Computes the Mean–CVaR optimal continuous hectare allocation and a 7-point efficient frontier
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

    // Resolve per-crop upper caps; relax infeasible requests explicitly (never silently)
    let caps: Vec<f64> = sc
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
    let sf_idx = sc.crops.iter().position(|c| c == "sunflower");
    let rp_idx = sc.crops.iter().position(|c| c == "rapeseed");
    let scl_pair = sf_idx.zip(rp_idx);
    let scl_cap_requested = constraints.max_sclerotinia_share.clamp(0.05, 1.0);
    let (caps, scl_cap, relaxation_notes) =
        resolve_feasible(&sc.crops, caps, scl_pair, scl_cap_requested);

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
    let problem = Problem {
        margins: &sc.margins,
        weights: &sc.weights,
        mu: &mu,
        n_scenarios,
        n_crops,
        caps: &caps,
        scl_pair,
        scl_cap,
    };
    let mut prev_w: Option<Vec<f64>> = None;
    for &lam in &LAMBDAS {
        let w = solve_mean_cvar(&problem, lam, prev_w.as_deref());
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
    let opt_w = solve_mean_cvar(&problem, target_lam, prev_w.as_deref());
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
        solver: "projected-supergradient".to_string(),
        constraints_relaxed: !relaxation_notes.is_empty(),
        relaxation_notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prepare_farm_json;
    use proptest::prelude::*;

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
        assert!(
            w[2] + w[3] <= 0.35 + 1e-5,
            "sclerotinia sum = {}",
            w[2] + w[3]
        );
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
        assert_eq!(res.solver, "projected-supergradient");
        assert!(!res.constraints_relaxed);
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

    // ---- projection properties -------------------------------------------------------------------------------------------

    /// Caps in (0.05, 1] summing to >= 1, plus an optional Sclerotinia pair/cap, made feasible exactly as production does.
    #[allow(clippy::type_complexity)]
    fn feasible_set(
        raw_caps: &[f64],
        pair: Option<(usize, usize)>,
        cap: f64,
    ) -> (Vec<f64>, Option<(usize, usize)>, f64) {
        let names: Vec<String> = (0..raw_caps.len()).map(|i| format!("c{i}")).collect();
        let (caps, scl, _) = resolve_feasible(&names, raw_caps.to_vec(), pair, cap);
        (caps, pair, scl)
    }

    fn dist2(a: &[f64], b: &[f64]) -> f64 {
        a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum()
    }

    fn assert_feasible(w: &[f64], caps: &[f64], pair: Option<(usize, usize)>, scl: f64) {
        let sum: f64 = w.iter().sum();
        assert!((sum - 1.0).abs() < 1e-9, "sum = {sum}");
        for (i, (&wi, &ui)) in w.iter().zip(caps).enumerate() {
            assert!(
                wi >= -1e-12 && wi <= ui + 1e-12,
                "w[{i}] = {wi} outside [0, {ui}]"
            );
        }
        if let Some((a, b)) = pair {
            assert!(
                w[a] + w[b] <= scl + 1e-9,
                "scl share {} > {scl}",
                w[a] + w[b]
            );
        }
    }

    /// Reference projection by Dykstra's algorithm onto (box-simplex) ∩ (w[a] + w[b] <= c).
    fn dykstra(x: &[f64], caps: &[f64], pair: (usize, usize), c: f64) -> Vec<f64> {
        let m = x.len();
        let (mut p, mut q) = (vec![0.0; m], vec![0.0; m]);
        let mut z = x.to_vec();
        for _ in 0..30_000 {
            let y: Vec<f64> = z.iter().zip(&p).map(|(a, b)| a + b).collect();
            let a = project_box_simplex(&y, caps);
            for i in 0..m {
                p[i] = y[i] - a[i];
            }
            let mut y2: Vec<f64> = a.iter().zip(&q).map(|(a, b)| a + b).collect();
            let over = y2[pair.0] + y2[pair.1] - c;
            if over > 0.0 {
                y2[pair.0] -= over / 2.0;
                y2[pair.1] -= over / 2.0;
            }
            let delta: f64 = a.iter().zip(&z).map(|(u, v)| (u - v).abs()).sum();
            for i in 0..m {
                q[i] = a[i] + q[i] - y2[i];
            }
            z = y2;
            if delta < 1e-15 {
                break;
            }
        }
        // `z` satisfies the cap; one more box-simplex step makes the sum/box constraints exact
        project_box_simplex(&z, caps)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn projection_is_feasible_idempotent_and_closest(
            m in 2usize..=7,
            xs in prop::collection::vec(-2.0f64..2.0, 7),
            us in prop::collection::vec(0.05f64..1.0, 7),
            use_pair in any::<bool>(),
            cap in 0.05f64..1.0,
            probes in prop::collection::vec(prop::collection::vec(-1.0f64..2.0, 7), 24),
        ) {
            let x = &xs[..m];
            let pair = (use_pair && m >= 3).then_some((0, 1));
            let (caps, pair, scl) = feasible_set(&us[..m], pair, cap);
            let w = project_feasible(x, &caps, pair, scl);
            assert_feasible(&w, &caps, pair, scl);
            // idempotent
            let w2 = project_feasible(&w, &caps, pair, scl);
            prop_assert!(dist2(&w, &w2) < 1e-14, "not idempotent: {}", dist2(&w, &w2));
            // closest feasible point: no other feasible point is nearer to x
            let d = dist2(&w, x);
            for probe in &probes {
                let v = project_feasible(&probe[..m], &caps, pair, scl);
                prop_assert!(d <= dist2(&v, x) + 1e-9, "{d} vs {}", dist2(&v, x));
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn projection_matches_dykstra_reference(
            m in 3usize..=5,
            xs in prop::collection::vec(-1.5f64..1.5, 5),
            us in prop::collection::vec(0.1f64..1.0, 5),
            cap in 0.05f64..0.9,
        ) {
            let (caps, pair, scl) = feasible_set(&us[..m], Some((0, 1)), cap);
            let x = &xs[..m];
            let w = project_feasible(x, &caps, pair, scl);
            let r = dykstra(x, &caps, pair.unwrap(), scl);
            // Dykstra converges linearly: compare objective values (distance to x) and, loosely, the points
            prop_assert!(dist2(&w, x) <= dist2(&r, x) + 1e-7, "{} vs {}", dist2(&w, x), dist2(&r, x));
            prop_assert!(dist2(&w, &r) < 1e-4, "points differ by {}", dist2(&w, &r));
        }
    }

    #[test]
    fn sclerotinia_cap_is_exact_not_a_heuristic_repair() {
        // x pulls hard towards the two Sclerotinia hosts; the exact projection puts them exactly on the cap
        let caps = [0.5, 0.5, 0.5, 0.5];
        let w = project_feasible(&[2.0, 2.0, 0.0, 0.0], &caps, Some((0, 1)), 0.35);
        assert!((w[0] + w[1] - 0.35).abs() < 1e-9, "{w:?}");
        assert!(
            (w[0] - w[1]).abs() < 1e-9,
            "symmetric input stays symmetric: {w:?}"
        );
        assert!((w[2] + w[3] - 0.65).abs() < 1e-9, "{w:?}");
    }

    // ---- explicit constraint relaxation ----------------------------------------------------------------------------------

    #[test]
    fn infeasible_caps_are_relaxed_with_a_note_not_silently() {
        let names: Vec<String> = ["sunflower", "rapeseed", "maize"]
            .map(String::from)
            .to_vec();
        // default caps .25 / .25 / .50: only sf + rp = 0.5 > 0.35 can fill the farm
        let (caps, scl, notes) =
            resolve_feasible(&names, vec![0.25, 0.25, 0.5], Some((0, 1)), 0.35);
        assert_eq!(caps, vec![0.25, 0.25, 0.5]);
        assert!((scl - 0.5).abs() < 1e-12, "{scl}");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("sunflower+rapeseed"), "{notes:?}");
        // caps that cannot hold the farm at all
        let (caps, _, notes) = resolve_feasible(&names, vec![0.2, 0.2, 0.2], None, 1.0);
        assert!((caps.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        assert_eq!(notes.len(), 1);
        // a feasible request is untouched and silent
        let (_, scl, notes) = resolve_feasible(&names, vec![0.4, 0.4, 0.7], Some((0, 1)), 0.35);
        assert_eq!(scl, 0.35);
        assert!(notes.is_empty());
    }

    #[test]
    fn result_flags_relaxed_constraints() {
        let f = baragan();
        let pool: Vec<String> = ["sunflower", "rapeseed", "maize"]
            .map(String::from)
            .to_vec();
        let cfg = QuantConfig {
            paths: 128,
            from_year: 2026,
            to_year: 2030,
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
        .unwrap();
        assert!(res.constraints_relaxed);
        assert!(!res.relaxation_notes.is_empty());
        let share = |c: &str| {
            res.allocations
                .iter()
                .find(|a| a.crop == c)
                .map_or(0.0, |a| a.share)
        };
        assert!((share("sunflower") + share("rapeseed") - 0.5).abs() < 0.002);
        let json = serde_json::to_value(&res).unwrap();
        assert_eq!(json["constraintsRelaxed"], true);
        assert!(json["relaxationNotes"].is_array());
        assert_eq!(json["solver"], "projected-supergradient");
    }

    // ---- exact LP oracle -------------------------------------------------------------------------------------------------

    /// Rockafellar–Uryasev LP for `max (1-l) E[w r] + l (eta - 1/beta E[u])`, `u_s >= eta - w r_s, u_s >= 0`, over the
    /// polytope, solved with `minilp` (pure-Rust simplex).
    fn lp_optimum(p: &Problem, lambda: f64) -> f64 {
        use minilp::{ComparisonOp, OptimizationDirection, Problem as Lp};
        let (s_n, m) = (p.n_scenarios, p.n_crops);
        let mut lp = Lp::new(OptimizationDirection::Maximize);
        let w: Vec<_> = (0..m)
            .map(|c| {
                let coeff: f64 = (0..s_n)
                    .map(|s| p.weights[s] * p.margins[s * m + c])
                    .sum::<f64>()
                    * (1.0 - lambda);
                lp.add_var(coeff, (0.0, p.caps[c]))
            })
            .collect();
        let eta = lp.add_var(lambda, (f64::NEG_INFINITY, f64::INFINITY));
        let u: Vec<_> = (0..s_n)
            .map(|s| lp.add_var(-lambda * p.weights[s] / TAIL_BETA, (0.0, f64::INFINITY)))
            .collect();
        let ones: Vec<_> = w.iter().map(|&v| (v, 1.0)).collect();
        lp.add_constraint(ones.as_slice(), ComparisonOp::Eq, 1.0);
        if let Some((a, b)) = p.scl_pair {
            lp.add_constraint([(w[a], 1.0), (w[b], 1.0)], ComparisonOp::Le, p.scl_cap);
        }
        for (s, &us) in u.iter().enumerate() {
            // u_s + w . r_s - eta >= 0
            let mut row: Vec<_> = (0..m).map(|c| (w[c], p.margins[s * m + c])).collect();
            row.push((us, 1.0));
            row.push((eta, -1.0));
            lp.add_constraint(row.as_slice(), ComparisonOp::Ge, 0.0);
        }
        let sol = lp.solve().expect("LP solves");
        sol.objective()
    }

    /// Deterministic heavy-tailed, correlated scenario matrix with non-uniform weights.
    fn synthetic(s_n: usize, m: usize, seed: u64) -> (Vec<f64>, Vec<f64>) {
        use rand::{Rng, SeedableRng};
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(seed);
        let loadings: Vec<f64> = (0..m).map(|_| rng.random_range(0.3..1.2)).collect();
        let means: Vec<f64> = (0..m).map(|_| rng.random_range(100.0..500.0)).collect();
        let mut margins = Vec::with_capacity(s_n * m);
        for _ in 0..s_n {
            let common: f64 = rng.random_range(-1.0..1.0f64).powi(3) * 600.0;
            for c in 0..m {
                let idio: f64 = rng.random_range(-1.0..1.0f64).powi(3) * 300.0;
                margins.push(means[c] + loadings[c] * common + idio);
            }
        }
        let raw: Vec<f64> = (0..s_n).map(|_| rng.random_range(0.5..1.5)).collect();
        let tot: f64 = raw.iter().sum();
        (margins, raw.iter().map(|v| v / tot).collect())
    }

    #[test]
    fn solver_matches_the_exact_lp_within_1e3_including_the_sclerotinia_cap() {
        let s_n = 200;
        for (seed, m, pair, scl, u) in [
            (1u64, 3usize, None, 1.0, 0.5),
            (2, 4, Some((0, 1)), 0.35, 0.5),
            (3, 4, Some((0, 1)), 0.30, 0.5),
            (4, 4, Some((1, 2)), 0.45, 0.5),
            (5, 3, Some((0, 2)), 0.20, 0.5),
            // loose caps: interior optima (not vertices)
            (6, 4, None, 1.0, 1.0),
            (7, 4, Some((0, 1)), 0.5, 0.8),
            (8, 4, Some((2, 3)), 0.4, 1.0),
            (9, 4, Some((0, 3)), 0.3, 0.6),
            (10, 4, Some((1, 2)), 0.5, 0.7),
            (11, 3, Some((0, 1)), 0.45, 0.9),
            (12, 4, None, 1.0, 0.45),
            (13, 4, Some((0, 1)), 0.25, 1.0),
            (14, 4, Some((2, 3)), 0.6, 1.0),
            (15, 3, None, 1.0, 1.0),
            (16, 4, Some((0, 2)), 0.35, 0.55),
            (17, 4, Some((1, 3)), 0.55, 1.0),
            (18, 4, Some((0, 1)), 0.7, 1.0),
        ] {
            let (margins, weights) = synthetic(s_n, m, seed);
            let mu: Vec<f64> = (0..m)
                .map(|c| (0..s_n).map(|s| weights[s] * margins[s * m + c]).sum())
                .collect();
            let names: Vec<String> = (0..m).map(|i| format!("c{i}")).collect();
            let (caps, scl_cap, _) = resolve_feasible(&names, vec![u; m], pair, scl);
            let p = Problem {
                margins: &margins,
                weights: &weights,
                mu: &mu,
                n_scenarios: s_n,
                n_crops: m,
                caps: &caps,
                scl_pair: pair,
                scl_cap,
            };
            let mut scratch = Scratch::new(s_n);
            let mut prev: Option<Vec<f64>> = None;
            for lambda in [0.0, 0.2, 0.5, 0.8, 1.0] {
                let w = solve_mean_cvar(&p, lambda, prev.as_deref());
                assert_feasible(&w, &caps, pair, scl_cap);
                let heur = eval_objective(&p, &w, lambda, &mut scratch, None);
                let exact = lp_optimum(&p, lambda);
                let gap = (exact - heur) / exact.abs().max(1.0);
                assert!(
                    gap > -1e-6,
                    "heuristic beats the LP?! seed {seed} lambda {lambda}: {heur} > {exact}"
                );
                assert!(
                    gap < 1e-3,
                    "seed {seed} m {m} cap {scl_cap} lambda {lambda}: heuristic {heur:.4} vs LP {exact:.4} (rel gap {gap:.2e})"
                );
                prev = Some(w);
            }
        }
    }

    #[test]
    fn tail_selection_equals_a_full_sort() {
        // the partial-selection tail must give the same objective as sorting every scenario
        let (s_n, m) = (997, 3);
        let (margins, weights) = synthetic(s_n, m, 9);
        let mu = vec![0.0; m];
        let caps = vec![1.0; m];
        let p = Problem {
            margins: &margins,
            weights: &weights,
            mu: &mu,
            n_scenarios: s_n,
            n_crops: m,
            caps: &caps,
            scl_pair: None,
            scl_cap: 1.0,
        };
        let w = [0.2, 0.5, 0.3];
        let mut scratch = Scratch::new(s_n);
        let obj = eval_objective(&p, &w, 1.0, &mut scratch, None);
        let z: Vec<f64> = (0..s_n)
            .map(|s| (0..m).map(|c| w[c] * margins[s * m + c]).sum())
            .collect();
        let (_, cvar) = stats::wvar_cvar(&z, &weights, TAIL_BETA);
        assert!(
            (obj - cvar).abs() < 1e-9 * cvar.abs().max(1.0),
            "{obj} vs {cvar}"
        );
    }
}
