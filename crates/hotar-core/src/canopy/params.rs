//! Crop parameters of Hotar Canopy and the piecewise-linear interpolation tables they use.
//!
//! Physiological parameter structure follows standard mechanistic crop-growth ecophysiology (Goudriaan & van Laar
//! 1994; Spitters 1986; Boons-Prins et al. 1993; Habekotté 1997; Porter & Gawith 1999; Sánchez et al. 2014).
//! Initial values sit within published European field-crop ranges and are evaluated out-of-sample against county
//! yield statistics by `hotar-bench`.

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
    /// Default sowing day of year; `sow_prev_year` = sown in the autumn of the previous calendar year (winter crops).
    pub sow_doy: usize,
    pub sow_min_doy: usize,
    pub sow_max_doy: usize,
    /// 5-day mean temperature threshold (°C) for dynamic spring sowing.
    pub sow_temp: f64,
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
    // --- reproductive heat & waterlogging stress ---
    /// Daily Tmax threshold (°C) for floret sterility / grain-set loss during DVS 0.85..1.30.
    pub t_heat_flower: f64,
    /// Fractional grain-sink loss per °C-day above `t_heat_flower`.
    pub heat_flower_rate: f64,
    /// Daily Tmax threshold (°C) for accelerated leaf senescence during grain fill (DVS >= 1.0).
    pub t_heat_senesc: f64,
    /// Maximum transpiration/assimilation reduction (0..1) under sustained root-zone waterlogging.
    pub anoxia_sens: f64,
    // --- harvest ---
    /// Commercial moisture content of the harvested organ (yields are reported at it).
    pub moisture: f64,
}

/// Winter wheat (vernalising, photoperiod-sensitive).
pub fn winter_wheat() -> CropParams {
    CropParams {
        id: "wheat",
        sow_doy: 283,
        sow_min_doy: 265,
        sow_max_doy: 300,
        sow_temp: 12.0,
        sow_prev_year: true,
        max_duration: 330,
        tbasem: 0.0,
        teffmx: 30.0,
        tsumem: 60.0,
        idsl: 2,
        dlo: 16.0,
        dlc: 8.0,
        tsum1: 850.0,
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
        t_heat_flower: 31.0,
        heat_flower_rate: 0.022,
        t_heat_senesc: 31.0,
        anoxia_sens: 0.50,
        moisture: 0.14,
    }
}

/// Grain maize (C4, temperature-driven phenology).
pub fn grain_maize() -> CropParams {
    CropParams {
        id: "maize",
        sow_doy: 115,
        sow_min_doy: 110,
        sow_max_doy: 145,
        sow_temp: 12.5,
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
        t_heat_flower: 34.5,
        heat_flower_rate: 0.008,
        t_heat_senesc: 36.0,
        anoxia_sens: 0.65,
        moisture: 0.155,
    }
}

/// Winter barley (earlier heading & harvest than winter wheat, dominant in Eastern/Central Europe).
pub fn winter_barley() -> CropParams {
    let mut p = winter_wheat();
    p.id = "barley";
    p.sow_doy = 276;
    p.sow_min_doy = 260;
    p.sow_max_doy = 292;
    p.tsum1 = 720.0;
    p.tsum2 = 740.0;
    p.vernsat = 50.0;
    p.vernbase = 10.0;
    p.span = 29.0;
    p.rdmcr = 110.0;
    p.depnr = 4.5;
    p.t_heat_flower = 31.0;
    p.heat_flower_rate = 0.025;
    p.t_heat_senesc = 31.0;
    p.anoxia_sens = 0.65;
    p
}

/// Sunflower (C3 deep-rooted oilseed, high oil assimilate cost).
pub fn sunflower() -> CropParams {
    CropParams {
        id: "sunflower",
        sow_doy: 102,
        sow_min_doy: 88,
        sow_max_doy: 130,
        sow_temp: 9.0,
        sow_prev_year: false,
        max_duration: 195,
        tbasem: 4.0,
        teffmx: 30.0,
        tsumem: 100.0,
        idsl: 0,
        dlo: 0.0,
        dlc: 0.0,
        tsum1: 950.0,
        tsum2: 850.0,
        dtsmtb: PiecewiseTable::new(&[0.0, 0.0, 4.0, 0.0, 30.0, 26.0, 45.0, 26.0]),
        vernsat: 0.0,
        vernbase: 0.0,
        verndvs: 0.0,
        vernrtb: PiecewiseTable::new(&[0.0, 0.0]),
        tdwi: 60.0,
        laiem: 0.05,
        rgrlai: 0.022,
        slatb: PiecewiseTable::new(&[0.0, 0.0022, 1.0, 0.0018, 2.0, 0.0015]),
        spa: 0.0,
        ssatb: PiecewiseTable::new(&[0.0, 0.0, 2.0, 0.0]),
        span: 32.0,
        tbase: 4.0,
        kdiftb: PiecewiseTable::new(&[0.0, 0.75, 2.0, 0.75]),
        efftb: PiecewiseTable::new(&[0.0, 0.45, 40.0, 0.45]),
        amaxtb: PiecewiseTable::new(&[0.0, 45.0, 1.0, 45.0, 1.35, 38.0, 2.0, 8.0]),
        tmpftb: PiecewiseTable::new(&[0.0, 0.01, 10.0, 0.55, 18.0, 1.0, 30.0, 1.0, 40.0, 0.2]),
        tmnftb: PiecewiseTable::new(&[2.0, 0.0, 6.0, 1.0]),
        c4: false,
        cvl: 0.69,
        cvo: 0.48,
        cvr: 0.69,
        cvs: 0.69,
        q10: 2.0,
        rml: 0.03,
        rmo: 0.023,
        rmr: 0.015,
        rms: 0.015,
        rfsetb: PiecewiseTable::new(&[0.0, 1.0, 1.5, 1.0, 2.0, 0.5]),
        frtb: PiecewiseTable::new(&[
            0.0, 0.45, 0.25, 0.35, 0.50, 0.20, 0.80, 0.08, 1.0, 0.0, 2.0, 0.0,
        ]),
        fltb: PiecewiseTable::new(&[
            0.0, 0.65, 0.40, 0.50, 0.75, 0.25, 0.85, 0.15, 1.0, 0.05, 1.15, 0.0, 2.0, 0.0,
        ]),
        fstb: PiecewiseTable::new(&[
            0.0, 0.35, 0.40, 0.50, 0.75, 0.75, 0.85, 0.85, 1.0, 0.45, 1.15, 0.0, 2.0, 0.0,
        ]),
        fotb: PiecewiseTable::new(&[
            0.0, 0.0, 0.40, 0.0, 0.75, 0.0, 0.85, 0.0, 1.0, 0.50, 1.15, 1.0, 2.0, 1.0,
        ]),
        perdl: 0.03,
        rdrrtb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        rdrstb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        cfet: 1.05,
        depnr: 4.5,
        rdi: 12.0,
        rri: 2.0,
        rdmcr: 150.0,
        t_heat_flower: 34.0,
        heat_flower_rate: 0.020,
        t_heat_senesc: 35.0,
        anoxia_sens: 0.60,
        moisture: 0.09,
    }
}

/// Soybean (C3 oilseed legume, high protein/oil conversion cost).
pub fn soybean() -> CropParams {
    CropParams {
        id: "soybean",
        sow_doy: 125,
        sow_min_doy: 112,
        sow_max_doy: 155,
        sow_temp: 12.5,
        sow_prev_year: false,
        max_duration: 185,
        tbasem: 8.0,
        teffmx: 30.0,
        tsumem: 90.0,
        idsl: 0,
        dlo: 0.0,
        dlc: 0.0,
        tsum1: 700.0,
        tsum2: 800.0,
        dtsmtb: PiecewiseTable::new(&[0.0, 0.0, 8.0, 0.0, 30.0, 22.0, 45.0, 22.0]),
        vernsat: 0.0,
        vernbase: 0.0,
        verndvs: 0.0,
        vernrtb: PiecewiseTable::new(&[0.0, 0.0]),
        tdwi: 70.0,
        laiem: 0.06,
        rgrlai: 0.020,
        slatb: PiecewiseTable::new(&[0.0, 0.0026, 0.8, 0.0022, 2.0, 0.0018]),
        spa: 0.0,
        ssatb: PiecewiseTable::new(&[0.0, 0.0, 2.0, 0.0]),
        span: 30.0,
        tbase: 7.0,
        kdiftb: PiecewiseTable::new(&[0.0, 0.72, 2.0, 0.72]),
        efftb: PiecewiseTable::new(&[0.0, 0.45, 40.0, 0.45]),
        amaxtb: PiecewiseTable::new(&[0.0, 34.0, 1.1, 34.0, 1.5, 26.0, 2.0, 6.0]),
        tmpftb: PiecewiseTable::new(&[0.0, 0.01, 10.0, 0.45, 20.0, 1.0, 30.0, 1.0, 40.0, 0.2]),
        tmnftb: PiecewiseTable::new(&[4.0, 0.0, 8.0, 1.0]),
        c4: false,
        cvl: 0.68,
        cvo: 0.50,
        cvr: 0.69,
        cvs: 0.68,
        q10: 2.0,
        rml: 0.03,
        rmo: 0.020,
        rmr: 0.015,
        rms: 0.015,
        rfsetb: PiecewiseTable::new(&[0.0, 1.0, 1.5, 1.0, 2.0, 0.5]),
        frtb: PiecewiseTable::new(&[
            0.0, 0.42, 0.30, 0.30, 0.60, 0.16, 0.90, 0.05, 1.1, 0.0, 2.0, 0.0,
        ]),
        fltb: PiecewiseTable::new(&[
            0.0, 0.68, 0.45, 0.55, 0.70, 0.40, 0.85, 0.25, 1.15, 0.0, 1.35, 0.0, 2.0, 0.0,
        ]),
        fstb: PiecewiseTable::new(&[
            0.0, 0.32, 0.45, 0.45, 0.70, 0.60, 0.85, 0.55, 1.15, 0.15, 1.35, 0.0, 2.0, 0.0,
        ]),
        fotb: PiecewiseTable::new(&[
            0.0, 0.0, 0.45, 0.0, 0.70, 0.0, 0.85, 0.20, 1.15, 0.85, 1.35, 1.0, 2.0, 1.0,
        ]),
        perdl: 0.03,
        rdrrtb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        rdrstb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        cfet: 1.0,
        depnr: 3.8,
        rdi: 10.0,
        rri: 1.6,
        rdmcr: 115.0,
        t_heat_flower: 34.0,
        heat_flower_rate: 0.022,
        t_heat_senesc: 35.0,
        anoxia_sens: 0.55,
        moisture: 0.13,
    }
}

/// Grain sorghum (C4 deep-rooted drought- and heat-hardy cereal).
pub fn grain_sorghum() -> CropParams {
    let mut p = grain_maize();
    p.id = "sorghum";
    p.sow_doy = 132;
    p.sow_min_doy = 118;
    p.sow_max_doy = 165;
    p.sow_temp = 14.5;
    p.tbasem = 10.0;
    p.teffmx = 34.0;
    p.tsumem = 90.0;
    p.tsum1 = 760.0;
    p.tsum2 = 720.0;
    p.dtsmtb = PiecewiseTable::new(&[0.0, 0.0, 8.0, 0.0, 34.0, 26.0, 45.0, 26.0]);
    p.amaxtb = PiecewiseTable::new(&[0.0, 62.0, 1.25, 62.0, 1.6, 50.0, 2.0, 18.0]);
    p.tmpftb = PiecewiseTable::new(&[
        0.0, 0.01, 10.0, 0.05, 18.0, 0.85, 24.0, 1.0, 34.0, 1.0, 42.0, 0.70,
    ]);
    p.cfet = 0.92;
    p.depnr = 5.0;
    p.rdmcr = 150.0;
    p.rri = 2.2;
    p.t_heat_flower = 36.5;
    p.heat_flower_rate = 0.014;
    p.t_heat_senesc = 38.0;
    p.anoxia_sens = 0.45;
    p.moisture = 0.14;
    p
}

/// Field pea (C3 cool-season early-spring legume).
pub fn field_pea() -> CropParams {
    CropParams {
        id: "pea",
        sow_doy: 78,
        sow_min_doy: 65,
        sow_max_doy: 105,
        sow_temp: 5.5,
        sow_prev_year: false,
        max_duration: 155,
        tbasem: 2.0,
        teffmx: 26.0,
        tsumem: 110.0,
        idsl: 0,
        dlo: 0.0,
        dlc: 0.0,
        tsum1: 680.0,
        tsum2: 580.0,
        dtsmtb: PiecewiseTable::new(&[0.0, 0.0, 3.0, 0.0, 26.0, 23.0, 40.0, 23.0]),
        vernsat: 0.0,
        vernbase: 0.0,
        verndvs: 0.0,
        vernrtb: PiecewiseTable::new(&[0.0, 0.0]),
        tdwi: 120.0,
        laiem: 0.08,
        rgrlai: 0.014,
        slatb: PiecewiseTable::new(&[0.0, 0.0025, 1.0, 0.0022, 2.0, 0.0019]),
        spa: 0.0,
        ssatb: PiecewiseTable::new(&[0.0, 0.0, 2.0, 0.0]),
        span: 26.0,
        tbase: 2.0,
        kdiftb: PiecewiseTable::new(&[0.0, 0.70, 2.0, 0.70]),
        efftb: PiecewiseTable::new(&[0.0, 0.45, 40.0, 0.45]),
        amaxtb: PiecewiseTable::new(&[0.0, 32.0, 1.0, 32.0, 1.4, 24.0, 2.0, 6.0]),
        tmpftb: PiecewiseTable::new(&[0.0, 0.01, 8.0, 0.55, 15.0, 1.0, 24.0, 1.0, 34.0, 0.05]),
        tmnftb: PiecewiseTable::new(&[0.0, 0.0, 3.0, 1.0]),
        c4: false,
        cvl: 0.68,
        cvo: 0.64,
        cvr: 0.69,
        cvs: 0.68,
        q10: 2.0,
        rml: 0.03,
        rmo: 0.016,
        rmr: 0.015,
        rms: 0.015,
        rfsetb: PiecewiseTable::new(&[0.0, 1.0, 1.5, 1.0, 2.0, 0.5]),
        frtb: PiecewiseTable::new(&[
            0.0, 0.40, 0.30, 0.28, 0.60, 0.14, 0.90, 0.04, 1.05, 0.0, 2.0, 0.0,
        ]),
        fltb: PiecewiseTable::new(&[
            0.0, 0.68, 0.45, 0.55, 0.70, 0.38, 0.85, 0.20, 1.05, 0.0, 1.25, 0.0, 2.0, 0.0,
        ]),
        fstb: PiecewiseTable::new(&[
            0.0, 0.32, 0.45, 0.45, 0.70, 0.62, 0.85, 0.55, 1.05, 0.15, 1.25, 0.0, 2.0, 0.0,
        ]),
        fotb: PiecewiseTable::new(&[
            0.0, 0.0, 0.45, 0.0, 0.70, 0.0, 0.85, 0.25, 1.05, 0.85, 1.25, 1.0, 2.0, 1.0,
        ]),
        perdl: 0.035,
        rdrrtb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        rdrstb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        cfet: 1.0,
        depnr: 3.8,
        rdi: 10.0,
        rri: 1.4,
        rdmcr: 100.0,
        t_heat_flower: 29.5,
        heat_flower_rate: 0.015,
        t_heat_senesc: 31.0,
        anoxia_sens: 0.65,
        moisture: 0.14,
    }
}

/// Proso millet (C4 short-season dryland cereal).
pub fn proso_millet() -> CropParams {
    let mut p = grain_sorghum();
    p.id = "millet";
    p.sow_doy = 145;
    p.sow_min_doy = 135;
    p.sow_max_doy = 175;
    p.sow_temp = 15.0;
    p.max_duration = 145;
    p.tsumem = 70.0;
    p.tsum1 = 550.0;
    p.tsum2 = 480.0;
    p.amaxtb = PiecewiseTable::new(&[0.0, 52.0, 1.25, 52.0, 2.0, 16.0]);
    p.span = 28.0;
    p.cfet = 0.88;
    p.rdmcr = 105.0;
    p.rri = 1.8;
    p.t_heat_flower = 37.0;
    p.heat_flower_rate = 0.012;
    p.t_heat_senesc = 39.0;
    p.moisture = 0.13;
    p
}

/// Winter oilseed rape / rapeseed (C3 vernalising brassica, deep taproot, green-pod photosynthesis; Habekotté 1997).
pub fn winter_rapeseed() -> CropParams {
    CropParams {
        id: "rapeseed",
        sow_doy: 248,
        sow_min_doy: 235,
        sow_max_doy: 270,
        sow_temp: 14.0,
        sow_prev_year: true,
        max_duration: 335,
        tbasem: 2.0,
        teffmx: 28.0,
        tsumem: 90.0,
        idsl: 2,
        dlo: 15.5,
        dlc: 8.5,
        tsum1: 760.0,
        tsum2: 760.0,
        dtsmtb: PiecewiseTable::new(&[0.0, 0.0, 2.0, 0.0, 26.0, 24.0, 42.0, 24.0]),
        vernsat: 55.0,
        vernbase: 10.0,
        verndvs: 0.3,
        vernrtb: PiecewiseTable::new(&[
            -6.0, 0.0, -2.0, 0.0, 2.0, 1.0, 10.0, 1.0, 16.0, 0.0, 20.0, 0.0,
        ]),
        tdwi: 40.0,
        laiem: 0.05,
        rgrlai: 0.011,
        slatb: PiecewiseTable::new(&[0.0, 0.0022, 0.8, 0.0019, 2.0, 0.0016]),
        spa: 0.00045, // green siliques contribute to post-flowering photosynthesis
        ssatb: PiecewiseTable::new(&[0.0, 0.0, 0.9, 0.0003, 2.0, 0.0002]),
        span: 28.0,
        tbase: 2.0,
        kdiftb: PiecewiseTable::new(&[0.0, 0.72, 2.0, 0.72]),
        efftb: PiecewiseTable::new(&[0.0, 0.45, 40.0, 0.45]),
        amaxtb: PiecewiseTable::new(&[0.0, 40.0, 1.0, 40.0, 1.4, 32.0, 2.0, 8.0]),
        tmpftb: PiecewiseTable::new(&[0.0, 0.01, 8.0, 0.55, 15.0, 1.0, 24.0, 1.0, 34.0, 0.05]),
        tmnftb: PiecewiseTable::new(&[0.0, 0.0, 3.0, 1.0]),
        c4: false,
        cvl: 0.69,
        cvo: 0.47, // high oil + protein seed (~43% oil)
        cvr: 0.69,
        cvs: 0.68,
        q10: 2.0,
        rml: 0.03,
        rmo: 0.023,
        rmr: 0.015,
        rms: 0.015,
        rfsetb: PiecewiseTable::new(&[0.0, 1.0, 1.6, 1.0, 2.0, 0.6]),
        frtb: PiecewiseTable::new(&[
            0.0, 0.45, 0.25, 0.35, 0.50, 0.20, 0.85, 0.05, 1.1, 0.0, 2.0, 0.0,
        ]),
        fltb: PiecewiseTable::new(&[
            0.0, 0.70, 0.35, 0.60, 0.70, 0.28, 0.85, 0.14, 1.0, 0.0, 1.25, 0.0, 2.0, 0.0,
        ]),
        fstb: PiecewiseTable::new(&[
            0.0, 0.30, 0.35, 0.40, 0.70, 0.72, 0.85, 0.86, 1.0, 0.50, 1.25, 0.0, 2.0, 0.0,
        ]),
        fotb: PiecewiseTable::new(&[
            0.0, 0.0, 0.35, 0.0, 0.70, 0.0, 0.85, 0.0, 1.0, 0.50, 1.25, 1.0, 2.0, 1.0,
        ]),
        perdl: 0.032,
        rdrrtb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        rdrstb: PiecewiseTable::new(&[0.0, 0.0, 1.5, 0.0, 1.5001, 0.02, 2.0, 0.02]),
        cfet: 1.05,
        depnr: 3.8,
        rdi: 12.0,
        rri: 1.4,
        rdmcr: 140.0,
        t_heat_flower: 29.5,
        heat_flower_rate: 0.030,
        t_heat_senesc: 30.5,
        anoxia_sens: 0.70,
        moisture: 0.09,
    }
}

/// Parameters for a canonical arable crop id (all 9 crops).
pub fn crop_params(id: &str) -> Option<CropParams> {
    match id {
        "wheat" => Some(winter_wheat()),
        "maize" => Some(grain_maize()),
        "barley" => Some(winter_barley()),
        "sunflower" => Some(sunflower()),
        "soybean" => Some(soybean()),
        "sorghum" => Some(grain_sorghum()),
        "pea" => Some(field_pea()),
        "millet" => Some(proso_millet()),
        "rapeseed" => Some(winter_rapeseed()),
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
        for p in [
            winter_wheat(),
            grain_maize(),
            winter_barley(),
            sunflower(),
            soybean(),
            grain_sorghum(),
            field_pea(),
            proso_millet(),
            winter_rapeseed(),
        ] {
            for i in 0..=20 {
                let dvs = f64::from(i) * 0.1;
                let s = p.fltb.at(dvs) + p.fstb.at(dvs) + p.fotb.at(dvs);
                assert!((s - 1.0).abs() < 0.02, "{} DVS {dvs}: {s}", p.id);
            }
        }
    }
}
