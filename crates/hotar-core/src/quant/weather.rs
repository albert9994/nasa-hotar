//! Weather resampling: the circular stationary bootstrap and the z-scores of the historical record.

use super::*;

// ---- weather: stationary bootstrap ----

/// Stationary bootstrap of `n_years` indices into `0..n_hist` (Politis & Romano 1994): a block continues with
/// probability `1 - 1/mean_block` (to the next record year, **circularly**: the year after the last record year is the
/// first), otherwise a new uniform start. Circular indexing is what makes every record year's marginal frequency
/// exactly `1/n_hist` (without it the first years are under-sampled, QUANT-004).
pub(super) fn stationary_bootstrap(
    rng: &mut ChaCha8Rng,
    n_hist: usize,
    n_years: usize,
    mean_block: f64,
) -> Vec<usize> {
    let p_new = (1.0 / mean_block.max(1.0)).clamp(0.0, 1.0);
    let mut out = Vec::with_capacity(n_years);
    let mut cur = rng.random_range(0..n_hist);
    out.push(cur);
    while out.len() < n_years {
        let restart = rng.random::<f64>() < p_new;
        cur = if restart {
            rng.random_range(0..n_hist)
        } else {
            (cur + 1) % n_hist
        };
        out.push(cur);
    }
    out
}

/// RQMC-stratified stationary bootstrap: each sequential weather block `b = 0, 1, 2, ...` draws its starting year
/// from its dedicated Sobol' dimension `block_dims[b]`, mapped through `severity_order` (historical starts sorted
/// by 3-year forward block severity). Because nearly every path consumes blocks `0..=6`, every leading weather
/// dimension stays ~100% occupied across the Owen-scrambled net (no Bernoulli thinning), while preserving the
/// exact Politis–Romano stationary bootstrap distribution (zero bias: circular continuation, uniform marginal).
pub(super) fn stationary_bootstrap_rqmc(
    qmc: &rqmc::RqmcPoint,
    block_dims: &[usize],
    rng: &mut ChaCha8Rng,
    severity_order: &[usize],
    n_years: usize,
    mean_block: f64,
) -> Vec<usize> {
    let n_hist = severity_order.len().max(1);
    let p_new = (1.0 / mean_block.max(1.0)).clamp(0.0, 1.0);
    let mut out = Vec::with_capacity(n_years);
    let mut block_idx = 0usize;
    let mut pick_start = |r: &mut ChaCha8Rng| -> usize {
        let b = block_idx;
        block_idx += 1;
        if let Some(&dim) = block_dims.get(b) {
            if let Some(u) = qmc.dim_u01(dim) {
                let rank = ((u * n_hist as f64).floor() as usize).min(n_hist - 1);
                return severity_order[rank];
            }
        }
        r.random_range(0..n_hist)
    };
    let mut cur = pick_start(rng);
    out.push(cur);
    for _ in 1..n_years {
        let restart = rng.random::<f64>() < p_new;
        cur = if restart {
            pick_start(rng)
        } else {
            (cur + 1) % n_hist
        };
        out.push(cur);
    }
    out
}

/// z-scores of the growing-season rain and heat of each historical year and the scale of each.
pub(super) struct HistClimate {
    /// Observed warming trend of the record (growing-season mean temperature).
    pub(super) trend: Option<climate::RecordTrend>,
    pub(super) z_rain: Vec<f64>,
    pub(super) z_heat: Vec<f64>,
    /// Historical year indices sorted from worst drought (`z_rain - 0.7 z_heat` min) to best year (for RQMC).
    pub(super) severity_order: Vec<usize>,
}

pub(super) fn hist_climate(farm: &PreparedFarm) -> HistClimate {
    let south = farm.meta.lat < 0.0;
    let (r0, r1, h0, h1) = if south {
        (272, 455, 332, 420)
    } else {
        (90, 273, 150, 240)
    };
    let raw: Vec<(f64, f64)> = farm
        .record_years
        .iter()
        .filter_map(|y| farm.weather_by_year.get(y))
        .map(|w| {
            let n = w.span_days();
            let rain: f64 = (r0.min(n)..r1.min(n)).map(|d| w.day(d).prcp).sum();
            let hs = h0.min(n);
            let he = h1.min(n);
            let tmax = if he > hs {
                (hs..he).map(|d| w.day(d).tmax).sum::<f64>() / (he - hs) as f64
            } else {
                25.0
            };
            (rain, tmax)
        })
        .collect();
    let n = raw.len().max(1) as f64;
    let mr = raw.iter().map(|r| r.0).sum::<f64>() / n;
    let sr = (raw.iter().map(|r| (r.0 - mr).powi(2)).sum::<f64>() / n)
        .sqrt()
        .max(20.0);
    // observed warming trend: OLS of the growing-season mean temperature on the year (>= 15 record years)
    let gs: Vec<(f64, f64)> = farm
        .record_years
        .iter()
        .filter_map(|y| farm.weather_by_year.get(y).map(|w| (y, w)))
        .map(|(y, w)| {
            let n = w.span_days();
            let (a, b) = (r0.min(n), r1.min(n));
            let t = (a..b)
                .map(|d| {
                    let x = w.day(d);
                    0.5 * (x.tmax + x.tmin)
                })
                .sum::<f64>()
                / (b - a).max(1) as f64;
            (f64::from(*y), t)
        })
        .collect();
    let trend = (gs.len() >= 15).then(|| {
        let m = gs.len() as f64;
        let (my, mt2) = (
            gs.iter().map(|p| p.0).sum::<f64>() / m,
            gs.iter().map(|p| p.1).sum::<f64>() / m,
        );
        let sxx: f64 = gs.iter().map(|p| (p.0 - my).powi(2)).sum();
        let sxy: f64 = gs.iter().map(|p| (p.0 - my) * (p.1 - mt2)).sum();
        climate::RecordTrend {
            slope: if sxx > 0.0 {
                (sxy / sxx).clamp(-0.05, 0.15)
            } else {
                0.0
            },
            end_year: farm.record_years.last().copied().unwrap_or(2025),
        }
    });
    // heat anomalies of the detrended record (the 1980s are not "cool anomalies", they are an older climate), so the
    // price-moving yield shock has zero mean
    let heat: Vec<f64> = match trend {
        Some(tr) => raw
            .iter()
            .zip(&gs)
            .map(|(r, (y, _))| r.1 + tr.slope * (f64::from(tr.end_year) - y))
            .collect(),
        None => raw.iter().map(|r| r.1).collect(),
    };
    let mh = heat.iter().sum::<f64>() / n;
    let sh = (heat.iter().map(|h| (h - mh).powi(2)).sum::<f64>() / n)
        .sqrt()
        .max(0.8);
    let z_rain: Vec<f64> = raw.iter().map(|r| (r.0 - mr) / sr).collect();
    let z_heat: Vec<f64> = heat.iter().map(|h| (h - mh) / sh).collect();
    let nh = z_rain.len();
    let block_sev = |i: usize| -> f64 {
        let mut s = 0.0;
        let mut w = 0.0;
        // Geometric-weighted forward block severity matching mean_block ~ 3 yrs
        let weights = [1.0, 0.67, 0.44];
        for (k, &wk) in weights.iter().enumerate() {
            if i + k < nh {
                s += wk * (z_rain[i + k] - 0.7 * z_heat[i + k]);
                w += wk;
            }
        }
        if w > 0.0 {
            s / w
        } else {
            0.0
        }
    };
    let mut severity_order: Vec<usize> = (0..nh).collect();
    severity_order.sort_by(|&a, &b| block_sev(a).total_cmp(&block_sev(b)));
    HistClimate {
        trend,
        z_rain,
        z_heat,
        severity_order,
    }
}
