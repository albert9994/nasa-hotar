//! Crop parameters of Hotar Canopy and the piecewise-linear interpolation tables they use.
//!
//! Physiological parameter structure follows standard mechanistic crop-growth ecophysiology (Goudriaan & van Laar
//! 1994; Spitters 1986; Boons-Prins et al. 1993). Initial values sit within published European field-crop ranges
//! and are evaluated out-of-sample against county yield statistics by `hotar-bench`.

/// Piecewise-linear lookup table: `(x, y)` pairs with increasing `x`, held constant beyond the endpoints.
#[derive(Debug, Clone)]
pub struct PiecewiseTable(pub Vec<(f64, f64)>);

impl PiecewiseTable {
    pub fn new(flat: &[f64]) -> PiecewiseTable {
        PiecewiseTable(flat.chunks(2).map(|c| (c[0], c[1])).collect())
    }

    pub fn at(&self, x: f64) -> f64 {
        let t = &self.0;
        if t.is_empty() {
            return 0.0;
        }
        if x <= t[0].0 {
            return t[0].1;
        }
        for w in t.windows(2) {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            if x <= x1 {
                let f = if x1 > x0 { (x - x0) / (x1 - x0) } else { 1.0 };
                return y0 + f * (y1 - y0);
            }
        }
        t[t.len() - 1].1
    }
}

/// Crop ecophysiological parameters (units: kg/ha, °C, days, cm).
#[derive(Debug, Clone)]
pub struct CropParams {
    pub id: &'static str,
    // --- calendar ---
    /// Sowing day of year; `sow_prev_year` = sown in the autumn of the previous calendar year (winter crops).
    pub sow_doy: usize,
    pub sow_prev_year: bool,
    pub max_duration: usize,
    // --- emergence and phenology ---
    pub tbasem: f64,
    pub teffmx: f64,
    pub tsumem: f64,
    /// 0 = temperature only, 1 = + photoperiod, 2 = + vernalisation
    pub idsl: u8,
    pub dlo: f64,
    pub dlc: f64,
    pub tsum1: f64,
    pub tsum2: f64,
    pub dtsmtb: PiecewiseTable,
    pub vernsat: f64,
    pub vernbase: f64,
    pub verndvs: f64,
    pub vernrtb: PiecewiseTable,
    // --- initial state ---
    pub tdwi: f64,
    pub laiem: f64,
    pub rgrlai: f64,
    // --- green area ---
    pub slatb: PiecewiseTable,
    pub spa: f64,
    pub ssatb: PiecewiseTable,
    pub span: f64,
    pub tbase: f64,
    // --- assimilation ---
    pub kdiftb: PiecewiseTable,
    pub efftb: PiecewiseTable,
    pub amaxtb: PiecewiseTable,
    pub tmpftb: PiecewiseTable,
    pub tmnftb: PiecewiseTable,
    /// C4 photosynthesis (no CO2 fertilisation of AMAX)
    pub c4: bool,
    // --- conversion of assimilates ---
    pub cvl: f64,
    pub cvo: f64,
    pub cvr: f64,
    pub cvs: f64,
    // --- maintenance respiration ---
    pub q10: f64,
    pub rml: f64,
    pub rmo: f64,
    pub rmr: f64,
    pub rms: f64,
    pub rfsetb: PiecewiseTable,
    // --- partitioning ---
    pub frtb: PiecewiseTable,
    pub fltb: PiecewiseTable,
    pub fstb: PiecewiseTable,
    pub fotb: PiecewiseTable,
    // --- death rates ---
    pub perdl: f64,
    pub rdrrtb: PiecewiseTable,
    pub rdrstb: PiecewiseTable,
    // --- water use and roots ---
    pub cfet: f64,
    pub depnr: f64,
    pub rdi: f64,
    pub rri: f64,
    pub rdmcr: f64,
    // --- harvest ---
    /// Commercial moisture content of the harvested organ (yields are reported at it).
    pub moisture: f64,
}

/// Winter wheat (vernalising, photoperiod-sensitive).
pub fn winter_wheat() -> CropParams {
    CropParams {
        id: "wheat",
        sow_doy: 283, // ~10 October
        sow_prev_year: true,
        max_duration: 330,
        tbasem: 0.0,
        teffmx: 30.0,
        tsumem: 60.0,
        idsl: 2,
        dlo: 16.0,
        dlc: 8.0,
        // anthesis in the second half of May in the Romanian plain (DOY 141-148 with this value, 1984-2025 weather)
        tsum1: 850.0,
        // southern-European grain fill (~35-40 days): harvest in early July in the Romanian plain
        tsum2: 850.0,
        dtsmtb: PiecewiseTable::new(&[0.0, 0.0, 25.0, 25.0, 45.0, 25.0]),
        vernsat: 70.0,
        vernbase: 14.0,
        verndvs: 0.3,
        vernrtb: PiecewiseTable::new(&[
            -8.0, 0.0, -4.0, 0.0, 3.0, 1.0, 10.0, 1.0, 17.0, 0.0, 20.0, 0.0,
        ]),
        tdwi: 210.0,
        laiem: 0.1365,
        rgrlai: 0.00817,
        slatb: PiecewiseTable::new(&[0.0, 0.00212, 0.5, 0.00212, 2.0, 0.00212]),
        spa: 0.0,
        ssatb: PiecewiseTable::new(&[0.0, 0.0, 2.0, 0.0]),
        span: 31.3,
        tbase: 0.0,
        kdiftb: PiecewiseTable::new(&[0.0, 0.6, 2.0, 0.6]),
        efftb: PiecewiseTable::new(&[0.0, 0.45, 40.0, 0.45]),
        amaxtb: PiecewiseTable::new(&[0.0, 35.83, 1.0, 35.83, 1.3, 35.83, 2.0, 4.48]),
        tmpftb: PiecewiseTable::new(&[0.0, 0.01, 10.0, 0.6, 15.0, 1.0, 25.0, 1.0, 35.0, 0.0]),
        tmnftb: PiecewiseTable::new(&[0.0, 0.0, 3.0, 1.0]),
        c4: false,
        cvl: 0.685,
        cvo: 0.709,
        cvr: 0.694,
        cvs: 0.662,
        q10: 2.0,
        rml: 0.03,
        rmo: 0.01,
        rmr: 0.015,
        rms: 0.015,
        rfsetb: PiecewiseTable::new(&[0.0, 1.0, 2.0, 1.0]),
        frtb: PiecewiseTable::new(&[
            0.0, 0.50, 0.10, 0.50, 0.20, 0.40, 0.35, 0.22, 0.40, 0.17, 0.50, 0.13, 0.70, 0.07,
            0.90, 0.03, 1.20, 0.0, 2.0, 0.0,
        ]),
        fltb: PiecewiseTable::new(&[
            0.0, 0.65, 0.10, 0.65, 0.25, 0.70, 0.50, 0.50, 0.646, 0.30, 0.95, 0.0, 2.0, 0.0,
        ]),
        fstb: PiecewiseTable::new(&[
            0.0, 0.35, 0.10, 0.35, 0.25, 0.30, 0.50, 0.50, 0.646, 0.70, 0.95, 1.0, 1.0, 0.0, 2.0,
            0.0,
        ]),
        fotb: PiecewiseTable::new(&[0.0, 0.0, 0.95, 0.0, 1.0, 1.0, 2.0, 1.0]),
        perdl: 0.03,
        rdrrtb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        rdrstb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        cfet: 1.0,
        depnr: 4.5,
        rdi: 10.0,
        rri: 1.2,
        rdmcr: 125.0,
        moisture: 0.14,
    }
}

/// Grain maize (C4, temperature-driven phenology).
pub fn grain_maize() -> CropParams {
    CropParams {
        id: "maize",
        sow_doy: 115, // ~25 April
        sow_prev_year: false,
        max_duration: 210,
        tbasem: 8.0,
        teffmx: 30.0,
        tsumem: 110.0,
        idsl: 0,
        dlo: 0.0,
        dlc: 0.0,
        tsum1: 850.0,
        tsum2: 850.0,
        dtsmtb: PiecewiseTable::new(&[0.0, 0.0, 6.0, 0.0, 30.0, 24.0, 45.0, 24.0]),
        vernsat: 0.0,
        vernbase: 0.0,
        verndvs: 0.0,
        vernrtb: PiecewiseTable::new(&[0.0, 0.0]),
        tdwi: 50.0,
        laiem: 0.04836,
        rgrlai: 0.0294,
        // 20 m2/kg: field maize peaks near LAI 5-6 with 2.5-3 t/ha of leaves
        slatb: PiecewiseTable::new(&[0.0, 0.0020, 0.78, 0.0020, 2.0, 0.0020]),
        spa: 0.0,
        ssatb: PiecewiseTable::new(&[0.0, 0.0, 2.0, 0.0]),
        span: 33.0,
        tbase: 10.0,
        kdiftb: PiecewiseTable::new(&[0.0, 0.6, 2.0, 0.6]),
        efftb: PiecewiseTable::new(&[0.0, 0.45, 40.0, 0.45]),
        amaxtb: PiecewiseTable::new(&[0.0, 70.0, 1.25, 70.0, 1.5, 63.0, 1.75, 49.0, 2.0, 21.0]),
        tmpftb: PiecewiseTable::new(&[
            0.0, 0.01, 9.0, 0.05, 16.0, 0.8, 18.0, 0.94, 20.0, 1.0, 30.0, 1.0, 36.0, 0.95, 42.0,
            0.56,
        ]),
        tmnftb: PiecewiseTable::new(&[5.0, 0.0, 8.0, 1.0]),
        c4: true,
        cvl: 0.68,
        cvo: 0.671,
        cvr: 0.69,
        cvs: 0.658,
        q10: 2.0,
        rml: 0.03,
        rmo: 0.01,
        rmr: 0.01,
        rms: 0.015,
        rfsetb: PiecewiseTable::new(&[0.0, 1.0, 1.5, 1.0, 1.75, 0.75, 2.0, 0.25]),
        frtb: PiecewiseTable::new(&[
            0.0, 0.40, 0.10, 0.37, 0.20, 0.34, 0.30, 0.31, 0.40, 0.27, 0.50, 0.23, 0.60, 0.19,
            0.70, 0.15, 0.80, 0.10, 0.90, 0.06, 1.00, 0.0, 2.0, 0.0,
        ]),
        fltb: PiecewiseTable::new(&[
            0.0, 0.62, 0.33, 0.62, 0.88, 0.15, 0.95, 0.15, 1.10, 0.10, 1.20, 0.0, 2.0, 0.0,
        ]),
        fstb: PiecewiseTable::new(&[
            0.0, 0.38, 0.33, 0.38, 0.88, 0.85, 0.95, 0.85, 1.10, 0.40, 1.20, 0.0, 2.0, 0.0,
        ]),
        fotb: PiecewiseTable::new(&[
            0.0, 0.0, 0.33, 0.0, 0.88, 0.0, 0.95, 0.0, 1.10, 0.50, 1.20, 1.0, 2.0, 1.0,
        ]),
        perdl: 0.03,
        rdrrtb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        rdrstb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        cfet: 1.0,
        depnr: 4.5,
        rdi: 10.0,
        rri: 2.2,
        rdmcr: 100.0,
        moisture: 0.155,
    }
}

/// Parameters for a canonical crop id (wheat, maize for now).
pub fn crop_params(id: &str) -> Option<CropParams> {
    match id {
        "wheat" => Some(winter_wheat()),
        "maize" => Some(grain_maize()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piecewise_table_interpolates_and_holds_the_ends() {
        let t = PiecewiseTable::new(&[0.0, 0.0, 10.0, 1.0, 20.0, 1.0]);
        assert_eq!(t.at(-5.0), 0.0);
        assert!((t.at(5.0) - 0.5).abs() < 1e-12);
        assert_eq!(t.at(15.0), 1.0);
        assert_eq!(t.at(99.0), 1.0);
    }

    #[test]
    fn partitioning_fractions_sum_to_one_above_ground() {
        for p in [winter_wheat(), grain_maize()] {
            for i in 0..=20 {
                let dvs = f64::from(i) * 0.1;
                let s = p.fltb.at(dvs) + p.fstb.at(dvs) + p.fotb.at(dvs);
                assert!((s - 1.0).abs() < 0.02, "{} DVS {dvs}: {s}", p.id);
            }
        }
    }
}
