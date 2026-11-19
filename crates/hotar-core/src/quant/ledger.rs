//! Farm ledger of the quant engine: from per-season yields and costs to the net income of every path-year, with the
//! optional technology trend, decoupled subsidy and crop insurance, plus the Shapley attribution of the bad-year tail.
//!
//! **Insurance** follows the US federal crop-insurance design (USDA RMA; Coble et al. 2010), which EU CAP risk tools
//! broadly mirror:
//! * APH yield = rolling mean of the last 5 years of the path (padded with the first years' mean), so a drying
//!   climate slowly erodes the guarantee, as it does in reality;
//! * yield protection: indemnity = max(0, coverage x APH - yield) x projected price;
//! * revenue protection (harvest-price option): guarantee = coverage x APH x max(projected, harvest price),
//!   indemnity = max(0, guarantee - yield x harvest price);
//! * the projected price is the conditional mean of the harvest price given last year's price (the futures price at
//!   planting of a mean-reverting market);
//! * premium = fair premium (mean indemnity of that year and crop over all paths) x (1 + load) x (1 - state share).
//!
//! **Attribution.** For a path-year, `net - mean` splits exactly into: the trend of the yearly mean (climate, CO2 and
//! real costs over time) plus, per crop step, the two-player Shapley values of `yield x price` and `cost x cost index`
//! around the year's means (Shapley 1953; for a product `a b` around `(ā, b̄)`: `φ_a = (a - ā)(b + b̄)/2`), plus the
//! insurance deviation. The covariance and rounding residual is booked on prices (it is the price-yield natural hedge).
//! The attribution reported is the mean over the worst 5 % of path-years.

use super::{SeasonPaths, WorldYear};
use crate::round1;
use serde::{Deserialize, Serialize};

/// Insurance outcome of a rotation (today's money, $/ha/year, farm average over the rotation).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsuranceStats {
    pub coverage: f64,
    pub kind: String,
    /// Premium paid by the farmer.
    pub farmer_premium: f64,
    /// Fair premium (expected indemnity).
    pub fair_premium: f64,
    pub mean_indemnity: f64,
    /// Share of path-years with an indemnity.
    pub p_claim: f64,
}

/// One channel of the bad-year attribution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskChannel {
    /// `trend` | `weather` | `prices` | `inputCosts` | `insurance`
    pub id: String,
    /// Mean contribution to the bad-year shortfall, $/ha (negative = pushes income down).
    pub usd_ha: f64,
    /// Share of the shortfall (can be negative for a channel that cushions the bad years).
    pub share: f64,
}

/// Where the worst 5 % of path-years come from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskAttribution {
    /// Mean net of the worst 5 % path-years and mean net of all, $/ha.
    pub tail_mean: f64,
    pub mean: f64,
    pub channels: Vec<RiskChannel>,
    /// Channel with the largest share of the shortfall.
    pub top_driver: String,
}

pub(crate) struct LedgerCfg<'a> {
    pub crop_idx: &'a [usize],
    /// Variance-calibration factor of every step's yield anomalies (1 = none).
    pub yield_var: &'a [f64],
    pub tech_trend_yr: f64,
    pub subsidy_usd_ha: f64,
    /// Annual cash land rent, $/ha/year in today's money (fixed operating outflow).
    pub land_rent_usd_ha: f64,
    /// Fraction of expected harvest pre-sold at planting (`proj_prices`), 0.0..=0.80.
    pub forward_share: f64,
    pub coverage: f64,
    pub revenue: bool,
    pub load: f64,
    pub state_share: f64,
    pub attribution: bool,
    /// Path weights (stratified model allocation; mean 1).
    pub path_w: &'a [f64],
}

pub(crate) struct Ledger {
    pub nets: Vec<f64>,
    /// Farm-average gross crop revenue (today's money, $/ha) `[path][year]` for policy transition carry-over.
    pub gross_rev: Vec<f64>,
    /// Rolling APH yield ratio vs initial baseline `[path][year]` (1.0 when uninsured).
    pub aph_ratio: Vec<f64>,
    pub insurance: Option<InsuranceStats>,
    pub attribution: Option<RiskAttribution>,
}

const APH_YEARS: usize = 5;

pub(crate) fn build_ledger(lc: &LedgerCfg, sp: &SeasonPaths, worlds: &[Vec<WorldYear>]) -> Ledger {
    let (k, ny, np) = (sp.k, sp.n_years, worlds.len());
    let kf = k as f64;
    let sw: f64 = lc.path_w.iter().sum::<f64>().max(1e-12);
    let tech: Vec<f64> = (0..ny)
        .map(|t| (1.0 + lc.tech_trend_yr.clamp(-0.05, 0.05)).powi(t as i32 + 1))
        .collect();
    // variance calibration: scale each year's yield anomalies *within each CMIP6 model* (the factor was measured on
    // historical weather, so it must scale weather variability only and leave the spread between climate models, and
    // the climate trend, untouched). Scaling is multiplicative (in logs): y' = c · m_g · (y / m_g)^λ with the
    // geometric mean m_g, then c restores the arithmetic mean exactly - yields stay positive and no clipping at zero
    // moves the mean (v3 clipped years below m/2 at λ = 2).
    let calibrate = lc.yield_var.iter().any(|v| (v - 1.0).abs() > 1e-9);
    let mut yv = sp.yields.clone();
    if calibrate {
        let model_of: Vec<usize> = worlds.iter().map(|w| usize::from(w[0].model)).collect();
        let mut groups: Vec<usize> = model_of.clone();
        groups.sort_unstable();
        groups.dedup();
        let members: Vec<Vec<usize>> = groups
            .iter()
            .map(|g| (0..np).filter(|&p| model_of[p] == *g).collect())
            .collect();
        const FLOOR: f64 = 0.01; // t/ha: a failed season stays (near) zero
        for t in 0..ny {
            for s in 0..k {
                let lam = lc.yield_var[s].clamp(0.2, 3.0);
                for mem in &members {
                    let pos: Vec<f64> = mem.iter().map(|&p| sp.yields[sp.idx(p, t, s)]).collect();
                    let mean = pos.iter().sum::<f64>() / pos.len().max(1) as f64;
                    if mean <= FLOOR {
                        continue;
                    }
                    let lg = pos.iter().map(|y| y.max(FLOOR).ln()).sum::<f64>() / pos.len() as f64;
                    let scaled: Vec<f64> = pos
                        .iter()
                        .map(|y| (lg + lam * (y.max(FLOOR).ln() - lg)).exp())
                        .collect();
                    let ms = scaled.iter().sum::<f64>() / scaled.len() as f64;
                    let c = if ms > 0.0 { mean / ms } else { 1.0 };
                    for (&p, v) in mem.iter().zip(scaled) {
                        yv[sp.idx(p, t, s)] = v * c;
                    }
                }
            }
        }
    }
    let y_adj = |p: usize, t: usize, s: usize| yv[sp.idx(p, t, s)] * tech[t];

    // ---- insurance: indemnities, then premiums from the fair premium of each (year, step) ----
    let cov = lc.coverage.clamp(0.0, 0.9);
    let insured = cov > 0.0;
    let mut indem = Vec::new();
    let mut premium = vec![0.0; ny * k];
    let mut fair = vec![0.0; ny * k];
    let mut aph_ratio = vec![1.0_f64; np * ny];
    if insured {
        let warm = APH_YEARS.min(ny);
        // the starting APH is the path-weighted mean of the first years (a 2 %-weight model must not count 20 %)
        let base_aph: Vec<f64> = (0..k)
            .map(|s| {
                let mut sum = 0.0;
                for p in 0..np {
                    for t in 0..warm {
                        sum += y_adj(p, t, s) * lc.path_w[p];
                    }
                }
                sum / (sw * warm as f64).max(1e-12)
            })
            .collect();
        indem = vec![0.0; np * ny * k];
        aph_ratio.fill(0.0);
        for p in 0..np {
            for s in 0..k {
                let c = lc.crop_idx[s];
                let mut hist = [0.0_f64; APH_YEARS];
                hist.fill(base_aph[s]);
                for t in 0..ny {
                    let aph = hist.iter().sum::<f64>() / APH_YEARS as f64;
                    if base_aph[s] > 1e-6 {
                        aph_ratio[p * ny + t] += (aph / base_aph[s]) / kf;
                    } else {
                        aph_ratio[p * ny + t] += 1.0 / kf;
                    }
                    let wy = &worlds[p][t];
                    let (proj, harv) = (wy.proj_prices[c], wy.prices[c]);
                    let y = y_adj(p, t, s);
                    let i = if lc.revenue {
                        (cov * aph * proj.max(harv) - y * harv).max(0.0)
                    } else {
                        (cov * aph - y).max(0.0) * proj
                    };
                    indem[sp.idx(p, t, s)] = i;
                    hist[t % APH_YEARS] = y;
                }
            }
        }
        for t in 0..ny {
            for s in 0..k {
                let m = (0..np)
                    .map(|p| indem[sp.idx(p, t, s)] * lc.path_w[p])
                    .sum::<f64>()
                    / sw;
                fair[t * k + s] = m;
                premium[t * k + s] =
                    m * (1.0 + lc.load.clamp(0.0, 2.0)) * (1.0 - lc.state_share.clamp(0.0, 1.0));
            }
        }
    }
    let ins_net = |p: usize, t: usize, s: usize| {
        if insured {
            indem[sp.idx(p, t, s)] - premium[t * k + s]
        } else {
            0.0
        }
    };
    // Realised-production forward contract: fixes `fwd` share of harvested crop at planting (`proj_prices`),
    // eliminating harvest-price volatility on that share without artificial short-squeeze buyback on total wipeouts
    // and with zero arbitrage bias (E[proj] = E[harv]).
    let fwd = lc.forward_share.clamp(0.0, 0.80);
    let eff_rev = |y: f64, _t: usize, s: usize, wy: &WorldYear| -> f64 {
        let c = lc.crop_idx[s];
        let harv = wy.prices[c];
        if fwd <= 0.0 {
            return y * harv;
        }
        let proj = wy.proj_prices[c];
        y * (fwd * proj + (1.0 - fwd) * harv)
    };

    // ---- nets ----
    let mut nets = Vec::with_capacity(np * ny);
    let mut gross_rev = Vec::with_capacity(np * ny);
    let fixed_shift = lc.subsidy_usd_ha - lc.land_rent_usd_ha.max(0.0);
    for (p, path) in worlds.iter().enumerate() {
        for (t, wy) in path.iter().enumerate() {
            let mut sum = 0.0;
            let mut rev_sum = 0.0;
            for s in 0..k {
                let y = y_adj(p, t, s);
                let rev = eff_rev(y, t, s, wy);
                let cost = sp.costs[sp.idx(p, t, s)];
                rev_sum += rev;
                sum += rev - cost * wy.cost_mult + ins_net(p, t, s);
            }
            gross_rev.push(rev_sum / kf * wy.deflator);
            nets.push(round1(sum / kf * wy.deflator + fixed_shift));
        }
    }

    let insurance = insured.then(|| {
        let (mut prem, mut fr, mut ind, mut claims) = (0.0, 0.0, 0.0, 0.0);
        for p in 0..np {
            let pw = lc.path_w[p];
            for t in 0..ny {
                let d = worlds[p][t].deflator / kf * pw;
                let mut any = false;
                for s in 0..k {
                    prem += premium[t * k + s] * d;
                    fr += fair[t * k + s] * d;
                    let i = indem[sp.idx(p, t, s)];
                    ind += i * d;
                    any |= i > 0.0;
                }
                if any {
                    claims += pw;
                }
            }
        }
        let n = sw * ny.max(1) as f64;
        InsuranceStats {
            coverage: cov,
            kind: if lc.revenue { "revenue" } else { "yield" }.to_string(),
            farmer_premium: round1(prem / n),
            fair_premium: round1(fr / n),
            mean_indemnity: round1(ind / n),
            p_claim: (claims / n * 1000.0).round() / 1000.0 + 0.0,
        }
    });

    let attribution =
        (lc.attribution && np >= 20).then(|| attribute(lc, sp, worlds, &nets, &y_adj, &ins_net));
    Ledger {
        nets,
        gross_rev,
        aph_ratio,
        insurance,
        attribution,
    }
}

fn attribute(
    lc: &LedgerCfg,
    sp: &SeasonPaths,
    worlds: &[Vec<WorldYear>],
    nets: &[f64],
    y_adj: &dyn Fn(usize, usize, usize) -> f64,
    ins_net: &dyn Fn(usize, usize, usize) -> f64,
) -> RiskAttribution {
    let (k, ny, np) = (sp.k, sp.n_years, worlds.len());
    let kf = k as f64;
    let pw = lc.path_w;
    let swt: f64 = pw.iter().sum::<f64>().max(1e-12);
    // weighted year means of every factor
    let (mut ybar, mut pbar, mut cbar, mut ibar) = (
        vec![0.0; ny * k],
        vec![0.0; ny * k],
        vec![0.0; ny * k],
        vec![0.0; ny * k],
    );
    let mut mbar = vec![0.0; ny];
    let mut net_t = vec![0.0; ny];
    for p in 0..np {
        let a = pw[p] / swt;
        for t in 0..ny {
            let wy = &worlds[p][t];
            mbar[t] += wy.cost_mult * a;
            net_t[t] += nets[p * ny + t] * a;
            for s in 0..k {
                let j = t * k + s;
                ybar[j] += y_adj(p, t, s) * a;
                pbar[j] += wy.prices[lc.crop_idx[s]] * a;
                cbar[j] += sp.costs[sp.idx(p, t, s)] * a;
                ibar[j] += ins_net(p, t, s) * a;
            }
        }
    }
    let mean = net_t.iter().sum::<f64>() / ny.max(1) as f64;

    let yw: Vec<f64> = pw
        .iter()
        .flat_map(|&w| std::iter::repeat_n(w, ny))
        .collect();
    let cut = super::stats::wquantile(nets, &yw, 0.05);

    // trend, weather, prices, inputCosts, insurance
    let mut acc = [0.0_f64; 5];
    let mut tail_sum = 0.0;
    let mut n_tail = 0.0_f64;
    for p in 0..np {
        let w = pw[p];
        for t in 0..ny {
            let net = nets[p * ny + t];
            if net > cut {
                continue;
            }
            n_tail += w;
            tail_sum += net * w;
            let wy = &worlds[p][t];
            let d = wy.deflator / kf;
            let mut ch = [net_t[t] - mean, 0.0, 0.0, 0.0, 0.0];
            for s in 0..k {
                let j = t * k + s;
                let (y, pr) = (y_adj(p, t, s), wy.prices[lc.crop_idx[s]]);
                let (c, m) = (sp.costs[sp.idx(p, t, s)], wy.cost_mult);
                let (yb, pb, cb, mb) = (ybar[j], pbar[j], cbar[j], mbar[t]);
                ch[1] += ((y - yb) * (pr + pb) / 2.0 - (c - cb) * (m + mb) / 2.0) * d;
                ch[2] += (pr - pb) * (y + yb) / 2.0 * d;
                ch[3] += -(m - mb) * (c + cb) / 2.0 * d;
                ch[4] += (ins_net(p, t, s) - ibar[j]) * d;
            }
            // covariance (natural hedge) and rounding residual: booked on prices
            let resid = (net - mean) - ch.iter().sum::<f64>();
            ch[2] += resid;
            for (a, c) in acc.iter_mut().zip(ch) {
                *a += c * w;
            }
        }
    }
    let nt = n_tail.max(1e-12);
    let tail_mean = tail_sum / nt;
    let total = tail_mean - mean;
    let ids = ["trend", "weather", "prices", "inputCosts", "insurance"];
    let insured = lc.coverage > 0.0;
    let channels: Vec<RiskChannel> = ids
        .iter()
        .zip(acc)
        .filter(|(id, _)| insured || **id != "insurance")
        .map(|(id, a)| {
            let usd = a / nt;
            RiskChannel {
                id: (*id).to_string(),
                usd_ha: round1(usd),
                share: if total.abs() > 1e-9 {
                    (usd / total * 1000.0).round() / 1000.0
                } else {
                    0.0
                },
            }
        })
        .collect();
    let top_driver = channels
        .iter()
        .max_by(|a, b| a.share.total_cmp(&b.share))
        .map(|c| c.id.clone())
        .unwrap_or_default();
    RiskAttribution {
        tail_mean: round1(tail_mean),
        mean: round1(mean),
        channels,
        top_driver,
    }
}
