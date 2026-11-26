//! Analog weighting by a dynamical seasonal forecast (ECMWF SEAS5, initialised 1 March).
//!
//! SEAS5 gives, for the target year, an ensemble of growing-season (April-August) mean temperature and total
//! precipitation anomalies (`pipeline/seas5/fetch_seas5.py`). Each past analog year has an observed (T, P) for the
//! same months. An analog is weighted by how likely its season is under the forecast ensemble:
//!
//! `k_h = mean over members m of exp(-|z_h - z_m|^2 / (2 b^2))`, `w_h = mix / n + (1 - mix) * k_h / sum(k)`,
//!
//! where `z` is standardised by the analogs' own spread. Both sides are anomalies "against the recent past":
//!
//! * analogs: observed T shifted by the warming trend to the target year (as the pre-season forecast already does),
//!   minus the mean over the analogs;
//! * forecast: SEAS5 anomalies minus the mean SEAS5 ensemble mean of the (up to) 15 previous years in the file, so
//!   the model's own trend and drift relative to its 1993-2016 climatology cancel. Only years before the target year
//!   are read: causal.
//!
//! Constants: [`super::climate::AnalogParams`] (bandwidth 1 sd, half uniform), fixed before the first run.

use super::climate::AnalogParams;
use crate::PreparedFarm;
use std::collections::BTreeMap;

/// First and last day-of-year index (0-based, inclusive) of April-August in a non-leap year.
const SEASON: (usize, usize) = (90, 242);
/// Years of past SEAS5 ensemble means the forecast anomaly is re-centred on.
const RECENT: i32 = 15;

/// SEAS5 growing-season anomalies of one region: init year -> members `[T degC, P mm]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SeasonalForecast {
    pub by_year: BTreeMap<i32, Vec<[f64; 2]>>,
}

impl SeasonalForecast {
    fn ens_mean(&self, year: i32) -> Option<[f64; 2]> {
        let m = self.by_year.get(&year)?;
        if m.is_empty() {
            return None;
        }
        let n = m.len() as f64;
        Some([
            m.iter().map(|v| v[0]).sum::<f64>() / n,
            m.iter().map(|v| v[1]).sum::<f64>() / n,
        ])
    }

    /// Members of `year` re-centred on the mean ensemble mean of the previous `RECENT` years (at least 5 needed).
    pub fn recentred(&self, year: i32) -> Option<Vec<[f64; 2]>> {
        let past: Vec<[f64; 2]> = (year - RECENT..year)
            .filter_map(|y| self.ens_mean(y))
            .collect();
        if past.len() < 5 {
            return None;
        }
        let n = past.len() as f64;
        let c = [
            past.iter().map(|v| v[0]).sum::<f64>() / n,
            past.iter().map(|v| v[1]).sum::<f64>() / n,
        ];
        let m = self.by_year.get(&year)?;
        (!m.is_empty()).then(|| m.iter().map(|v| [v[0] - c[0], v[1] - c[1]]).collect())
    }
}

/// Observed April-August mean temperature (shifted by `dt`) and total precipitation of `year`.
pub fn observed_season(farm: &PreparedFarm, year: i32, dt: f64) -> Option<[f64; 2]> {
    let w = farm.weather_by_year.get(&year)?;
    if w.days() <= SEASON.1 {
        return None;
    }
    let r = SEASON.0..=SEASON.1;
    let n = (SEASON.1 - SEASON.0 + 1) as f64;
    let t = r
        .clone()
        .map(|d| 0.5 * (w.tmax[d] + w.tmin[d]))
        .sum::<f64>()
        / n
        + dt;
    let p = r.map(|d| w.prcp[d].max(0.0)).sum::<f64>();
    (t.is_finite() && p.is_finite()).then_some([t, p])
}

/// Normalised weights of `analogs` (each `(year, observed [T, P] shifted to the target climate)`) given the
/// re-centred forecast `members`, or `None` with fewer than 8 analogs or no members.
pub fn seasonal_weights(
    analogs: &[[f64; 2]],
    members: &[[f64; 2]],
    p: &AnalogParams,
) -> Option<Vec<f64>> {
    if analogs.len() < 8 || members.is_empty() {
        return None;
    }
    let n = analogs.len() as f64;
    let mut mean = [0.0; 2];
    let mut sd = [0.0; 2];
    for k in 0..2 {
        mean[k] = analogs.iter().map(|a| a[k]).sum::<f64>() / n;
        sd[k] = (analogs
            .iter()
            .map(|a| (a[k] - mean[k]).powi(2))
            .sum::<f64>()
            / n)
            .sqrt()
            .max(1e-6);
    }
    let b2 = 2.0 * p.bandwidth * p.bandwidth;
    let kern: Vec<f64> = analogs
        .iter()
        .map(|a| {
            members
                .iter()
                .map(|m| {
                    let d2: f64 = (0..2)
                        .map(|k| ((a[k] - mean[k] - m[k]) / sd[k]).powi(2))
                        .sum();
                    (-d2 / b2).exp()
                })
                .sum::<f64>()
                / members.len() as f64
        })
        .collect();
    let ks: f64 = kern.iter().sum();
    if ks <= 1e-12 {
        return Some(vec![1.0 / n; analogs.len()]);
    }
    let mix = p.mix.clamp(0.0, 1.0);
    Some(
        kern.iter()
            .map(|k| mix / n + (1.0 - mix) * k / ks)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hot_dry_forecast_favours_hot_dry_analogs() {
        // 10 analogs: half hot-dry, half cool-wet
        let analogs: Vec<[f64; 2]> = (0..10)
            .map(|i| {
                if i % 2 == 0 {
                    [21.0, 300.0]
                } else {
                    [19.0, 500.0]
                }
            })
            .collect();
        let members = vec![[1.0, -100.0]; 20]; // +1 degC, -100 mm against the recent past
        let w = seasonal_weights(&analogs, &members, &AnalogParams::default()).unwrap();
        assert!((w.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        let hot: f64 = w.iter().step_by(2).sum();
        assert!(hot > 0.7, "hot-dry share {hot}");
        assert!(w.iter().all(|&x| x >= 0.05 - 1e-12));
    }

    #[test]
    fn recentring_reads_only_past_years() {
        let mut f = SeasonalForecast::default();
        for y in 2000..2020 {
            f.by_year
                .insert(y, vec![[0.1 * f64::from(y - 2000), 0.0]; 5]);
        }
        let a = f.recentred(2015).unwrap();
        // previous 15 years 2000..2014: mean 0.7; member of 2015 = 1.5
        assert!((a[0][0] - 0.8).abs() < 1e-9);
        for y in 2016..2020 {
            f.by_year.insert(y, vec![[99.0, 99.0]; 5]);
        }
        assert_eq!(f.recentred(2015).unwrap(), a);
        assert!(f.recentred(2003).is_none());
    }
}
