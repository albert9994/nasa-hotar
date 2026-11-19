//! Daylength, radiation geometry and canopy photosynthesis.
//!
//! Equations from Goudriaan & van Laar (1994) "Modelling potential crop growth processes", Spitters, Toussaint &
//! Goudriaan (1986) "Separating the diffuse and direct component of global radiation" and Spitters (1986)
//! "Separating the diffuse and direct component ... II. Calculation of canopy photosynthesis", as used by the WOFOST
//! system description (Supit et al. 1994).

use std::f64::consts::PI;

const RAD: f64 = PI / 180.0;
/// Three-point Gaussian integration (abscissas and weights on 0..1).
pub const XGAUSS: [f64; 3] = [0.112_701_7, 0.5, 0.887_298_3];
pub const WGAUSS: [f64; 3] = [0.277_777_8, 0.444_444_4, 0.277_777_8];

/// Daily astronomy and radiation of one day.
#[derive(Debug, Clone, Copy)]
pub struct Astro {
    /// Astronomical and photoperiodic daylength, h.
    pub dayl: f64,
    pub daylp: f64,
    pub sinld: f64,
    pub cosld: f64,
    /// Daily integral of sin(beta) weighted for the atmosphere (s).
    pub dsinbe: f64,
    /// Extraterrestrial radiation, J/m2/d.
    pub angot: f64,
    /// Atmospheric transmission and diffuse radiation at perpendicular incidence (J/m2/s).
    pub atmtr: f64,
    pub difpp: f64,
}

/// Astronomy of day `doy` (1-366) at latitude `lat` (degrees) with global radiation `avrad` (J/m2/d).
pub fn astro(doy: usize, lat: f64, avrad: f64) -> Astro {
    let lat = lat.clamp(-66.0, 66.0);
    let dec = -((23.45 * RAD).sin() * (2.0 * PI * (doy as f64 + 10.0) / 365.0).cos()).asin();
    let sinld = (RAD * lat).sin() * dec.sin();
    let cosld = (RAD * lat).cos() * dec.cos();
    let aob = (sinld / cosld).clamp(-1.0, 1.0);
    let dayl = 12.0 * (1.0 + 2.0 * aob.asin() / PI);
    // photoperiodic daylength: the sun 4 degrees below the horizon
    let aob_p = ((4.0 * RAD).sin() + sinld) / cosld;
    let daylp = 12.0 * (1.0 + 2.0 * aob_p.clamp(-1.0, 1.0).asin() / PI);
    let root = (1.0 - aob * aob).max(0.0).sqrt();
    let dsinb = 3600.0 * (dayl * sinld + 24.0 * cosld * root / PI);
    let dsinbe = 3600.0
        * (dayl * (sinld + 0.4 * (sinld * sinld + 0.5 * cosld * cosld))
            + 12.0 * cosld * (2.0 + 3.0 * 0.4 * sinld) * root / PI);
    let sc = 1370.0 * (1.0 + 0.033 * (2.0 * PI * doy as f64 / 365.0).cos());
    let angot = (sc * dsinb).max(1.0);
    let atmtr = (avrad / angot).clamp(0.0, 0.9);
    let frdif = if atmtr > 0.75 {
        0.23
    } else if atmtr > 0.35 {
        1.33 - 1.46 * atmtr
    } else if atmtr > 0.07 {
        1.0 - 2.3 * (atmtr - 0.07).powi(2)
    } else {
        1.0
    };
    Astro {
        dayl,
        daylp,
        sinld,
        cosld,
        dsinbe: dsinbe.max(1.0),
        angot,
        atmtr,
        difpp: frdif * atmtr * 0.5 * sc,
    }
}

/// Instantaneous gross CO2 assimilation of the canopy (kg CO2 / ha / h), Gaussian integration over canopy depth,
/// sunlit and shaded leaves (Goudriaan 1986).
pub fn canopy_assimilation(
    amax: f64,
    eff: f64,
    lai: f64,
    kdif: f64,
    sinb: f64,
    pardir: f64,
    pardif: f64,
) -> f64 {
    if amax <= 0.0 || lai <= 0.0 || sinb <= 0.0 {
        return 0.0;
    }
    const SCV: f64 = 0.2;
    let sq = (1.0 - SCV).sqrt();
    let refh = (1.0 - sq) / (1.0 + sq);
    let refs = refh * 2.0 / (1.0 + 1.6 * sinb);
    let kdirbl = (0.5 / sinb) * kdif / (0.8 * sq);
    let kdirt = kdirbl * sq;
    let amx = amax.max(2.0);
    let mut fgros = 0.0;
    for i in 0..3 {
        let laic = lai * XGAUSS[i];
        let visdf = (1.0 - refs) * pardif * kdif * (-kdif * laic).exp();
        let vist = (1.0 - refs) * pardir * kdirt * (-kdirt * laic).exp();
        let visd = (1.0 - SCV) * pardir * kdirbl * (-kdirbl * laic).exp();
        let visshd = visdf + vist - visd;
        let fgrsh = amax * (1.0 - (-visshd * eff / amx).exp());
        let vispp = (1.0 - SCV) * pardir / sinb;
        let fgrsun = if vispp <= 0.0 {
            fgrsh
        } else {
            amax * (1.0 - (amax - fgrsh) * (1.0 - (-vispp * eff / amx).exp()) / (eff * vispp))
        };
        let fslla = (-kdirbl * laic).exp();
        fgros += (fslla * fgrsun + (1.0 - fslla) * fgrsh) * WGAUSS[i];
    }
    fgros * lai
}

/// Daily gross CO2 assimilation of the canopy (kg CO2 / ha / d), Gaussian integration over the day.
pub fn daily_assimilation(a: &Astro, avrad: f64, amax: f64, eff: f64, lai: f64, kdif: f64) -> f64 {
    let mut dtga = 0.0;
    for i in 0..3 {
        let hour = 12.0 + 0.5 * a.dayl * XGAUSS[i];
        let sinb = (a.sinld + a.cosld * (2.0 * PI * (hour + 12.0) / 24.0).cos()).max(0.0);
        let par = 0.5 * avrad * sinb * (1.0 + 0.4 * sinb) / a.dsinbe;
        let pardif = par.min(sinb * a.difpp);
        let pardir = par - pardif;
        dtga += canopy_assimilation(amax, eff, lai, kdif, sinb, pardir, pardif) * WGAUSS[i];
    }
    dtga * a.dayl
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daylength_is_right_at_the_solstices_and_the_equator() {
        let june = astro(172, 52.0, 2.0e7);
        assert!((june.dayl - 16.6).abs() < 0.3, "{}", june.dayl);
        assert!(june.daylp > june.dayl);
        let dec = astro(355, 52.0, 2.0e6);
        assert!((dec.dayl - 7.8).abs() < 0.3, "{}", dec.dayl);
        let eq = astro(80, 0.0, 2.0e7);
        assert!((eq.dayl - 12.0).abs() < 0.1);
    }

    #[test]
    fn extraterrestrial_radiation_is_physical() {
        // ~41 MJ/m2/d at 52 N in July (FAO-56 example 18 uses 41.09 at 50.8 N)
        let a = astro(187, 50.8, 2.2e7);
        assert!((a.angot / 1e6 - 41.1).abs() < 1.0, "{}", a.angot / 1e6);
    }

    #[test]
    fn canopy_assimilation_saturates_with_leaf_area() {
        let a = astro(180, 45.0, 2.5e7);
        let f = |lai| daily_assimilation(&a, 2.5e7, 40.0, 0.45, lai, 0.6);
        assert!(f(1.0) < f(3.0) && f(3.0) < f(6.0));
        // diminishing returns: 3 -> 6 adds less than 0 -> 3
        assert!(f(6.0) - f(3.0) < f(3.0));
        // a full summer canopy fixes several hundred kg CO2/ha/d (Goudriaan & van Laar: ~400-700)
        assert!((300.0..900.0).contains(&f(5.0)), "{}", f(5.0));
    }
}
