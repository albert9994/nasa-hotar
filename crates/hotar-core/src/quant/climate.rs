//! Climate trajectories of the quant engine.
//!
//! * **Baseline-consistent deltas.** NEX-GDDP-CMIP6 deltas are relative to 1995-2014 (mid-year 2005), while the
//!   weather record that is resampled is 2001-2025. A world year that replays historical year `h` in target year `t`
//!   is therefore shifted by `Δ(t) - Δ(h)`: the warming already contained in `h` is not counted twice, and the early
//!   historical years are lifted to the climate of `t` (the record is detrended to the target year).
//! * **Pattern scaling.** When a pack only carries the 2041-2060 anchor (`series = [2050]`), the local trajectory is
//!   the anchor scaled by the AR6 global-mean warming of the SSP (Tebaldi & Arblaster 2014; IPCC AR6 WG1 Table SPM.1),
//!   instead of a straight line to 2050 that stays flat afterwards.
//! * **Model weights.** CMIP6 contains "hot models" whose transient climate response (TCR) is outside the AR6
//!   assessed range. Each GCM is weighted by the likelihood of its TCR under the AR6 assessment (best 1.8 °C, likely
//!   1.4-2.2 °C), the screening recommended by Hausfather et al. (2022, Nature 605:26).

use crate::ScenarioPoint;

/// Mid-year of the NEX-GDDP-CMIP6 baseline window (1995-2014).
pub const BASELINE_YEAR: i32 = 2005;

/// Global-mean surface warming relative to 1995-2014, °C (AR6 WG1 Table SPM.1 minus the 0.85 °C of 1995-2014 over
/// 1850-1900), at the mid-years of 2021-2040, 2041-2060 and 2081-2100.
fn gsat_points(ssp: &str) -> [(i32, f64); 4] {
    match ssp {
        "ssp126" => [(2005, 0.0), (2030, 0.65), (2050, 0.85), (2090, 0.95)],
        "ssp370" => [(2005, 0.0), (2030, 0.65), (2050, 1.25), (2090, 2.75)],
        "ssp585" => [(2005, 0.0), (2030, 0.75), (2050, 1.55), (2090, 3.55)],
        _ => [(2005, 0.0), (2030, 0.65), (2050, 1.15), (2090, 1.85)],
    }
}

/// AR6 global-mean warming of `ssp` in `year` relative to 1995-2014 (linear between the assessed periods, the
/// 2005-2030 slope extended backwards, the 2050-2090 slope extended to 2100 and held after).
pub fn gsat(ssp: &str, year: f64) -> f64 {
    let p = gsat_points(ssp);
    let y = year.min(2100.0);
    if y <= f64::from(p[1].0) {
        let slope = p[1].1 / f64::from(p[1].0 - p[0].0);
        return (y - f64::from(p[0].0)) * slope;
    }
    for w in p.windows(2) {
        let (a, b) = (w[0], w[1]);
        if y <= f64::from(b.0) {
            let t = (y - f64::from(a.0)) / f64::from(b.0 - a.0);
            return a.1 + t * (b.1 - a.1);
        }
    }
    let (a, b) = (p[2], p[3]);
    b.1 + (y - f64::from(b.0)) * (b.1 - a.1) / f64::from(b.0 - a.0)
}

/// Local `(ΔT °C, ΔP fraction)` of a trajectory in `year`, relative to 1995-2014.
///
/// Two or more points: linear between them from the baseline anchor `(2005, 0)`, pattern-scaled beyond the last point
/// (and before the baseline). One point: pattern scaling of that anchor. None: no change.
pub fn local_delta(series: &[ScenarioPoint], ssp: &str, year: i32) -> (f64, f64) {
    let mut pts: Vec<ScenarioPoint> = series
        .iter()
        .copied()
        .filter(|p| p.year > BASELINE_YEAR && p.d_t.is_finite() && p.d_p.is_finite())
        .collect();
    pts.sort_by_key(|p| p.year);
    pts.dedup_by_key(|p| p.year);
    let Some(&last) = pts.last() else {
        return (0.0, 0.0);
    };
    let scale = |anchor: ScenarioPoint| {
        let g = gsat(ssp, f64::from(anchor.year));
        let k = if g.abs() > 1e-6 {
            gsat(ssp, f64::from(year)) / g
        } else {
            0.0
        };
        (anchor.d_t * k, anchor.d_p * k)
    };
    if pts.len() == 1 || year >= last.year {
        return scale(last);
    }
    if year <= BASELINE_YEAR {
        return scale(pts[0]);
    }
    let mut prev = ScenarioPoint {
        year: BASELINE_YEAR,
        d_t: 0.0,
        d_p: 0.0,
    };
    for p in pts {
        if year <= p.year {
            let t = f64::from(year - prev.year) / f64::from((p.year - prev.year).max(1));
            return (
                prev.d_t + t * (p.d_t - prev.d_t),
                prev.d_p + t * (p.d_p - prev.d_p),
            );
        }
        prev = p;
    }
    scale(last)
}

/// Observed warming trend of the record, used to bring a replayed past year to the climate of the record's end.
#[derive(Debug, Clone, Copy)]
pub struct RecordTrend {
    /// Linear trend of the growing-season mean temperature over the record, °C per year.
    pub slope: f64,
    /// Last year of the record.
    pub end_year: i32,
}

/// Climate shift of a world year that replays record year `hist_year` in target year `year` on the CMIP6 trajectory
/// `model`:
/// * temperature: the record year is first detrended to the end of the record with the *observed* trend
///   (`slope x (end - hist)`: data, not model, for the past; the central US "warming hole" is half the CMIP6 rate),
///   then the model's warming from the end of the record to `year` is added (`ΔT_model(year) - ΔT_ens(end)`);
/// * precipitation (trends too noisy to estimate from one record): relative change of the model at `year` over the
///   ensemble at `hist_year`.
pub fn shift_for(
    model: &[ScenarioPoint],
    ens: &[ScenarioPoint],
    ssp: &str,
    year: i32,
    hist_year: i32,
    trend: Option<RecordTrend>,
) -> (f64, f64) {
    let (t1, p1) = local_delta(model, ssp, year);
    let (_, p0) = local_delta(ens, ssp, hist_year);
    let dt = match trend {
        Some(tr) => {
            let (t_end, _) = local_delta(ens, ssp, tr.end_year);
            tr.slope * f64::from(tr.end_year - hist_year) + (t1 - t_end)
        }
        None => t1 - local_delta(ens, ssp, hist_year).0,
    };
    (dt, (1.0 + p1) / (1.0 + p0).max(0.2) - 1.0)
}

/// Transient climate response of common NEX-GDDP-CMIP6 models, °C (Meehl et al. 2020, Sci. Adv. 6:eaba1981; Hausfather
/// et al. 2022). `None` for models not listed.
pub fn model_tcr(name: &str) -> Option<f64> {
    let n = name.to_ascii_uppercase();
    let table: [(&str, f64); 16] = [
        ("ACCESS-CM2", 2.10),
        ("ACCESS-ESM1-5", 1.95),
        ("BCC-CSM2-MR", 1.72),
        ("CANESM5", 2.74),
        ("CESM2", 2.06),
        ("CNRM-CM6-1", 2.14),
        ("EC-EARTH3", 2.30),
        ("GFDL-ESM4", 1.63),
        ("INM-CM5-0", 1.41),
        ("IPSL-CM6A-LR", 2.32),
        ("MIROC6", 1.55),
        ("MPI-ESM1-2-HR", 1.66),
        ("MRI-ESM2-0", 1.64),
        ("NORESM2-LM", 1.48),
        ("NORESM2-MM", 1.33),
        ("UKESM1-0-LL", 2.79),
    ];
    table.iter().find(|(k, _)| *k == n).map(|&(_, v)| v)
}

/// Likelihood weight of a model under the AR6 TCR assessment (normal, mean 1.8 °C, sd 0.42 °C so that the likely
/// 1.4-2.2 °C range is the central 66 %). Models without a known TCR get the weight of the best estimate (1.0).
pub fn tcr_weight(name: &str) -> f64 {
    model_tcr(name).map_or(1.0, |tcr| {
        let z = (tcr - 1.8) / 0.42;
        (-0.5 * z * z).exp().max(0.02)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(year: i32, d_t: f64, d_p: f64) -> ScenarioPoint {
        ScenarioPoint { year, d_t, d_p }
    }

    #[test]
    fn gsat_matches_ar6_and_is_monotone_for_high_emissions() {
        assert!((gsat("ssp245", 2050.0) - 1.15).abs() < 1e-9);
        assert!((gsat("ssp585", 2090.0) - 3.55).abs() < 1e-9);
        assert!(gsat("ssp245", 2005.0).abs() < 1e-9);
        assert!(gsat("ssp245", 2001.0) < 0.0);
        let mut prev = f64::NEG_INFINITY;
        for y in 2000..2101 {
            let g = gsat("ssp585", f64::from(y));
            assert!(g >= prev);
            prev = g;
        }
    }

    #[test]
    fn single_anchor_is_pattern_scaled_not_frozen_after_2050() {
        let s = [pt(2050, 2.3, -0.08)];
        let (t50, p50) = local_delta(&s, "ssp245", 2050);
        assert!((t50 - 2.3).abs() < 1e-9 && (p50 + 0.08).abs() < 1e-9);
        let (t70, _) = local_delta(&s, "ssp245", 2070);
        assert!(t70 > 2.6, "keeps warming after 2050: {t70}");
        let (t26, _) = local_delta(&s, "ssp245", 2026);
        // 2026 is ~0.55 of the 2050 global warming above 1995-2014
        assert!((0.9..1.4).contains(&t26), "{t26}");
    }

    #[test]
    fn replayed_year_is_detrended_to_the_target_year() {
        let s = [pt(2050, 2.0, -0.05)];
        let (late, _) = shift_for(&s, &s, "ssp245", 2030, 2024, None);
        let (early, _) = shift_for(&s, &s, "ssp245", 2030, 2002, None);
        assert!(
            early > late,
            "an early record year needs more warming: {early} vs {late}"
        );
        let (same, dp) = shift_for(&s, &s, "ssp245", 2020, 2020, None);
        assert!(same.abs() < 1e-9 && dp.abs() < 1e-9);
    }

    #[test]
    fn observed_trend_detrends_the_past_and_the_model_adds_the_future() {
        let s = [pt(2050, 2.0, 0.0)];
        let tr = RecordTrend {
            slope: 0.03,
            end_year: 2025,
        };
        // a 1985 year replayed in 2025: 40 years of the observed trend, no model warming
        let (dt, _) = shift_for(&s, &s, "ssp245", 2025, 1985, Some(tr));
        assert!((dt - 1.2).abs() < 1e-9, "{dt}");
        // the last record year replayed in 2050: only the model's warming since 2025
        let (dt2, _) = shift_for(&s, &s, "ssp245", 2050, 2025, Some(tr));
        let expect = 2.0 - local_delta(&s, "ssp245", 2025).0;
        assert!((dt2 - expect).abs() < 1e-9);
    }

    #[test]
    fn multi_point_series_interpolates_from_the_baseline() {
        let s = [pt(2030, 1.0, 0.0), pt(2050, 2.0, -0.1)];
        let (t, p) = local_delta(&s, "ssp245", 2040);
        assert!((t - 1.5).abs() < 1e-9 && (p + 0.05).abs() < 1e-9);
        let (t, _) = local_delta(&s, "ssp245", 2017);
        assert!((t - 0.48).abs() < 1e-9, "{t}");
    }

    #[test]
    fn hot_models_are_down_weighted() {
        assert!(tcr_weight("UKESM1-0-LL") < 0.1);
        assert!(tcr_weight("MPI-ESM1-2-HR") > 0.85);
        assert!(tcr_weight("ACCESS-CM2") < tcr_weight("GFDL-ESM4"));
        assert_eq!(tcr_weight("UNKNOWN-MODEL"), 1.0);
    }
}
