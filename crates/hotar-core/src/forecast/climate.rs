//! Climate-state analog weighting for pre-season forecasts.
//!
//! A pre-season forecast of year `y` is an ensemble of past seasons ("analog years"). Equal weights treat every
//! past season as equally likely. But on 1 January of `y` the state of the slow climate modes is already known:
//! ENSO (ONI), the North Atlantic Oscillation and the Indian Ocean Dipole at the end of `y - 1`. Seasons that began
//! from a similar state are given more weight.
//!
//! The weights are a kernel on the standardised distance between the end-of-year state before `y` and the one before
//! each analog year, mixed with uniform weights (`mix`) so that no analog is ever discarded and the ensemble cannot
//! collapse onto a few years:
//!
//! `w_h = mix / n + (1 - mix) * k_h / sum(k)`, with `k_h = exp(-d_h^2 / (2 b^2))`.
//!
//! The standardisation uses only years before `y`. The constants ([`AnalogParams::default`]) were fixed before any
//! backtest was run and are not tuned.

use std::collections::BTreeMap;

/// Number of indices in a climate state.
pub const N_IDX: usize = 3;

/// End-of-year climate state, year -> `[ONI (Oct-Dec), NAO (Oct-Dec), DMI (Sep-Nov)]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClimateIndices {
    pub end_of_year: BTreeMap<i32, [f64; N_IDX]>,
}

/// Kernel constants of the analog weighting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalogParams {
    /// Kernel bandwidth in standardised units.
    pub bandwidth: f64,
    /// Share of the weight kept uniform (0 = pure kernel, 1 = equal weights).
    pub mix: f64,
    /// Per-index importance (ONI, NAO, DMI); multiplies the standardised difference.
    pub scale: [f64; N_IDX],
}

impl Default for AnalogParams {
    fn default() -> Self {
        Self {
            bandwidth: 1.0,
            mix: 0.5,
            scale: [1.0, 1.0, 0.5],
        }
    }
}

impl ClimateIndices {
    /// The state known on 1 January of `year` (the end of `year - 1`).
    pub fn known_before(&self, year: i32) -> Option<[f64; N_IDX]> {
        self.end_of_year.get(&(year - 1)).copied()
    }

    /// Normalised weights (summing to 1) of `analogs` for a forecast of `year`, or `None` when the state before
    /// `year` is unknown or fewer than 10 earlier states exist to standardise with. An analog whose own state is
    /// unknown gets only the uniform share.
    pub fn analog_weights(&self, year: i32, analogs: &[i32], p: &AnalogParams) -> Option<Vec<f64>> {
        let now = self.known_before(year)?;
        let past: Vec<[f64; N_IDX]> = self.end_of_year.range(..year).map(|(_, v)| *v).collect();
        if past.len() < 10 || analogs.is_empty() {
            return None;
        }
        let n = past.len() as f64;
        let mut sd = [0.0; N_IDX];
        for (k, s) in sd.iter_mut().enumerate() {
            let m = past.iter().map(|v| v[k]).sum::<f64>() / n;
            *s = (past.iter().map(|v| (v[k] - m).powi(2)).sum::<f64>() / n)
                .sqrt()
                .max(1e-6);
        }
        let kern: Vec<f64> = analogs
            .iter()
            .map(|h| {
                self.known_before(*h).map_or(0.0, |s| {
                    let d2: f64 = (0..N_IDX)
                        .map(|k| (p.scale[k] * (s[k] - now[k]) / sd[k]).powi(2))
                        .sum();
                    (-d2 / (2.0 * p.bandwidth * p.bandwidth)).exp()
                })
            })
            .collect();
        let ks: f64 = kern.iter().sum();
        let na = analogs.len() as f64;
        let mix = if ks > 1e-12 {
            p.mix.clamp(0.0, 1.0)
        } else {
            1.0
        };
        Some(
            kern.iter()
                .map(|k| {
                    mix / na
                        + if ks > 1e-12 {
                            (1.0 - mix) * k / ks
                        } else {
                            0.0
                        }
                })
                .collect(),
        )
    }
}

/// Integer replication counts that approximate `weights` with about `per_member * n` copies in all: an
/// unweighted-ensemble consumer (empirical CRPS, quantiles) then sees the weighted distribution. Every analog keeps
/// at least one copy.
pub fn replicate_counts(weights: &[f64], per_member: usize) -> Vec<usize> {
    let total = (per_member * weights.len()) as f64;
    weights
        .iter()
        .map(|w| ((w * total).round() as usize).max(1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idx() -> ClimateIndices {
        let mut m = BTreeMap::new();
        for y in 1990..2020 {
            let oni = if y % 3 == 0 { 1.5 } else { -0.3 };
            m.insert(y, [oni, 0.0, 0.0]);
        }
        ClimateIndices { end_of_year: m }
    }

    #[test]
    fn weights_sum_to_one_and_favour_similar_states() {
        let c = idx();
        let analogs: Vec<i32> = (1995..2010).collect();
        let w = c
            .analog_weights(2011, &analogs, &AnalogParams::default())
            .unwrap();
        assert!((w.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        // 2010 ends in El Nino (2010 % 3 == 0): analogs that also start after an El Nino year get more weight
        let after_nino: f64 = analogs
            .iter()
            .zip(&w)
            .filter(|(h, _)| (*h - 1) % 3 == 0)
            .map(|(_, w)| w)
            .sum();
        let share =
            analogs.iter().filter(|h| (*h - 1) % 3 == 0).count() as f64 / analogs.len() as f64;
        assert!(after_nino > share + 0.1, "{after_nino} vs uniform {share}");
        // nothing is discarded
        assert!(w.iter().all(|&x| x >= 0.5 / analogs.len() as f64 - 1e-12));
    }

    #[test]
    fn unknown_state_or_short_record_gives_none() {
        let c = idx();
        assert!(c
            .analog_weights(2030, &[2000], &AnalogParams::default())
            .is_none());
        assert!(c
            .analog_weights(1995, &[1992], &AnalogParams::default())
            .is_none());
    }

    #[test]
    fn never_reads_the_future() {
        // states from the end of `year` on are not known on 1 January of `year`
        let mut a = idx();
        let analogs: Vec<i32> = (1995..2008).collect();
        let w0 = a
            .analog_weights(2010, &analogs, &AnalogParams::default())
            .unwrap();
        for y in 2010..2020 {
            a.end_of_year.insert(y, [9.0, -9.0, 9.0]);
        }
        let w1 = a
            .analog_weights(2010, &analogs, &AnalogParams::default())
            .unwrap();
        assert_eq!(w0, w1);
    }

    #[test]
    fn replication_keeps_every_member() {
        let c = replicate_counts(&[0.7, 0.2, 0.1, 0.0], 4);
        assert_eq!(c, vec![11, 3, 2, 1]);
    }
}
