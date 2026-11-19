//! **Hotar Canopy**: a daily mechanistic canopy-photosynthesis, carbon-partitioning, and two-layer root-zone
//! water crop growth model in Rust.
//!
//! Built from peer-reviewed crop ecophysiology equations:
//! * Goudriaan, J., van Laar, H.H. (1994) *Modelling potential crop growth processes*, Kluwer;
//! * Spitters, C.J.T. (1986) Separating the diffuse and direct component of global radiation ... II. *Agricultural
//!   and Forest Meteorology* 38, 231-242;
//! * Boons-Prins, E.R. et al. (1993) Crop specific simulation parameters for yield forecasting across the European
//!   Community, CABO-DLO;
//! * Allen, R.G. et al. (1998) *Crop evapotranspiration*, FAO Irrigation and Drainage Paper 56;
//! * Ritchie, J.T. (1972) Model for predicting evaporation from a row crop with incomplete cover. *Water Resources
//!   Research* 8, 1204-1213.
//!
//! What it simulates, daily from sowing to maturity:
//! * **phenology**: emergence (temperature sum above `tbasem`), development stage DVS 0 -> 1 (anthesis) -> 2
//!   (maturity) driven by effective temperature, reduced before anthesis by photoperiod and vernalisation;
//! * **photosynthesis**: canopy CO2 assimilation integrated over the day and over canopy depth (3-point Gaussian),
//!   sunlit and shaded leaves, direct and diffuse light (`astro`), AMAX(DVS) x f(daytime temperature), reduced by low
//!   minimum temperatures, CO2 response for C3 crops;
//! * **respiration and growth**: maintenance respiration (Q10) of each organ, conversion efficiencies, partitioning
//!   to roots, leaves, stems, storage organs by DVS;
//! * **leaf area**: exponential juvenile growth, then leaf weight x specific leaf area, leaf age classes that die
//!   after `span` physiological days, death from water stress and self-shading;
//! * **water**: free-draining root zone and a lower zone, root extension, Ritchie-type soil evaporation, transpiration
//!   reduced when soil water falls below the crop's critical depletion point (`critical_depletion`), reference
//!   evapotranspiration from Hotar's FAO-56 Penman-Monteith with dew point.
//!
//! Yields are returned at the crop's commercial moisture.

pub mod astro;
pub mod params;

use crate::et0::{et0_day_dew, DEW_SHIFT};
use crate::{EngineError, PreparedFarm, Result};
use astro::{astro, daily_assimilation};
use params::PiecewiseTable;
pub use params::{crop_params, CropParams};
use serde::{Deserialize, Serialize};

/// Run options for Hotar Canopy.
#[derive(Debug, Clone)]
pub struct CanopyOptions {
    /// Temperature shift (°C) and relative rainfall change of the weather.
    pub d_t: f64,
    pub d_p: f64,
    pub co2_ppm: f64,
    /// false = potential production (no water limitation).
    pub water_limited: bool,
    /// Starting root-zone fill (0..1 of field capacity minus wilting point); `None` = from NASA POWER GWETROOT on the
    /// sowing day.
    pub initial_fill: Option<f64>,
}

impl Default for CanopyOptions {
    fn default() -> Self {
        Self {
            d_t: 0.0,
            d_p: 0.0,
            co2_ppm: 410.0,
            water_limited: true,
            initial_fill: None,
        }
    }
}

/// Outcome of one season simulated by Hotar Canopy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanopyResult {
    pub crop: String,
    /// Harvest year.
    pub year: i32,
    /// Yield at commercial moisture, t/ha.
    pub yield_t_ha: f64,
    /// Dry weights at the end, kg/ha.
    pub twso: f64,
    pub total_biomass: f64,
    pub max_lai: f64,
    /// Day of year (of the harvest year) of anthesis and of maturity; `None` if not reached.
    pub anthesis_doy: Option<usize>,
    pub maturity_doy: Option<usize>,
    pub matured: bool,
    /// Season transpiration and its potential, cm.
    pub transpiration: f64,
    pub potential_transpiration: f64,
}

/// One simulated day of weather.
struct Day {
    doy: usize,
    /// true for days of the harvest year
    harvest_year: bool,
    tmax: f64,
    tmin: f64,
    prcp_cm: f64,
    rad: f64,
    rh: f64,
    wind: f64,
    tdew: f64,
}

fn season_days(
    farm: &PreparedFarm,
    p: &CropParams,
    year: i32,
    o: &CanopyOptions,
) -> Result<Vec<Day>> {
    let start_year = if p.sow_prev_year { year - 1 } else { year };
    let mut out = Vec::with_capacity(p.max_duration + 1);
    let mut y = start_year;
    let mut d = p.sow_doy.saturating_sub(1);
    let pmult = (1.0 + o.d_p).max(0.0);
    while out.len() <= p.max_duration && y <= year {
        let w = farm
            .weather_by_year
            .get(&y)
            .ok_or(EngineError::UnknownYear(y))?;
        if d >= w.days() {
            y += 1;
            d = 0;
            continue;
        }
        let dw = w.day(d);
        out.push(Day {
            doy: d + 1,
            harvest_year: y == year,
            tmax: dw.tmax + o.d_t,
            tmin: dw.tmin + o.d_t,
            prcp_cm: dw.prcp * pmult / 10.0,
            rad: dw.rad * 1.0e6,
            rh: dw.rh,
            wind: dw.wind,
            tdew: dw.tdew + DEW_SHIFT * o.d_t,
        });
        d += 1;
    }
    Ok(out)
}

/// Critical soil-water depletion fraction: the share of available water the crop can extract before transpiration
/// drops, from the evaporative demand (cm/d) and the crop drought-group index `depnr` (1 sensitive .. 5 hardy;
/// Doorenbos & Kassam 1979; Allen et al. 1998).
fn critical_depletion(et0_cm: f64, depnr: f64) -> f64 {
    const A: f64 = 0.76;
    const B: f64 = 1.5;
    let mut s = 1.0 / (A + B * et0_cm) - (5.0 - depnr) * 0.10;
    if depnr < 3.0 {
        s += (et0_cm - 0.6) / (depnr * (depnr + 3.0));
    }
    s.clamp(0.10, 0.95)
}

fn co2_tables(c4: bool) -> (PiecewiseTable, PiecewiseTable) {
    if c4 {
        (
            PiecewiseTable::new(&[0.0, 1.0, 1000.0, 1.0]),
            PiecewiseTable::new(&[0.0, 1.0, 1000.0, 1.0]),
        )
    } else {
        // AMAX and light-use efficiency responses of C3 crops relative to 360 ppm
        (
            PiecewiseTable::new(&[40.0, 0.0, 360.0, 1.0, 720.0, 1.6, 1000.0, 1.9]),
            PiecewiseTable::new(&[40.0, 0.0, 360.0, 1.0, 720.0, 1.11, 1000.0, 1.11]),
        )
    }
}

/// Simulates `crop` harvested in `year` on `farm`.
pub fn simulate(
    farm: &PreparedFarm,
    crop: &str,
    year: i32,
    o: &CanopyOptions,
) -> Result<CanopyResult> {
    let p = crop_params(crop).ok_or_else(|| EngineError::UnknownCrop(crop.to_string()))?;
    simulate_with(farm, &p, year, o)
}

/// Simulates with explicit parameters (calibration, tests).
pub fn simulate_with(
    farm: &PreparedFarm,
    p: &CropParams,
    year: i32,
    o: &CanopyOptions,
) -> Result<CanopyResult> {
    let days = season_days(farm, p, year, o)?;
    let lat = farm.meta.lat;
    let elev = farm.meta.elev;
    let (co2_amax, co2_eff) = co2_tables(p.c4);
    let (f_amax, f_eff) = (co2_amax.at(o.co2_ppm), co2_eff.at(o.co2_ppm));
    let f_tra = crate::co2::etc_factor(p.id, o.co2_ppm);

    // --- soil (volumetric water contents, depths in cm) ---
    let smw = farm.soil.theta_wp;
    let smfc = farm.soil.theta_fc.max(smw + 0.05);
    let sm0 = farm.soil.theta_sat.max(smfc + 0.03);
    let rdm = p.rdmcr.min(150.0);
    // starting soil water: GWETROOT is relative to MERRA-2's own soil porosity, so (as in the main engine) only its
    // anomaly is used, around a climatological fill (wetter for spring sowing after winter recharge)
    let start_year = if p.sow_prev_year { year - 1 } else { year };
    let anom = farm
        .weather_by_year
        .get(&start_year)
        .map_or(0.0, |w| farm.year_mean_gwet_anomaly(w));
    let base_fill = if p.sow_prev_year { 0.55 } else { 0.72 };
    let fill0 = o
        .initial_fill
        .unwrap_or(base_fill + 0.22 * anom)
        .clamp(0.15, 1.0);
    let sm_init = smw + fill0 * (smfc - smw);
    let mut rd = p.rdi.min(rdm);
    let mut sm = sm_init;
    let mut wlow = (rdm - rd) * sm_init;
    let mut dsos = 0.0_f64;

    // --- crop state ---
    let mut emerged = false;
    let mut tsum_em = 0.0;
    let mut dvs = 0.0_f64;
    let mut vern = 0.0_f64;
    let (mut wrt, mut wst, mut wso) = (0.0_f64, 0.0_f64, 0.0_f64);
    // leaf classes: (dry weight kg/ha, specific leaf area ha/kg, physiological age)
    let mut leaves: Vec<(f64, f64, f64)> = Vec::new();
    let mut laiexp = 0.0_f64;
    let mut lai = 0.0_f64;
    let mut max_lai = 0.0_f64;
    let mut tmin_hist: Vec<f64> = Vec::with_capacity(7);
    let (mut sum_tra, mut sum_tramx) = (0.0, 0.0);
    let mut anthesis_doy = None;
    let mut maturity_doy = None;
    let mut dead_leaves = 0.0_f64;

    for day in &days {
        let temp = 0.5 * (day.tmax + day.tmin);
        let tday = 0.5 * (day.tmax + temp);
        tmin_hist.push(day.tmin);
        if tmin_hist.len() > 7 {
            tmin_hist.remove(0);
        }
        let tminra = tmin_hist.iter().sum::<f64>() / tmin_hist.len() as f64;

        let et0_mm = et0_day_dew(
            day.tmax,
            day.tmin,
            day.rad / 1.0e6,
            day.rh,
            day.wind,
            day.tdew,
            lat,
            elev,
            day.doy,
        )
        .max(0.0);
        let et0 = et0_mm / 10.0; // cm/d

        // --- emergence ---
        if !emerged {
            tsum_em += (temp - p.tbasem).clamp(0.0, p.teffmx - p.tbasem);
            if tsum_em >= p.tsumem {
                emerged = true;
                let fr = p.frtb.at(0.0);
                wrt = fr * p.tdwi;
                let tadw = (1.0 - fr) * p.tdwi;
                wst = p.fstb.at(0.0) * tadw;
                wso = p.fotb.at(0.0) * tadw;
                let wlv = p.fltb.at(0.0) * tadw;
                let sla = p.slatb.at(0.0);
                leaves.push((wlv, sla, 0.0));
                laiexp = p.laiem;
                lai = wlv * sla + p.ssatb.at(0.0) * wst + p.spa * wso;
            }
            water_balance(
                day,
                et0,
                0.0,
                0.0,
                &mut sm,
                &mut wlow,
                &mut rd,
                0.0,
                rdm,
                smw,
                smfc,
                sm0,
                &mut dsos,
                o.water_limited,
            );
            continue;
        }

        // --- phenology rates ---
        let dtsum = p.dtsmtb.at(temp);
        let dvr = if dvs < 1.0 {
            let mut red = 1.0;
            if p.idsl >= 1 && p.dlo > p.dlc {
                let a = astro(day.doy, lat, day.rad);
                red = ((a.daylp - p.dlc) / (p.dlo - p.dlc)).clamp(0.0, 1.0);
            }
            if p.idsl >= 2 && dvs < p.verndvs {
                vern += p.vernrtb.at(temp);
                let vf = ((vern - p.vernbase) / (p.vernsat - p.vernbase)).clamp(0.0, 1.0);
                red *= vf;
            }
            dtsum / p.tsum1 * red
        } else {
            dtsum / p.tsum2
        };

        // --- photosynthesis ---
        let a = astro(day.doy, lat, day.rad);
        let kdif = p.kdiftb.at(dvs);
        let amax = p.amaxtb.at(dvs) * p.tmpftb.at(tday) * f_amax;
        let eff = p.efftb.at(temp) * f_eff;
        let dtga = daily_assimilation(&a, day.rad, amax, eff, lai, kdif) * p.tmnftb.at(tminra);
        let pgass = dtga * 30.0 / 44.0;

        // --- water ---
        let tramx = et0 * p.cfet * (1.0 - (-0.75 * kdif * lai).exp()) * f_tra;
        let tra = water_balance(
            day,
            et0,
            tramx,
            kdif * lai,
            &mut sm,
            &mut wlow,
            &mut rd,
            p.depnr,
            rdm,
            smw,
            smfc,
            sm0,
            &mut dsos,
            o.water_limited,
        );
        let rftra = if tramx > 1e-9 {
            (tra / tramx).clamp(0.0, 1.0)
        } else {
            1.0
        };
        sum_tra += tra;
        sum_tramx += tramx;
        let gass = pgass * rftra;

        // --- respiration, conversion, partitioning ---
        let wlv: f64 = leaves.iter().map(|l| l.0).sum();
        let rmres = (p.rmr * wrt + p.rml * wlv + p.rms * wst + p.rmo * wso)
            * p.rfsetb.at(dvs)
            * p.q10.powf((temp - 25.0) / 10.0);
        let asrc = (gass - rmres.min(gass)).max(0.0);
        let fr = p.frtb.at(dvs);
        let (fl, fs, fo) = (p.fltb.at(dvs), p.fstb.at(dvs), p.fotb.at(dvs));
        let cvf = 1.0 / ((fl / p.cvl + fs / p.cvs + fo / p.cvo) * (1.0 - fr) + fr / p.cvr);
        let dmi = cvf * asrc;
        let admi = (1.0 - fr) * dmi;
        let (grrt, grlv, grst, grso) = (fr * dmi, fl * admi, fs * admi, fo * admi);
        let drrt = wrt * p.rdrrtb.at(dvs);
        let drst = wst * p.rdrstb.at(dvs);

        // --- leaf death: water stress, self-shading, then ageing ---
        let laicr = 3.2 / kdif.max(0.1);
        let dslv1 = wlv * (1.0 - rftra) * p.perdl;
        let dslv2 = wlv * (0.03 * (lai - laicr) / laicr).clamp(0.0, 0.03);
        let mut dslv = dslv1.max(dslv2);
        // remove from the oldest classes first
        for l in leaves.iter_mut().rev() {
            if dslv <= 0.0 {
                break;
            }
            let take = dslv.min(l.0);
            l.0 -= take;
            dslv -= take;
            dead_leaves += take;
        }
        let fysage = ((temp - p.tbase) / (35.0 - p.tbase)).max(0.0);
        for l in leaves.iter_mut() {
            l.2 += fysage;
        }
        leaves.retain(|l| {
            let keep = l.2 <= p.span && l.0 > 1e-9;
            if !keep {
                dead_leaves += l.0;
            }
            keep
        });

        // --- new leaves: exponential juvenile phase limited by assimilates ---
        let mut slat = p.slatb.at(dvs);
        if laiexp < 6.0 && dvs < 0.6 {
            let dteff = (temp - p.tbase).max(0.0);
            let glaiex = laiexp * p.rgrlai * dteff;
            laiexp += glaiex;
            if grlv > 0.0 {
                let glasol = grlv * slat;
                let gla = glaiex.min(glasol);
                if gla > 0.0 {
                    slat = gla / grlv;
                }
            }
        }
        if grlv > 0.0 {
            // newest class first so death takes the oldest (end of the list)
            leaves.insert(0, (grlv, slat, 0.0));
        }

        // --- integrate ---
        wrt = (wrt + grrt - drrt).max(0.0);
        wst = (wst + grst - drst).max(0.0);
        wso = (wso + grso).max(0.0);
        lai = leaves.iter().map(|l| l.0 * l.1).sum::<f64>() + p.ssatb.at(dvs) * wst + p.spa * wso;
        max_lai = max_lai.max(lai);

        // --- roots (grow until anthesis while assimilates go to them) ---
        if dvs < 1.0 && fr > 0.0 && rd < rdm {
            let rr = p.rri.min(rdm - rd);
            let wdr = if rdm - rd > 1e-9 {
                wlow * rr / (rdm - rd)
            } else {
                0.0
            };
            wlow -= wdr;
            sm = (sm * rd + wdr) / (rd + rr);
            rd += rr;
        }

        let before = dvs;
        dvs += dvr;
        if before < 1.0 && dvs >= 1.0 && day.harvest_year {
            anthesis_doy = Some(day.doy);
        }
        if dvs >= 2.0 {
            dvs = 2.0;
            if day.harvest_year {
                maturity_doy = Some(day.doy);
            }
            break;
        }
    }

    let wlv: f64 = leaves.iter().map(|l| l.0).sum();
    Ok(CanopyResult {
        crop: p.id.to_string(),
        year,
        yield_t_ha: (wso / (1.0 - p.moisture) / 1000.0 * 100.0).round() / 100.0,
        twso: wso.round(),
        total_biomass: (wlv + dead_leaves + wst + wso).round(),
        max_lai: (max_lai * 100.0).round() / 100.0,
        anthesis_doy,
        maturity_doy,
        matured: dvs >= 2.0,
        transpiration: (sum_tra * 10.0).round() / 10.0,
        potential_transpiration: (sum_tramx * 10.0).round() / 10.0,
    })
}

/// One day of the free-draining two-layer water balance (cm). Returns the actual transpiration.
#[allow(clippy::too_many_arguments)]
fn water_balance(
    day: &Day,
    et0: f64,
    tramx: f64,
    kdif_lai: f64,
    sm: &mut f64,
    wlow: &mut f64,
    rd: &mut f64,
    depnr: f64,
    rdm: f64,
    smw: f64,
    smfc: f64,
    sm0: f64,
    dsos: &mut f64,
    water_limited: bool,
) -> f64 {
    let rdz = (*rd).max(1.0);
    // soil evaporation below the canopy, Ritchie-type drying after rain
    let es0 = et0 * (-0.75 * kdif_lai).exp();
    let evs = if day.prcp_cm >= 0.5 {
        *dsos = 1.0;
        es0
    } else {
        *dsos += 1.0;
        es0 * ((*dsos).sqrt() - (*dsos - 1.0).sqrt())
    };
    let evs = evs.min(((*sm - smw / 3.0) * rdz).max(0.0));
    // transpiration reduced below the critical soil moisture
    let tra = if !water_limited {
        tramx
    } else if tramx > 0.0 {
        let p = critical_depletion(et0, depnr.max(1.0));
        let smcr = (1.0 - p) * (smfc - smw) + smw;
        let rfws = ((*sm - smw) / (smcr - smw).max(1e-6)).clamp(0.0, 1.0);
        (rfws * tramx).min(((*sm - smw) * rdz).max(0.0))
    } else {
        0.0
    };
    // infiltration (excess above saturation runs off), then drainage above field capacity
    let mut w = *sm * rdz + day.prcp_cm - evs - if water_limited { tra } else { 0.0 };
    w = w.min(sm0 * rdz).max(0.0);
    let excess = (w - smfc * rdz).max(0.0);
    w -= excess;
    let cap_low = (rdm - rdz).max(0.0) * smfc;
    *wlow = (*wlow + excess).min(cap_low);
    *sm = w / rdz;
    tra
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prepare_farm_json;

    fn real(id: &str) -> PreparedFarm {
        let p = format!(
            "{}/../../apps/web/public/data/farms/{id}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        prepare_farm_json(&std::fs::read_to_string(p).unwrap())
            .unwrap()
            .with_full_record()
    }

    #[test]
    fn critical_depletion_follows_demand_and_crop_group() {
        assert!(critical_depletion(0.2, 4.5) > critical_depletion(0.6, 4.5));
        assert!(critical_depletion(0.4, 5.0) > critical_depletion(0.4, 2.0));
        assert!((0.1..=0.95).contains(&critical_depletion(1.0, 1.0)));
    }

    #[test]
    fn winter_wheat_flowers_in_late_spring_and_ripens_in_summer() {
        let f = real("baragan");
        let mut ant = Vec::new();
        let mut mat = Vec::new();
        for y in 2005..2025 {
            let r = simulate(&f, "wheat", y, &CanopyOptions::default()).unwrap();
            assert!(r.matured, "{y}: not matured");
            ant.push(r.anthesis_doy.unwrap() as f64);
            mat.push(r.maturity_doy.unwrap() as f64);
        }
        let m = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        // Baragan: heading/anthesis mid-May to early June, harvest late June to mid July
        assert!((130.0..165.0).contains(&m(&ant)), "anthesis {}", m(&ant));
        assert!((170.0..205.0).contains(&m(&mat)), "maturity {}", m(&mat));
    }

    #[test]
    fn maize_ripens_in_late_summer() {
        let f = real("baragan");
        let r = simulate(&f, "maize", 2015, &CanopyOptions::default()).unwrap();
        assert!(r.matured);
        assert!(
            (205..275).contains(&r.maturity_doy.unwrap()),
            "{:?}",
            r.maturity_doy
        );
    }

    #[test]
    fn potential_yields_are_in_the_physiological_range_and_water_only_lowers_them() {
        let f = real("baragan");
        for (crop, lo, hi) in [("wheat", 6.0, 13.0), ("maize", 9.0, 19.0)] {
            let mut pot = Vec::new();
            for y in 2010..2020 {
                let o = CanopyOptions {
                    water_limited: false,
                    ..Default::default()
                };
                let rp = simulate(&f, crop, y, &o).unwrap();
                let rw = simulate(&f, crop, y, &CanopyOptions::default()).unwrap();
                assert!(rw.yield_t_ha <= rp.yield_t_ha + 1e-9, "{crop} {y}");
                assert!(rw.transpiration <= rw.potential_transpiration + 1e-9);
                pot.push(rp.yield_t_ha);
            }
            let m = pot.iter().sum::<f64>() / pot.len() as f64;
            assert!((lo..hi).contains(&m), "{crop} potential {m}");
        }
    }

    #[test]
    fn drought_years_are_worse_than_wet_years() {
        // Baragan maize: 2007 and 2012 droughts vs 2014 and 2016
        let f = real("baragan");
        let y = |yr| {
            simulate(&f, "maize", yr, &CanopyOptions::default())
                .unwrap()
                .yield_t_ha
        };
        assert!(
            y(2007).max(y(2012)) < y(2014).min(y(2016)),
            "{} {} {} {}",
            y(2007),
            y(2012),
            y(2014),
            y(2016)
        );
    }
}
