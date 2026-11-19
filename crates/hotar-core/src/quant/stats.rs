//! Weighted sample statistics of the quant engine.
//!
//! With stratified CMIP6 allocation every model gets the same number of paths and each path carries the weight
//! `W_model x N / n_model` (mean 1), so the ensemble statistics are exact importance-weighted estimators while every
//! model's own statistics rest on `N / G` paths (Cochran 1977, stratified sampling with disproportionate allocation).

/// Weighted `q`-quantile: the smallest value whose cumulative weight reaches `q` of the total (equal weights give the
/// usual order statistic).
pub fn wquantile(vals: &[f64], w: &[f64], q: f64) -> f64 {
    wquantiles(vals, w, &[q])[0]
}

/// Several weighted quantiles with one sort.
pub fn wquantiles(vals: &[f64], w: &[f64], qs: &[f64]) -> Vec<f64> {
    if vals.is_empty() {
        return vec![0.0; qs.len()];
    }
    let mut idx: Vec<usize> = (0..vals.len()).collect();
    idx.sort_unstable_by(|&a, &b| vals[a].total_cmp(&vals[b]));
    let total: f64 = w.iter().sum::<f64>().max(1e-300);
    qs.iter()
        .map(|&q| {
            let target = q.clamp(0.0, 1.0) * total;
            let mut cum = 0.0;
            for &i in &idx {
                cum += w[i];
                if cum >= target - 1e-9 * total {
                    return vals[i];
                }
            }
            vals[idx[idx.len() - 1]]
        })
        .collect()
}

pub fn wmean(vals: &[f64], w: &[f64]) -> f64 {
    let sw: f64 = w.iter().sum();
    if sw <= 0.0 {
        return 0.0;
    }
    vals.iter().zip(w).map(|(v, w)| v * w).sum::<f64>() / sw
}

pub fn wsd(vals: &[f64], w: &[f64]) -> f64 {
    let m = wmean(vals, w);
    let sw: f64 = w.iter().sum();
    if sw <= 0.0 {
        return 0.0;
    }
    (vals
        .iter()
        .zip(w)
        .map(|(v, w)| w * (v - m).powi(2))
        .sum::<f64>()
        / sw)
        .sqrt()
}

/// Weighted share of `pred`.
pub fn wshare(vals: &[f64], w: &[f64], pred: impl Fn(f64) -> bool) -> f64 {
    let sw: f64 = w.iter().sum();
    if sw <= 0.0 {
        return 0.0;
    }
    vals.iter()
        .zip(w)
        .filter(|(v, _)| pred(**v))
        .map(|(_, w)| w)
        .sum::<f64>()
        / sw
}

/// Weighted lower-tail VaR and CVaR at level `alpha`: VaR = the `alpha` quantile, CVaR = the mean of exactly `alpha`
/// of the total weight in the lower tail, the boundary atom entering with the fraction that completes the tail
/// (Rockafellar & Uryasev 2002, Prop. 8: no overshoot from ties or from unequal weights).
pub fn wvar_cvar(vals: &[f64], w: &[f64], alpha: f64) -> (f64, f64) {
    if vals.is_empty() {
        return (0.0, 0.0);
    }
    let mut idx: Vec<usize> = (0..vals.len()).collect();
    idx.sort_unstable_by(|&a, &b| vals[a].total_cmp(&vals[b]));
    let total: f64 = w.iter().sum::<f64>().max(1e-300);
    let target = alpha.clamp(1e-9, 1.0) * total;
    let (mut cum, mut s) = (0.0, 0.0);
    let mut var = vals[idx[0]];
    for &i in &idx {
        let take = (target - cum).min(w[i]);
        if take <= 0.0 {
            break;
        }
        s += take * vals[i];
        cum += take;
        var = vals[i];
    }
    (var, if cum > 0.0 { s / cum } else { var })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_weights_give_order_statistics() {
        let v: Vec<f64> = (0..=100).map(f64::from).collect();
        let w = vec![1.0; v.len()];
        assert_eq!(wquantile(&v, &w, 0.1), 10.0);
        assert_eq!(wquantile(&v, &w, 0.5), 50.0);
        assert!((wmean(&v, &w) - 50.0).abs() < 1e-12);
        let (var, cvar) = wvar_cvar(&v, &w, 0.05);
        assert_eq!(var, 5.0);
        // exactly 5 % of the weight (5.05 of 101 values): 0..=4 in full and 0.05 of the value 5
        assert!((cvar - (10.0 + 0.05 * 5.0) / 5.05).abs() < 1e-9, "{cvar}");
    }

    #[test]
    fn cvar_tail_mass_is_exact_with_ties_and_unequal_weights() {
        // a heavy tied atom at the bottom must enter only with the share that completes the tail
        let v = [-100.0, -100.0, 0.0, 10.0];
        let w = [3.0, 3.0, 2.0, 92.0];
        let (var, cvar) = wvar_cvar(&v, &w, 0.05);
        assert_eq!(var, -100.0);
        assert!((cvar + 100.0).abs() < 1e-12);
        let (_, c10) = wvar_cvar(&v, &w, 0.08);
        assert!((c10 + 75.0).abs() < 1e-9, "{c10}"); // 6 at -100, 2 at 0
    }

    #[test]
    fn weights_move_the_quantiles() {
        // value 0 with weight 9, value 10 with weight 1: the median is 0, the 95 % quantile 10
        let v = [0.0, 10.0];
        let w = [9.0, 1.0];
        assert_eq!(wquantile(&v, &w, 0.5), 0.0);
        assert_eq!(wquantile(&v, &w, 0.95), 10.0);
        assert!((wmean(&v, &w) - 1.0).abs() < 1e-12);
        assert!((wshare(&v, &w, |x| x > 5.0) - 0.1).abs() < 1e-12);
    }
}
