//! The trend baseline and the helpers every forecast model shares.

use std::collections::BTreeMap;

/// Years used by the trend (the most recent ones: technology trends bend over decades).
pub const TREND_WINDOW: usize = 15;

/// Linear trend of the last `TREND_WINDOW` training years, with the relative residuals of those years.
#[derive(Debug, Clone)]
pub struct Trend {
    a: f64,
    b: f64,
    t0: f64,
    /// year -> observed / trend - 1
    pub ratios: BTreeMap<i32, f64>,
}

impl Trend {
    pub fn at(&self, year: i32) -> f64 {
        (self.a + self.b * (f64::from(year) - self.t0)).max(0.05)
    }
}

pub fn fit_trend(train: &BTreeMap<i32, f64>, _target: i32) -> Trend {
    let pts: Vec<(i32, f64)> = train
        .iter()
        .rev()
        .take(TREND_WINDOW)
        .map(|(y, v)| (*y, *v))
        .collect();
    let n = pts.len() as f64;
    let t0 = pts.iter().map(|p| f64::from(p.0)).sum::<f64>() / n;
    let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let sxx: f64 = pts.iter().map(|p| (f64::from(p.0) - t0).powi(2)).sum();
    let b = if sxx > 0.0 {
        pts.iter()
            .map(|p| (f64::from(p.0) - t0) * (p.1 - my))
            .sum::<f64>()
            / sxx
    } else {
        0.0
    };
    let mut tr = Trend {
        a: my,
        b,
        t0,
        ratios: BTreeMap::new(),
    };
    for (y, v) in pts {
        let t = tr.at(y);
        tr.ratios.insert(y, v / t - 1.0);
    }
    tr
}

/// Predictive spread inflation for an ensemble of `n` in-sample residuals of a model with `p` fitted parameters:
/// `sqrt((n + 1) / (n - p))`, the factor between in-sample residual variance and out-of-sample prediction variance
/// of a linear model (Seber & Lee 2003). 15 residuals and a trend (p = 2): x1.11.
pub fn inflation(n: usize, p: usize) -> f64 {
    let n = n as f64;
    let p = p as f64;
    if n - p < 1.0 {
        return 1.5;
    }
    ((n + 1.0) / (n - p)).sqrt()
}

/// Scales an ensemble's deviations from `point` by `k` (floored at zero yield).
pub fn widen(point: f64, members: Vec<f64>, k: f64) -> Vec<f64> {
    members
        .into_iter()
        .map(|m| (point + k * (m - point)).max(0.0))
        .collect()
}

/// A forecast: point and ensemble members (t/ha).
#[derive(Debug, Clone)]
pub struct Forecast {
    pub point: f64,
    pub members: Vec<f64>,
}

/// The trend baseline's forecast: the trend value with the trend's own relative residuals as the ensemble.
pub fn trend_forecast(trend: &Trend, year: i32) -> Forecast {
    let t = trend.at(year);
    let members: Vec<f64> = trend
        .ratios
        .values()
        .map(|r| (t * (1.0 + r)).max(0.0))
        .collect();
    let k = inflation(members.len(), 2);
    Forecast {
        point: t,
        members: widen(t, members, k),
    }
}
