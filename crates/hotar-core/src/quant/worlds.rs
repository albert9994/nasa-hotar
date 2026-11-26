//! Stochastic worlds: one path = climate model, bootstrapped weather years, prices and input costs per year.

use super::*;

// ---- stochastic worlds ----

#[derive(Clone)]
pub(super) struct WorldYear {
    pub(super) hist_idx: usize,
    /// Index of the path's CMIP6 model in `Scenario::models` (`u16::MAX` for the ensemble-spread fallback).
    pub(super) model: u16,
    /// Total ΔT / ΔP of the year (user shift + CMIP6 path), annual means.
    pub(super) d_t: f64,
    pub(super) d_p: f64,
    /// Index into `Scenario::shapes` (monthly shape) or `usize::MAX` for a uniform shift.
    pub(super) shape: usize,
    pub(super) co2: f64,
    /// Price of every crop in `CROP_IDS` order, nominal $/t.
    pub(super) prices: [f64; N_CROPS],
    /// Expected price at planting (conditional mean given last year), nominal $/t: the insurance projected price.
    pub(super) proj_prices: [f64; N_CROPS],
    pub(super) cost_mult: f64,
    /// Deflator to today's dollars (1 when `real` is off).
    pub(super) deflator: f64,
}

/// Everything the world generator needs, resolved once per `quant_simulate` call.
pub(super) struct Scenario {
    pub(super) ssp: &'static str,
    pub(super) models: Vec<ModelTrajectory>,
    /// Normalised sampling weights of `models`.
    pub(super) model_weight: Vec<f64>,
    /// Ensemble series (fallback trajectory and the trend contained in the historical record).
    pub(super) series: Vec<ScenarioPoint>,
    /// Monthly shapes: the pack's (if any), then one per model that has its own.
    pub(super) shapes: Vec<MonthlyShift>,
    pub(super) model_shape: Vec<usize>,
    pub(super) ens_shape: usize,
    /// (dT p10, p50, p90, dP p10, p50, p90) of the 2050 horizon.
    pub(super) spread: (f64, f64, f64, f64, f64, f64),
    pub(super) hist: HistClimate,
    /// Calendar year of every historical record index.
    pub(super) hist_years: Vec<i32>,
}

pub(super) fn resolve_scenario(
    farm: &PreparedFarm,
    opts: &SimOptions,
    cfg: &QuantConfig,
) -> Scenario {
    let series = farm.scenario_series(cfg.ssp.as_str());
    let models = farm.scenario_models(cfg.ssp.as_str());
    let mut shapes = Vec::new();
    let pack_shape = farm
        .scenario_monthly(cfg.ssp.as_str())
        .or_else(|| opts.monthly.clone());
    let ens_shape = pack_shape.map_or(usize::MAX, |s| {
        shapes.push(s);
        shapes.len() - 1
    });
    let model_shape: Vec<usize> = models
        .iter()
        .map(|m| match &m.monthly {
            Some(s) => {
                shapes.push(s.clone());
                shapes.len() - 1
            }
            None => ens_shape,
        })
        .collect();
    let raw_w: Vec<f64> = models
        .iter()
        .map(|m| {
            if cfg.gcm_weighting == GcmWeighting::Equal {
                1.0
            } else {
                tcr_weight(&m.name)
            }
        })
        .collect();
    let tot = raw_w.iter().sum::<f64>().max(1e-12);
    let model_weight: Vec<f64> = raw_w.iter().map(|w| w / tot).collect();
    let ens50 = local_delta(&series, cfg.ssp.as_str(), 2050);
    let sp = farm.scenario_spread_2050(cfg.ssp.as_str());
    let (t10, t90, p10, p90) = sp.unwrap_or((ens50.0 - 0.6, ens50.0 + 0.7, -0.05, 0.05));
    Scenario {
        ssp: cfg.ssp.as_str(),
        models,
        model_weight,
        series,
        shapes,
        model_shape,
        ens_shape,
        spread: (t10, ens50.0, t90, p10, ens50.1, p90),
        hist: hist_climate(farm),
        hist_years: farm.record_years.clone(),
    }
}

pub(super) struct PriceParams {
    pub(super) mean: [f64; N_CROPS],
    /// exp(-kappa)
    pub(super) phi: [f64; N_CROPS],
    /// Innovation scale of the exact OU discretisation: sigma * sqrt((1 - e^{-2k}) / 2k).
    pub(super) innov: [f64; N_CROPS],
    /// Stationary standard deviation sigma / sqrt(2k).
    pub(super) stat_sd: [f64; N_CROPS],
    pub(super) rho_y: [f64; N_CROPS],
    /// E[exp(innov · shock)] of the one-year price shock (fat-tailed), for the conditional expected price.
    pub(super) shock_mgf: [f64; N_CROPS],
}

pub(super) fn price_params(
    farm: &PreparedFarm,
    opts: &SimOptions,
    model: &QuantModel,
    nu: f64,
) -> PriceParams {
    let mut p = price_params_at(farm, opts, model, None);
    p.shock_mgf = shock_mgf(&p, nu);
    p
}

/// The price parameters of the point estimates (`draw = None`) or of bootstrap replicate `draw` of every crop that
/// carries replicates (the others keep their point estimates). `shock_mgf` is left at 1 (see [`draw_price_params`]).
pub(super) fn price_params_at(
    farm: &PreparedFarm,
    opts: &SimOptions,
    model: &QuantModel,
    draw: Option<usize>,
) -> PriceParams {
    let mut p = PriceParams {
        mean: [0.0; N_CROPS],
        phi: [0.0; N_CROPS],
        innov: [0.0; N_CROPS],
        stat_sd: [0.0; N_CROPS],
        rho_y: [-0.3; N_CROPS],
        shock_mgf: [1.0; N_CROPS],
    };
    for (i, id) in CROP_IDS.iter().enumerate() {
        let Ok(c) = season_crop(id) else { continue };
        let q = model.crops.get(*id);
        p.mean[i] = opts
            .prices
            .get(*id)
            .or_else(|| farm.meta.prices.get(*id))
            .copied()
            .or_else(|| q.map(|q| q.price_mean))
            .unwrap_or(c.default_price_usd_t);
        let (kappa, sigma) = match q {
            Some(q) => {
                p.rho_y[i] = q.yield_corr.clamp(-0.85, 0.85);
                let (rev, vol) = match (draw, q.draws.as_ref()) {
                    (Some(b), Some(d)) if !d.is_empty() => {
                        let k = b % d.len();
                        (d.reversion[k], d.vol[k])
                    }
                    _ => (q.reversion, q.vol),
                };
                (rev.clamp(0.05, 3.0), vol.clamp(0.05, 0.65))
            }
            None => (0.5, 0.25),
        };
        p.phi[i] = (-kappa).exp();
        p.innov[i] = sigma * ((1.0 - (-2.0 * kappa).exp()) / (2.0 * kappa)).sqrt();
        p.stat_sd[i] = sigma / (2.0 * kappa).sqrt();
    }
    p
}

/// The fixed-seed shock sample behind [`shock_mgf`]: `(z, t)` = clamped standard normal yield shock and unit-variance
/// Student-t(nu) marginal; the same draws for every call.
fn shock_sample(nu: f64) -> Vec<(f64, f64)> {
    const N: usize = 20_000;
    let mut rng = ChaCha8Rng::seed_from_u64(0x005E_ED0F_F1CE);
    (0..N)
        .map(|_| {
            let z = std_normal(&mut rng).clamp(-3.0, 3.0);
            let e = std_normal(&mut rng);
            let w = 2.0 * gamma(&mut rng, nu / 2.0) / nu;
            (z, e * ((nu - 2.0) / nu).sqrt() / w.sqrt())
        })
        .collect()
}

/// E[exp(min(innov · (ρ z + sqrt(1-ρ²) t), 3))] over a shock sample.
fn mgf_over(sample: &[(f64, f64)], rho: f64, innov: f64) -> f64 {
    let c = (1.0 - rho * rho).sqrt();
    let mut acc = 0.0_f64;
    for &(z, t) in sample {
        acc += (innov * (rho * z + c * t)).min(3.0).exp();
    }
    acc / sample.len() as f64
}

/// E[exp(innov_i · (ρ_i z + sqrt(1-ρ_i²) t_i))] by a fixed-seed Monte Carlo of the engine's own shocks (z = clamped
/// standard normal yield shock, t = unit-variance Student-t(ν) marginal; the same draws for every call).
pub(super) fn shock_mgf(p: &PriceParams, nu: f64) -> [f64; N_CROPS] {
    let sample = shock_sample(nu);
    std::array::from_fn(|i| mgf_over(&sample, p.rho_y[i], p.innov[i]))
}

/// The price parameters of every bootstrap replicate `0..n` of `model` (see [`ParamDraws`]). The shock MGF of a
/// replicate follows from its innovation scale: it is evaluated on a 9-point grid per crop over the replicates' range
/// (one pass over the shock sample per grid point, not per replicate) and interpolated linearly in log space.
pub(super) fn draw_price_params(
    farm: &PreparedFarm,
    opts: &SimOptions,
    model: &QuantModel,
    nu: f64,
    n: usize,
) -> Vec<PriceParams> {
    const GRID: usize = 9;
    let mut draws: Vec<PriceParams> = (0..n)
        .map(|b| price_params_at(farm, opts, model, Some(b)))
        .collect();
    let sample = shock_sample(nu);
    for i in 0..N_CROPS {
        let (lo, hi) = draws.iter().fold((f64::MAX, 0.0_f64), |(l, h), d| {
            (l.min(d.innov[i]), h.max(d.innov[i]))
        });
        let rho = draws[0].rho_y[i];
        let step = (hi - lo) / (GRID - 1) as f64;
        let grid: Vec<f64> = (0..GRID)
            .map(|g| mgf_over(&sample, rho, lo + g as f64 * step).ln())
            .collect();
        for d in &mut draws {
            let x = if step > 0.0 {
                ((d.innov[i] - lo) / step).clamp(0.0, (GRID - 1) as f64)
            } else {
                0.0
            };
            let g = (x.floor() as usize).min(GRID - 2);
            let t = x - g as f64;
            d.shock_mgf[i] = (grid[g] + t * (grid[g + 1] - grid[g])).exp();
        }
    }
    draws
}

pub(super) struct WorldCtx<'a> {
    pub(super) cfg: &'a QuantConfig,
    pub(super) opts: &'a SimOptions,
    pub(super) model: &'a QuantModel,
    pub(super) years: &'a [i32],
    pub(super) sc: &'a Scenario,
    pub(super) pp: PriceParams,
    /// Price parameters of the bootstrap replicates (empty = point estimates only).
    pub(super) pp_draws: Vec<PriceParams>,
    pub(super) chol: Mat,
    pub(super) pca: Mat,
    pub(super) n_hist: usize,
    pub(super) nu: f64,
}

/// The Sobol' dimension map of one path: the single source of truth of which low-discrepancy coordinate drives which
/// random input. Low dimensions hold the highest-variance ANOVA components, so the table is a priority list:
///
/// | offset | input |
/// |---|---|
/// | 0 | `g_pc0` mode 0 (horizon-average global commodity price supercycle) |
/// | 1 | weather block 0 start |
/// | 2 | initial Year-0 global commodity factor `sh0[PC0]` |
/// | 3 | compound-Poisson fertilizer jump count `Binomial(n_years, jp)` |
/// | 4 | `g_cost` mode 0 (horizon-average input cost level) |
/// | 5 | `g_pc1` mode 0 (horizon-average #2 crop spread factor) |
/// | 6 | `g_rad` mode 0 (horizon-average Student-t tail scale) |
/// | 7 | `g_pc0` mode 1 (linear price trend) |
/// | 8..=21 | weather block starts 1..=14 (full 25-year path coverage, ~100 % net occupancy) |
/// | 22, 23 | `sh0` radial tail `W_0` and `sh0[PC1]` |
/// | 24, 25 | first two fertilizer jump sizes `Exp(js)` |
/// | 26..=29 | higher Legendre modes (`g_pc0[2]`, `g_pc1[1]`, `g_rad[1]`, `g_cost[1]`) |
/// | 30 | `g_pc2` mode 0 (#3 crop spread factor) |
/// | 31 | weather block start 15 |
///
/// `base` is 2 when the fallback climate spread consumed Sobol' dimensions 0 and 1 (a pack without `perModel`), else 0.
/// Table offsets whose dimension would be `>= rqmc::MAX_DIMS` (30 and 31 in the fallback layout) have no coordinate:
/// [`SobolMap::dim`] returns `None` and the input is drawn from the path's PRNG, by design and listed in
/// [`SobolMap::prng_offsets`] (they used to be requested as dimensions 32 and 33 and dropped silently).
#[derive(Clone, Copy)]
pub(super) struct SobolMap {
    pub(super) base: usize,
}

impl SobolMap {
    pub(super) const PC0_LEVEL: usize = 0;
    pub(super) const WEATHER_BLOCK_0: usize = 1;
    pub(super) const SH0_PC0: usize = 2;
    pub(super) const JUMP_COUNT: usize = 3;
    pub(super) const COST_LEVEL: usize = 4;
    pub(super) const PC1_LEVEL: usize = 5;
    pub(super) const RAD_LEVEL: usize = 6;
    pub(super) const PC0_TREND: usize = 7;
    /// Weather blocks 1..=14 occupy offsets `WEATHER_BLOCKS_1_14 .. +14`.
    pub(super) const WEATHER_BLOCKS_1_14: usize = 8;
    pub(super) const SH0_RAD: usize = 22;
    pub(super) const SH0_PC1: usize = 23;
    /// First two jump sizes: `JUMP_SIZE_0 + j`.
    pub(super) const JUMP_SIZE_0: usize = 24;
    pub(super) const PC0_CURV: usize = 26;
    pub(super) const PC1_TREND: usize = 27;
    pub(super) const RAD_TREND: usize = 28;
    pub(super) const COST_TREND: usize = 29;
    pub(super) const PC2_LEVEL: usize = 30;
    pub(super) const WEATHER_BLOCK_15: usize = 31;
    /// Number of table offsets.
    pub(super) const SIZE: usize = 32;

    pub(super) fn new(fallback_climate: bool) -> Self {
        let map = Self {
            base: if fallback_climate { 2 } else { 0 },
        };
        debug_assert!(
            {
                let mut d = map.all_dims();
                let n = d.len();
                d.sort_unstable();
                d.dedup();
                d.len() == n && d.iter().all(|&x| x < rqmc::MAX_DIMS)
            },
            "Sobol' dimension map exceeds MAX_DIMS or reuses a dimension"
        );
        map
    }

    /// The Sobol' dimension of table offset `off`, `None` when it does not fit the generator's `MAX_DIMS`.
    pub(super) fn dim(&self, off: usize) -> Option<usize> {
        debug_assert!(off < Self::SIZE, "offset {off} is not in the Sobol' table");
        let d = self.base + off;
        (d < rqmc::MAX_DIMS).then_some(d)
    }

    /// The scrambled uniform of table offset `off` (`None` = draw from the PRNG instead).
    pub(super) fn u01(&self, q: &rqmc::RqmcPoint, off: usize) -> Option<f64> {
        q.dim_u01(self.dim(off)?)
    }

    /// Standard normals of the given offsets (those without a dimension are skipped).
    pub(super) fn normals(&self, q: &rqmc::RqmcPoint, offs: &[usize]) -> Vec<f64> {
        offs.iter()
            .filter_map(|&o| self.u01(q, o).map(crate::climate::inv_norm))
            .collect()
    }

    /// Dimensions of the weather block starts, in block order.
    pub(super) fn weather_dims(&self) -> Vec<usize> {
        std::iter::once(Self::WEATHER_BLOCK_0)
            .chain(Self::WEATHER_BLOCKS_1_14..Self::WEATHER_BLOCKS_1_14 + 14)
            .chain(std::iter::once(Self::WEATHER_BLOCK_15))
            .filter_map(|o| self.dim(o))
            .collect()
    }

    #[cfg(test)]
    /// Table offsets that have no Sobol' dimension in this layout and use the PRNG.
    pub(super) fn prng_offsets(&self) -> Vec<usize> {
        (0..Self::SIZE).filter(|&o| self.dim(o).is_none()).collect()
    }

    /// Every Sobol' dimension this layout uses, including the leading ones consumed sequentially by the fallback
    /// climate draw (budget test: all `< MAX_DIMS` and pairwise distinct).
    pub(super) fn all_dims(&self) -> Vec<usize> {
        (0..self.base)
            .chain((0..Self::SIZE).filter_map(|o| self.dim(o)))
            .collect()
    }
}

/// The climate trajectory of one path.
struct ClimateDraw {
    series: Vec<ScenarioPoint>,
    /// Index into `Scenario::shapes` (monthly shape) or `usize::MAX`.
    shape: usize,
    /// Index of the model in `Scenario::models` (`u16::MAX` for the ensemble-spread fallback).
    model: u16,
}

/// Climate model of this path: stratified (path i follows model i mod G); the TCR weights enter the statistics as
/// path weights, so every model is simulated on the same number of paths. Without per-model trajectories, a skewed
/// normal is fitted to the ensemble p10/p50/p90 of 2050 (Sobol' dimensions 0 and 1, consumed sequentially) and scales
/// the ensemble trajectory to the draw; warmer models are drier in the mid-latitudes (correlation -0.5).
fn draw_climate(
    ctx: &WorldCtx,
    path_idx: usize,
    qmc: &mut Option<rqmc::RqmcPoint>,
    rng: &mut ChaCha8Rng,
) -> ClimateDraw {
    let sc = ctx.sc;
    if !sc.models.is_empty() {
        let k = path_idx % sc.models.len();
        return ClimateDraw {
            series: sc.models[k].series.clone(),
            shape: sc.model_shape[k],
            model: u16::try_from(k).unwrap_or(u16::MAX - 1),
        };
    }
    let (t10, t50, t90, p10, p50, p90) = sc.spread;
    let zt = qmc
        .as_mut()
        .and_then(rqmc::RqmcPoint::next_normal)
        .unwrap_or_else(|| std_normal(rng));
    let z2 = qmc
        .as_mut()
        .and_then(rqmc::RqmcPoint::next_normal)
        .unwrap_or_else(|| std_normal(rng));
    let zp = -0.5 * zt + (1.0f64 - 0.25).sqrt() * z2;
    let dt = quantile_sample(t10, t50, t90, norm_cdf(zt));
    let dp = quantile_sample(p10, p50, p90, norm_cdf(zp));
    let kt = if t50.abs() > 0.05 { dt / t50 } else { 1.0 };
    let kp = if p50.abs() > 0.004 { dp / p50 } else { 1.0 };
    ClimateDraw {
        series: sc
            .series
            .iter()
            .map(|p| ScenarioPoint {
                year: p.year,
                d_t: p.d_t * kt,
                d_p: p.d_p * kp,
            })
            .collect(),
        shape: sc.ens_shape,
        model: u16::MAX,
    }
}

/// Weather years of the path: circular stationary bootstrap (block starts from the Sobol' weather dimensions under
/// RQMC, mapped through the severity order).
fn draw_weather_years(
    ctx: &WorldCtx,
    map: &SobolMap,
    qmc: Option<&rqmc::RqmcPoint>,
    rng: &mut ChaCha8Rng,
) -> Vec<usize> {
    let (cfg, sc) = (ctx.cfg, ctx.sc);
    let n_years = ctx.years.len();
    match qmc {
        Some(q) if !sc.hist.severity_order.is_empty() => stationary_bootstrap_rqmc(
            q,
            &map.weather_dims(),
            rng,
            &sc.hist.severity_order,
            n_years,
            cfg.block_years,
        ),
        _ => stationary_bootstrap(rng, ctx.n_hist, n_years, cfg.block_years),
    }
}

/// Year-0 log deviation of every crop price from its drifting mean: the stationary law (RQMC: PCA shock with the
/// Sobol' dimensions of `sh0`; PRNG: t copula) or the live spot price.
fn draw_initial_log_prices(
    ctx: &WorldCtx,
    pp: &PriceParams,
    map: &SobolMap,
    qmc: Option<&rqmc::RqmcPoint>,
    rng: &mut ChaCha8Rng,
) -> [f64; N_CROPS] {
    let sh0 = if let Some(q) = qmc {
        let mut indep: [f64; N_CROPS] = std::array::from_fn(|_| std_normal(rng));
        if let Some(u) = map.u01(q, SobolMap::SH0_PC0) {
            indep[0] = crate::climate::inv_norm(u);
        }
        if let Some(u) = map.u01(q, SobolMap::SH0_PC1) {
            indep[1] = crate::climate::inv_norm(u);
        }
        let w = if let Some(u) = map.u01(q, SobolMap::SH0_RAD) {
            rqmc::inv_chi2_over_df(u, ctx.nu)
        } else {
            2.0 * gamma(rng, ctx.nu / 2.0) / ctx.nu
        };
        let scale = ((ctx.nu - 2.0) / ctx.nu).sqrt() / w.sqrt();
        let mut out0 = [0.0; N_CROPS];
        for i in 0..N_CROPS {
            let z: f64 = (0..N_CROPS).map(|j| ctx.pca[i][j] * indep[j]).sum();
            out0[i] = z * scale;
        }
        out0
    } else {
        t_copula_shocks(rng, &ctx.chol, ctx.nu)
    };
    // log(price / drifting mean) of the year before `fromYear`: the live spot price, else the last observed market
    // state carried forward by the OU law, else the stationary law
    let mut x = [0.0_f64; N_CROPS];
    for i in 0..N_CROPS {
        let id = CROP_IDS[i];
        let half_var = 0.5 * pp.stat_sd[i] * pp.stat_sd[i];
        if let Some(&spot) = ctx.cfg.spot_prices.get(id) {
            if spot > 0.0 && pp.mean[i] > 0.0 {
                // Live Year-0 conditioning: anchor initial log-deviation to today's observed market price
                x[i] = ((spot / pp.mean[i]).ln() + half_var).clamp(-1.2, 1.2);
                continue;
            }
        }
        let last = ctx
            .model
            .crops
            .get(id)
            .and_then(|q| Some((q.last_dev?, q.last_year?)));
        x[i] = match last {
            Some((dev, year)) if dev.is_finite() => {
                // exact OU conditional law over the years between the last observation and the year before fromYear
                let gap = (ctx.cfg.from_year - 1 - year).clamp(0, 60);
                let decay = pp.phi[i].powi(gap);
                let x_obs = (dev + half_var).clamp(-1.2, 1.2);
                decay * x_obs + pp.stat_sd[i] * (1.0 - decay * decay).max(0.0).sqrt() * sh0[i]
            }
            _ => pp.stat_sd[i] * sh0[i],
        };
    }
    x
}

/// Annual Gaussian streams of the price factors (PC0..PC2 of the correlation, the t-copula radial factor and the
/// input-cost shock), with the leading orthonormal modes replaced by Sobol' coordinates under RQMC.
struct Streams {
    pc0: Vec<f64>,
    pc1: Vec<f64>,
    pc2: Vec<f64>,
    rad: Vec<f64>,
    cost: Vec<f64>,
}

fn draw_streams(
    map: &SobolMap,
    qmc: Option<&rqmc::RqmcPoint>,
    rng: &mut ChaCha8Rng,
    n_years: usize,
) -> Streams {
    let mut gauss = || -> Vec<f64> { (0..n_years).map(|_| std_normal(rng)).collect() };
    let mut s = Streams {
        pc0: gauss(),
        pc1: gauss(),
        pc2: gauss(),
        rad: gauss(),
        cost: gauss(),
    };
    if let Some(q) = qmc {
        let pick_n = |offs: &[usize]| map.normals(q, offs);
        rqmc::inject_orthonormal_modes(
            &mut s.pc0,
            &pick_n(&[SobolMap::PC0_LEVEL, SobolMap::PC0_TREND, SobolMap::PC0_CURV]),
        );
        rqmc::inject_orthonormal_modes(
            &mut s.pc1,
            &pick_n(&[SobolMap::PC1_LEVEL, SobolMap::PC1_TREND]),
        );
        rqmc::inject_orthonormal_modes(&mut s.pc2, &pick_n(&[SobolMap::PC2_LEVEL]));
        rqmc::inject_orthonormal_modes(
            &mut s.rad,
            &pick_n(&[SobolMap::RAD_LEVEL, SobolMap::RAD_TREND]),
        );
        rqmc::inject_orthonormal_modes(
            &mut s.cost,
            &pick_n(&[SobolMap::COST_LEVEL, SobolMap::COST_TREND]),
        );
    }
    s
}

/// The input-cost process of a path: mean-reverting log deviation (OU, exact AR(1) with φ = e^-κ, as measured on the
/// Pink Sheet input index) around the drifting level, plus persistent compound-Poisson jumps.
struct CostModel {
    phi: f64,
    persist: f64,
    jp: f64,
    js: f64,
    /// Centring so that jumps add risk, not expected cost.
    e_jump: f64,
    drift: f64,
    vol: f64,
    /// Correlation of the cost shock with the maize price shock.
    rho: f64,
}

impl CostModel {
    fn new(inp: &InputCostParam) -> Self {
        let persist = inp.jump_persistence.clamp(0.0, 0.99);
        let jp = inp.jump_prob.clamp(0.0, 0.5);
        let js = inp.jump_size.clamp(0.0, 1.5);
        Self {
            phi: (-inp.reversion.clamp(0.0, 5.0)).exp(),
            persist,
            jp,
            js,
            e_jump: jp * js / (1.0 - persist),
            drift: inp.drift + inp.real_drift,
            vol: inp.vol.clamp(0.0, 0.5),
            rho: inp.price_corr.clamp(-0.95, 0.95),
        }
    }
}

/// Under RQMC, draw total fertilizer jump count K ~ Binomial(n_years, jp) from Sobol' offset `JUMP_COUNT` and pick
/// a uniformly random K-subset of years (exact i.i.d. Bernoulli(jp) marginal law, zero bias) with the first two
/// jump sizes drawn from offsets `JUMP_SIZE_0 + j`.
fn draw_jump_sizes(
    map: &SobolMap,
    q: &rqmc::RqmcPoint,
    rng: &mut ChaCha8Rng,
    n_years: usize,
    cm: &CostModel,
) -> Vec<f64> {
    let (jp, js) = (cm.jp, cm.js);
    let mut sizes = vec![0.0; n_years];
    if jp > 0.0 && js > 0.0 && n_years > 0 {
        let k = if let Some(u) = map.u01(q, SobolMap::JUMP_COUNT) {
            rqmc::inv_binomial(u, n_years, jp)
        } else {
            (0..n_years).filter(|_| rng.random::<f64>() < jp).count()
        };
        let mut slots: Vec<usize> = (0..n_years).collect();
        for j in 0..k.min(n_years) {
            let pick = j + rng.random_range(0..(n_years - j));
            slots.swap(j, pick);
            let u_sz = if j < 2 {
                map.u01(q, SobolMap::JUMP_SIZE_0 + j)
                    .unwrap_or_else(|| rng.random::<f64>())
            } else {
                rng.random::<f64>()
            };
            let size = -js * (1.0 - u_sz).max(1e-12).ln();
            sizes[slots[j]] = size.min(1.5);
        }
    }
    sizes
}

/// Salt of the stream that picks a path's bootstrap replicate (a stream of its own: the weather, price and cost
/// streams of a path are identical with and without parameter draws).
const PARAM_DRAW_SALT: u64 = 0x7A12_D5E0_B007_57A9;

impl WorldCtx<'_> {
    /// The price parameters of path `path_idx`: its bootstrap replicate (a function of `(seed, path_idx)` only, so a
    /// path never depends on the number of paths or rotations) or the point estimates.
    fn price_params_of(&self, path_idx: usize) -> &PriceParams {
        if self.pp_draws.is_empty() {
            return &self.pp;
        }
        let mut r =
            ChaCha8Rng::seed_from_u64(mix(self.cfg.seed ^ PARAM_DRAW_SALT, path_idx as u64));
        &self.pp_draws[r.random_range(0..self.pp_draws.len())]
    }
}

/// One path (independent of every other path and of the number of paths). The random inputs are drawn in a fixed
/// order from the path's ChaCha stream (so adding a draw never shifts another path) and, under RQMC, from the Sobol'
/// coordinates of its [`SobolMap`].
pub(super) fn build_path(ctx: &WorldCtx, path_idx: usize) -> Vec<WorldYear> {
    let (cfg, sc) = (ctx.cfg, ctx.sc);
    let n_years = ctx.years.len();
    let mut rng = ChaCha8Rng::seed_from_u64(mix(cfg.seed, path_idx as u64));
    let use_rqmc = cfg.rng_mode != RngMode::Prng;
    let (stratum, s_idx) = if !sc.models.is_empty() {
        (path_idx % sc.models.len(), path_idx / sc.models.len())
    } else {
        (0, path_idx)
    };
    let mut qmc = use_rqmc.then(|| rqmc::RqmcPoint::new(cfg.seed, stratum, s_idx));
    let map = SobolMap::new(sc.models.is_empty());

    let ClimateDraw {
        series,
        shape,
        model,
    } = draw_climate(ctx, path_idx, &mut qmc, &mut rng);
    let boot = draw_weather_years(ctx, &map, qmc.as_ref(), &mut rng);
    let pp = ctx.price_params_of(path_idx);
    let mut x = draw_initial_log_prices(ctx, pp, &map, qmc.as_ref(), &mut rng);
    let g = draw_streams(&map, qmc.as_ref(), &mut rng, n_years);
    let inp = &ctx.model.inputs;
    let cm = CostModel::new(inp);
    let rqmc_jumps: Option<Vec<f64>> = qmc
        .as_ref()
        .map(|q| draw_jump_sizes(&map, q, &mut rng, n_years, &cm));
    // log input-cost deviation from its drifting level and its variance (for the mean-preserving correction)
    let (mut cost_dev, mut cost_var, mut jump) = (0.0_f64, 0.0_f64, 0.0_f64);

    let mut out = Vec::with_capacity(n_years);
    for (t, &yr) in ctx.years.iter().enumerate() {
        let hist_idx = boot[t].min(sc.hist.z_rain.len().saturating_sub(1));
        let hist_year = sc.hist_years.get(hist_idx).copied().unwrap_or(yr);
        // the record year already contains the ensemble warming of its own year: shift by the difference only
        let (sdt, sdp) =
            climate::shift_for(&series, &sc.series, sc.ssp, yr, hist_year, sc.hist.trend);
        let d_t = ctx.opts.d_t + sdt;
        let d_p = ((1.0 + ctx.opts.d_p) * (1.0 + sdp) - 1.0).clamp(-0.75, 0.6);

        // regional yield shock that moves prices: the *weather anomaly* of the replayed (detrended) record year only.
        // The path's climate shift is deliberately left out: one region warming does not lift world prices, and a
        // non-zero-mean shock fed into the OU price would raise prices permanently (wheat +25-35 % by 2050 under
        // SSP5-8.5 in v3). A global climate-price trend, if wanted, belongs in its own explicit parameter.
        let zr = sc.hist.z_rain.get(hist_idx).copied().unwrap_or(0.0);
        let zh = sc.hist.z_heat.get(hist_idx).copied().unwrap_or(0.0);
        let z_yield = ((zr - 0.7 * zh) / 1.3).clamp(-3.0, 3.0);

        let sh = if use_rqmc {
            let mut indep = [0.0; N_CROPS];
            indep[0] = g.pc0[t];
            indep[1] = g.pc1[t];
            indep[2] = g.pc2[t];
            for item in indep.iter_mut().skip(3) {
                *item = std_normal(&mut rng);
            }
            let w = rqmc::inv_chi2_over_df(norm_cdf(g.rad[t]), ctx.nu);
            let scale = ((ctx.nu - 2.0) / ctx.nu).sqrt() / w.sqrt();
            let mut sh_t = [0.0; N_CROPS];
            for i in 0..N_CROPS {
                let z: f64 = (0..N_CROPS).map(|j| ctx.pca[i][j] * indep[j]).sum();
                sh_t[i] = z * scale;
            }
            sh_t
        } else {
            t_copula_shocks(&mut rng, &ctx.chol, ctx.nu)
        };
        let drift_t = ((t + 1) as f64 * inp.drift).exp();
        let mut prices = [0.0; N_CROPS];
        let mut proj_prices = [0.0; N_CROPS];
        for i in 0..N_CROPS {
            if CROP_IDS[i] == "fallow" {
                continue;
            }
            // E[P_t | x_{t-1}] = mean · drift · exp(phi x_{t-1} - stat_var/2) · E[exp(innov · shock)], the last factor
            // estimated once for the actual fat-tailed shock (t copula + yield link), not the Gaussian exp(innov²/2)
            let proj = pp.phi[i] * x[i] - 0.5 * pp.stat_sd[i] * pp.stat_sd[i];
            proj_prices[i] = pp.mean[i] * drift_t * (proj.exp() * pp.shock_mgf[i]).clamp(0.30, 3.5);
            let rho = pp.rho_y[i];
            let shock = rho * z_yield + (1.0 - rho * rho).sqrt() * sh[i];
            x[i] = pp.phi[i] * x[i] + pp.innov[i] * shock;
            // E[exp(x)] = exp(var/2): centre so the long-run mean price is exactly the (drifting) mean
            let centred = x[i] - 0.5 * pp.stat_sd[i] * pp.stat_sd[i];
            prices[i] = pp.mean[i] * drift_t * centred.exp().clamp(0.30, 3.5);
        }

        // costs: the cost shock shares the maize price shock with correlation `price_corr` (fertiliser and grain
        // spike together); the idiosyncratic part is drawn every year so CRN streams stay aligned.
        let z_own = if use_rqmc {
            g.cost[t]
        } else {
            std_normal(&mut rng)
        };
        let z_cost = cm.rho * sh[MAIZE] + (1.0 - cm.rho * cm.rho).sqrt() * z_own;
        cost_dev = cm.phi * cost_dev + cm.vol * z_cost;
        cost_var = cm.phi * cm.phi * cost_var + cm.vol * cm.vol;
        let ln_cost = cm.drift * (t + 1) as f64 + cost_dev - 0.5 * cost_var;
        if let Some(ref sizes) = rqmc_jumps {
            jump = jump * cm.persist + sizes[t];
        } else if rng.random::<f64>() < cm.jp {
            let size = -cm.js * (1.0 - rng.random::<f64>()).max(1e-12).ln(); // Exp(mean = js)
            jump = jump * cm.persist + size.min(1.5);
        } else {
            jump *= cm.persist;
        }
        let cost_mult = ln_cost.exp() * (1.0 + jump) / (1.0 + cm.e_jump);

        let co2_ppm = match ctx.opts.co2_ppm {
            Some(v) => v,
            None if cfg.co2 => co2::ssp_co2_ppm(cfg.ssp.as_str(), yr),
            None => co2::CO2_REFERENCE_PPM,
        };
        out.push(WorldYear {
            hist_idx,
            model,
            d_t,
            d_p,
            shape,
            co2: co2_ppm,
            prices,
            proj_prices,
            cost_mult,
            deflator: if cfg.real {
                (-(t as f64 + 1.0) * inp.drift).exp()
            } else {
                1.0
            },
        });
    }
    out
}

pub(super) fn build_worlds(
    farm: &PreparedFarm,
    opts: &SimOptions,
    cfg: &QuantConfig,
    model: &QuantModel,
    sc: &Scenario,
    years: &[i32],
) -> Vec<Vec<WorldYear>> {
    let n_paths = cfg.paths.clamp(10, MAX_PATHS);
    let nu = cfg.t_df.clamp(3.0, 60.0);
    let n_draws = if cfg.param_uncertainty {
        model.n_draws()
    } else {
        0
    };
    let pp_draws = if n_draws > 0 {
        draw_price_params(farm, opts, model, nu, n_draws)
    } else {
        Vec::new()
    };
    let ctx = WorldCtx {
        cfg,
        opts,
        model,
        years,
        sc,
        pp: price_params(farm, opts, model, nu),
        pp_draws,
        chol: cholesky_corr(model),
        pca: pca_corr(model),
        n_hist: farm.record_years.len().max(1),
        nu,
    };
    let idx: Vec<usize> = (0..n_paths).collect();
    par_map(&idx, |&i| build_path(&ctx, i))
}
