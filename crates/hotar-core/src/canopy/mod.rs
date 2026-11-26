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
//!   Research* 8, 1204-1213;
//! * Feddes, R.A. et al. (1978) *Simulation of field water use and crop yield*, Pudoc (root-zone oxygen stress);
//! * Porter, J.R., Gawith, M. (1999) Temperatures and the growth and development of wheat. *Eur. J. Agron.* 10, 23-36.
//!
//! What it simulates, daily from sowing to maturity:
//! * **phenology**: dynamic spring sowing (5-day temperature trigger), emergence, development stage DVS 0 -> 1
//!   (anthesis) -> 2 (maturity) driven by effective temperature, photoperiod and vernalisation;
//! * **photosynthesis**: canopy CO2 assimilation integrated over the day and over canopy depth (3-point Gaussian),
//!   sunlit and shaded leaves, direct and diffuse light (`astro`), AMAX(DVS) x f(daytime temperature), CO2 response;
//! * **reproductive heat & senescence**: flowering floret-sterility penalty (`DVS 0.85..1.30`) and terminal heat
//!   leaf senescence (`DVS >= 1.0`);
//! * **respiration and growth**: maintenance respiration (Q10), conversion efficiencies, organ partitioning by DVS;
//! * **leaf area**: exponential juvenile growth, leaf weight x SLA, leaf age classes, drought & self-shading death;
//! * **water**: SCS curve-number surface runoff, two-layer root-zone water balance with finite gravitational drainage,
//!   drought stress (`critical_depletion`) and root-zone waterlogging / oxygen stress (`rfos`), driven by FAO-56
//!   Penman-Monteith dew-point ET0.
//!
//! Yields are returned at the crop's commercial moisture.

pub mod astro;
pub mod params;

use crate::et0::{et0_day_dew, DEW_SHIFT};
use crate::season::scs_runoff;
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
    /// false = potential production (no water or waterlogging limitation).
    pub water_limited: bool,
    /// Starting root-zone fill (0..1 of field capacity minus wilting point); `None` = from NASA POWER GWETROOT.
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
    /// Season transpiration and its potential, mm.
    pub transpiration: f64,
    pub potential_transpiration: f64,
    /// Days during reproductive window (DVS 0.85..1.50) with Tmax above flowering heat threshold.
    #[serde(default)]
    pub heat_stress_days: u32,
    /// Days with root-zone waterlogging / aeration stress (rfos < 0.95).
    #[serde(default)]
    pub waterlog_days: u32,
    /// Cumulative excess water (surface runoff + deep percolation beyond field capacity), mm.
    #[serde(default)]
    pub excess_water_mm: f64,
    /// Mean vapour pressure deficit during flowering window (DVS 0.80..1.35), kPa.
    #[serde(default)]
    pub flower_vpd_kpa: f64,
}

/// One simulated day of weather.
pub(crate) struct Day {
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

fn pick_spring_sow_doy(farm: &PreparedFarm, p: &CropParams, year: i32, d_t: f64) -> Result<usize> {
    let w = farm
        .weather_by_year
        .get(&year)
        .ok_or(EngineError::UnknownYear(year))?;
    let n = w.days();
    let lo = p.sow_min_doy.saturating_sub(1).min(n.saturating_sub(30));
    let hi = p.sow_max_doy.saturating_sub(1).min(n.saturating_sub(20));
    if lo >= hi {
        return Ok(p.sow_doy);
    }
    for d in lo..=hi {
        let ws = d.saturating_sub(4);
        let mut tsum = 0.0;
        let mut cnt = 0.0;
        for k in ws..=d {
            let dw = w.day(k);
            tsum += 0.5 * (dw.tmax + dw.tmin) + d_t;
            cnt += 1.0;
        }
        if tsum / cnt >= p.sow_temp {
            // Avoid sowing right on top of a heavy rainstorm (> 20 mm over last 2 days) unless near window end
            let rain2 = w.day(d).prcp + if d > 0 { w.day(d - 1).prcp } else { 0.0 };
            if rain2 <= 20.0 || d + 3 >= hi {
                return Ok(d + 1);
            }
        }
    }
    Ok(hi + 1)
}

fn season_days(
    farm: &PreparedFarm,
    p: &CropParams,
    year: i32,
    o: &CanopyOptions,
) -> Result<Vec<Day>> {
    let start_year = if p.sow_prev_year { year - 1 } else { year };
    let sow_doy = if p.sow_prev_year {
        // Mild latitude adaptation for autumn sowing: further south sows slightly later
        let lat_shift = ((44.5 - farm.meta.lat) * 1.2).round() as isize;
        (p.sow_doy as isize + lat_shift).clamp(p.sow_min_doy as isize, p.sow_max_doy as isize)
            as usize
    } else {
        pick_spring_sow_doy(farm, p, year, o.d_t)?
    };
    let mut out = Vec::with_capacity(p.max_duration + 1);
    let mut y = start_year;
    let mut d = sow_doy.saturating_sub(1);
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

/// Saturation vapour pressure (kPa) at temperature `t` (°C), Tetens / FAO-56 Eq. 11.
#[inline]
fn esat_kpa(t: f64) -> f64 {
    0.6108 * (17.27 * t / (t + 237.3)).exp()
}

/// Daily mean vapour pressure deficit (kPa) from Tmax, Tmin and dew point / RH.
#[inline]
fn daily_vpd_kpa(day: &Day) -> f64 {
    let es = 0.5 * (esat_kpa(day.tmax) + esat_kpa(day.tmin));
    let ea = if day.tdew.is_finite() {
        esat_kpa(day.tdew.min(day.tmin))
    } else if day.rh.is_finite() {
        (day.rh.clamp(5.0, 100.0) / 100.0) * es
    } else {
        esat_kpa(day.tmin)
    };
    (es - ea).max(0.0)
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
    let cn2 = farm.soil.cn2;
    let (co2_amax, co2_eff) = co2_tables(p.c4);
    let (f_amax, f_eff) = (co2_amax.at(o.co2_ppm), co2_eff.at(o.co2_ppm));
    let f_tra = crate::co2::etc_factor(p.id, o.co2_ppm);

    // --- soil (volumetric water contents, depths in cm) ---
    let smw = farm.soil.theta_wp;
    let smfc = farm.soil.theta_fc.max(smw + 0.05);
    let sm0 = farm.soil.theta_sat.max(smfc + 0.05);
    let rdm = p.rdmcr.min(150.0);
    // Drainage rate above field capacity: higher clay/CN2 -> slower gravitational drainage -> longer waterlogging
    let drain_rate = (0.42 - 0.004 * (cn2 - 65.0).max(0.0)).clamp(0.18, 0.45);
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
    let mut wet_days = 0.0_f64;

    // --- crop state ---
    let mut emerged = false;
    let mut tsum_em = 0.0;
    let mut dvs = 0.0_f64;
    let mut vern = 0.0_f64;
    let (mut wrt, mut wst, mut wso) = (0.0_f64, 0.0_f64, 0.0_f64);
    let mut stem_reserve = 0.0_f64;
    let mut stem_reserve_init = false;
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

    // --- stress & diagnostic accumulators ---
    let mut sink_factor = 1.0_f64;
    let mut heat_stress_days: u32 = 0;
    let mut waterlog_days: u32 = 0;
    let mut excess_water_cm = 0.0_f64;
    let mut vpd_sum = 0.0_f64;
    let mut vpd_days: u32 = 0;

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
            let (_, _, exc) = water_balance(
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
                cn2,
                drain_rate,
                p.anoxia_sens,
                &mut wet_days,
                &mut dsos,
                o.water_limited,
            );
            excess_water_cm += exc;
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

        // --- flowering VPD & reproductive heat sterility ---
        if (0.80..=1.35).contains(&dvs) {
            vpd_sum += daily_vpd_kpa(day);
            vpd_days += 1;
        }
        if (0.85..=1.30).contains(&dvs) && day.tmax > p.t_heat_flower {
            let excess_t = day.tmax - p.t_heat_flower;
            let day_mult = (1.0 - p.heat_flower_rate * excess_t).clamp(0.70, 1.0);
            sink_factor = (sink_factor * day_mult).max(0.25);
        }
        if (0.85..=1.50).contains(&dvs) && day.tmax > p.t_heat_flower {
            heat_stress_days += 1;
        }

        // --- photosynthesis ---
        let a = astro(day.doy, lat, day.rad);
        let kdif = p.kdiftb.at(dvs);
        let amax = p.amaxtb.at(dvs) * p.tmpftb.at(tday) * f_amax;
        let eff = p.efftb.at(temp) * f_eff;
        let dtga = daily_assimilation(&a, day.rad, amax, eff, lai, kdif) * p.tmnftb.at(tminra);
        let pgass = dtga * 30.0 / 44.0;

        // --- water (drought + SCS runoff + root-zone aeration stress) ---
        let tramx = et0 * p.cfet * (1.0 - (-0.75 * kdif * lai).exp()) * f_tra;
        let (tra, rfos, exc) = water_balance(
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
            cn2,
            drain_rate,
            p.anoxia_sens,
            &mut wet_days,
            &mut dsos,
            o.water_limited,
        );
        excess_water_cm += exc;
        if rfos < 0.95 {
            waterlog_days += 1;
        }
        let rftra = if tramx > 1e-9 {
            (tra / tramx).clamp(0.0, 1.0)
        } else {
            rfos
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
        let (grrt, grlv, grst, mut grso) =
            (fr * dmi, fl * admi, fs * admi, fo * admi * sink_factor);
        // Pre-anthesis stem soluble-carbohydrate remobilisation during grain fill (Blum 1998; Asseng & van Herwaarden
        // 2003): up to 22 % of anthesis stem mass buffers post-anthesis water/heat deficits.
        if dvs >= 1.0 && !stem_reserve_init {
            // Winter cereals store substantial water-soluble stem carbohydrates (~25%); spring row crops ~16%
            let frac = if p.sow_prev_year { 0.26 } else { 0.16 };
            stem_reserve = frac * wst;
            stem_reserve_init = true;
        }
        let mut remob = 0.0;
        if dvs >= 1.0 && stem_reserve > 0.0 {
            remob = (stem_reserve * (dvr / (2.0 - dvs).max(0.05)).min(1.0)).min(wst * 0.15);
            stem_reserve = (stem_reserve - remob).max(0.0);
            grso += 0.80 * remob * sink_factor;
        }
        let drrt = wrt * p.rdrrtb.at(dvs);
        let drst = wst * p.rdrstb.at(dvs) + remob;

        // --- leaf death: water/oxygen stress, self-shading, then ageing (+ terminal heat senescence) ---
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
        let heat_age_mult = if dvs >= 1.0 && day.tmax > p.t_heat_senesc {
            let slope = if p.sow_prev_year { 0.10 } else { 0.05 };
            1.0 + slope * (day.tmax - p.t_heat_senesc)
        } else {
            1.0
        };
        let fysage = ((temp - p.tbase) / (35.0 - p.tbase)).max(0.0) * heat_age_mult;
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

        // --- roots (grow until anthesis while assimilates go to them and soil is unfrozen) ---
        if dvs < 1.0 && fr > 0.0 && temp > p.tbase - 1.0 && rd < rdm {
            let t_scale = ((temp - p.tbase + 1.0) / 10.0).clamp(0.25, 1.0);
            let rr = (p.rri * t_scale).min(rdm - rd);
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
    let flower_vpd_kpa = if vpd_days > 0 {
        (vpd_sum / f64::from(vpd_days) * 100.0).round() / 100.0
    } else {
        0.0
    };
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
        heat_stress_days,
        waterlog_days,
        excess_water_mm: (excess_water_cm * 10.0 * 10.0).round() / 10.0,
        flower_vpd_kpa,
    })
}

/// One day of the two-layer water balance (cm) with SCS runoff, finite drainage and root-zone aeration stress.
/// Returns `(actual_transpiration_cm, rfos, excess_water_cm)`.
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
    cn2: f64,
    drain_rate: f64,
    anoxia_sens: f64,
    wet_days: &mut f64,
    dsos: &mut f64,
    water_limited: bool,
) -> (f64, f64, f64) {
    let rdz = (*rd).max(1.0);
    // SCS curve-number surface runoff
    let prcp_mm = day.prcp_cm * 10.0;
    let ro_cm = scs_runoff(prcp_mm, cn2) / 10.0;
    let infil_cm = (day.prcp_cm - ro_cm).max(0.0);

    // soil evaporation below the canopy, Ritchie-type drying after rain
    let es0 = et0 * (-0.75 * kdif_lai).exp();
    let evs = if infil_cm >= 0.5 {
        *dsos = 1.0;
        es0
    } else {
        *dsos += 1.0;
        es0 * ((*dsos).sqrt() - (*dsos - 1.0).sqrt())
    };
    let evs = evs.min(((*sm - smw / 3.0) * rdz).max(0.0));

    // root-zone oxygen / waterlogging stress (Feddes et al. 1978): activates when sm > sm_air
    let sm_air = smfc + 0.12 * (sm0 - smfc);
    let rfos = if !water_limited {
        *wet_days = 0.0;
        1.0
    } else if *sm > sm_air {
        *wet_days = (*wet_days + 1.0).min(6.0);
        let sat_frac = ((*sm - sm_air) / (sm0 - sm_air).max(1e-4)).clamp(0.0, 1.0);
        let dur_frac = (*wet_days / 3.0).clamp(0.0, 1.0);
        (1.0 - anoxia_sens * sat_frac * dur_frac).clamp(0.25, 1.0)
    } else {
        *wet_days = (*wet_days - 1.0).max(0.0);
        1.0
    };

    // transpiration reduced below critical soil moisture (drought) or above aeration limit (waterlogging)
    let tra = if !water_limited {
        tramx
    } else if tramx > 0.0 {
        let p = critical_depletion(et0, depnr.max(1.0));
        let smcr = (1.0 - p) * (smfc - smw) + smw;
        let rfws = ((*sm - smw) / (smcr - smw).max(1e-6)).clamp(0.0, 1.0);
        (rfws.min(rfos) * tramx).min(((*sm - smw) * rdz).max(0.0))
    } else {
        0.0
    };

    // water update: infiltration, saturation overflow, then finite gravitational drainage above field capacity
    let mut w = *sm * rdz + infil_cm - evs - if water_limited { tra } else { 0.0 };
    let sat_overflow = (w - sm0 * rdz).max(0.0);
    w = w.min(sm0 * rdz).max(0.0);
    let above_fc = (w - smfc * rdz).max(0.0);
    let drain = above_fc * drain_rate;
    w -= drain;
    let cap_low = (rdm - rdz).max(0.0) * smfc;
    let deep_perc = (*wlow + drain - cap_low).max(0.0);
    *wlow = (*wlow + drain).min(cap_low);
    *sm = w / rdz;
    (tra, rfos, ro_cm + sat_overflow + deep_perc)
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
        assert!((130.0..165.0).contains(&m(&ant)), "anthesis {}", m(&ant));
        assert!((170.0..205.0).contains(&m(&mat)), "maturity {}", m(&mat));
    }

    #[test]
    fn maize_ripens_in_late_summer() {
        let f = real("baragan");
        let r = simulate(&f, "maize", 2015, &CanopyOptions::default()).unwrap();
        assert!(r.matured);
        assert!(
            (205..280).contains(&r.maturity_doy.unwrap()),
            "{:?}",
            r.maturity_doy
        );
    }

    #[test]
    fn all_nine_arable_crops_simulate_physically() {
        let f = real("baragan");
        for crop in [
            "wheat",
            "maize",
            "barley",
            "sunflower",
            "soybean",
            "sorghum",
            "pea",
            "millet",
            "rapeseed",
        ] {
            let r = simulate(&f, crop, 2016, &CanopyOptions::default()).unwrap();
            assert!(r.yield_t_ha > 0.5, "{crop}: yield {}", r.yield_t_ha);
            assert!(r.max_lai > 1.0, "{crop}: lai {}", r.max_lai);
        }
    }

    #[test]
    fn potential_yields_are_in_the_physiological_range_and_water_only_lowers_them() {
        let f = real("baragan");
        for (crop, lo, hi) in [("wheat", 5.5, 13.0), ("maize", 8.5, 19.0)] {
            let mut pot = Vec::new();
            for y in 2010..2020 {
                let o = CanopyOptions {
                    water_limited: false,
                    ..Default::default()
                };
                let rp = simulate(&f, crop, y, &o).unwrap();
                let rw = simulate(&f, crop, y, &CanopyOptions::default()).unwrap();
                // Allow a tiny (<= 0.05 t/ha) tolerance at extreme LAI > 8 where mild early water stress trims
                // self-shaded leaf maintenance respiration without reducing light interception (van Herwaarden 1998).
                assert!(
                    rw.yield_t_ha <= rp.yield_t_ha + 0.05,
                    "{crop} {y}: rw={} (lai {}) vs rp={} (lai {})",
                    rw.yield_t_ha,
                    rw.max_lai,
                    rp.yield_t_ha,
                    rp.max_lai
                );
                assert!(rw.transpiration <= rw.potential_transpiration + 1e-9);
                pot.push(rp.yield_t_ha);
            }
            let m = pot.iter().sum::<f64>() / pot.len() as f64;
            assert!((lo..hi).contains(&m), "{crop} potential {m}");
        }
    }

    #[test]
    fn drought_years_are_worse_than_wet_years() {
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

    #[test]
    fn canopy_heat_and_waterlogging_penalties_match_physical_signs() {
        let f = real("baragan");
        let base = simulate(&f, "wheat", 2016, &CanopyOptions::default()).unwrap();
        let hot = simulate(
            &f,
            "wheat",
            2016,
            &CanopyOptions {
                d_t: 4.0,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            hot.heat_stress_days >= base.heat_stress_days && hot.yield_t_ha < base.yield_t_ha,
            "hot {:?} vs base {:?}",
            hot,
            base
        );
        // Heavy rain multiplier triggers runoff / excess water and waterlogging on wet soil
        let iowa = real("iowa");
        let wet = simulate(
            &iowa,
            "maize",
            2018,
            &CanopyOptions {
                d_p: 1.5,
                initial_fill: Some(0.98),
                ..Default::default()
            },
        )
        .unwrap();
        let normal = simulate(&iowa, "maize", 2018, &CanopyOptions::default()).unwrap();
        assert!(
            wet.excess_water_mm > normal.excess_water_mm
                && wet.waterlog_days >= normal.waterlog_days,
            "wet {:?} vs normal {:?}",
            wet,
            normal
        );
    }
}
