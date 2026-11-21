//! Season outcomes of every path-year: unique-climate-key index, starting-fill knots and soil-water memory.

use super::*;

/// Climate key of a world year: historical year, dT bucket (0.5 C), dP bucket (0.04), monthly shape, CO2 bucket
/// (25 ppm). The buckets quantise the climate shift without bias (rounding); against 0.25 C / 0.02 buckets the
/// headline numbers move by less than 1 $/ha while the number of unique seasons drops by ~35 %. A season is a (rotation step, climate key) pair.
pub(super) type ClimateKey = (usize, i32, i32, usize, i32);

pub(super) fn climate_key(wy: &WorldYear) -> ClimateKey {
    (
        wy.hist_idx,
        (wy.d_t * 2.0).round() as i32,
        (wy.d_p * 25.0).round() as i32,
        wy.shape,
        (wy.co2 / 25.0).round() as i32,
    )
}

/// Unique climate keys of all worlds and the key id of every path-year (`[path][year]`), shared by all rotations.
pub(super) struct KeyIndex {
    pub(super) keys: Vec<ClimateKey>,
    pub(super) ids: Vec<u32>,
}

pub(super) fn key_index(worlds: &[Vec<WorldYear>]) -> KeyIndex {
    let mut map: HashMap<ClimateKey, u32> = HashMap::new();
    let mut keys = Vec::new();
    let mut ids = Vec::with_capacity(worlds.len() * worlds.first().map_or(0, Vec::len));
    for path in worlds {
        for wy in path {
            let k = climate_key(wy);
            let id = *map.entry(k).or_insert_with(|| {
                keys.push(k);
                (keys.len() - 1) as u32
            });
            ids.push(id);
        }
    }
    KeyIndex { keys, ids }
}

/// Starting soil-water fills at which every unique season is simulated with the full daily model.
pub(super) const N_KNOTS: usize = 5;
pub(super) const KNOT_STEP: f64 = (START_FILL_MAX - START_FILL_MIN) / (N_KNOTS - 1) as f64;

/// One unique season with its exact daily-model outcome `(yield t/ha, cost $/ha, ending fill)` at every starting-fill
/// knot (test helper; the engine evaluates the knots lazily).
#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct SeasonCell {
    pub(super) at: [(f64, f64, f64); N_KNOTS],
}

#[cfg(test)]
impl SeasonCell {
    /// Piecewise-linear interpolation in the starting fill (exact at the knots).
    pub(super) fn at_fill(&self, init: f64) -> (f64, f64, f64) {
        interp_knots(|j| self.at[j], init)
    }
}

/// Piecewise-linear interpolation in the starting fill between the knot outcomes `at(j)` (exact at the knots; only
/// the two knots around `init` are evaluated).
pub(super) fn interp_knots(at: impl Fn(usize) -> (f64, f64, f64), init: f64) -> (f64, f64, f64) {
    let x = ((init - START_FILL_MIN) / KNOT_STEP).clamp(0.0, (N_KNOTS - 1) as f64);
    let i = (x.floor() as usize).min(N_KNOTS - 2);
    let t = x - i as f64;
    let a = at(i);
    if t <= 1e-12 {
        return a;
    }
    let b = at(i + 1);
    (
        a.0 + t * (b.0 - a.0),
        a.1 + t * (b.1 - a.1),
        a.2 + t * (b.2 - a.2),
    )
}

/// The fill-independent part of one unique season: its weather, options and the base of its starting fill.
pub(super) struct SeasonJob<'a> {
    pub(super) s: usize,
    pub(super) w: Option<&'a crate::WeatherYear>,
    pub(super) o: SimOptions,
    pub(super) base: f64,
}

/// Yield (t/ha, before the technology trend), cost ($/ha, before the input-cost index) of every rotation step in
/// every path-year (`[path][year][step]`), plus farm-average ending soil-water fill (`[path][year]`).
pub(crate) struct SeasonPaths {
    pub k: usize,
    pub n_years: usize,
    pub yields: Vec<f64>,
    pub costs: Vec<f64>,
    pub end_fills: Vec<f64>,
}

impl SeasonPaths {
    #[inline]
    pub fn idx(&self, p: usize, t: usize, s: usize) -> usize {
        (p * self.n_years + t) * self.k + s
    }
}

/// The initial fill of a path's first season (the deterministic engine's climatological start).
pub(super) const FIRST_FILL: f64 = 0.72;

/// Season outcomes of every path-year for the crops of one rotation (`crops[s]` is step `s`, entered with
/// `carry[s]`): each unique (step, climate key) season runs the daily model at the starting-fill knots, every path is
/// then walked in time with its own soil-water memory. Shared by the rotation evaluator and by the single-crop
/// portfolio scenarios (`k = 1`, neutral carry).
#[allow(clippy::too_many_arguments)]
pub(super) fn season_paths(
    farm: &PreparedFarm,
    crops: &[&'static crate::crops::SeasonCrop],
    carry: &[crate::rotation::PhaseCarry],
    opts: &SimOptions,
    cfg: &QuantConfig,
    sc: &Scenario,
    years: &[i32],
    worlds: &[Vec<WorldYear>],
    ki: &KeyIndex,
) -> SeasonPaths {
    let k = crops.len();
    let n_years = years.len();
    let memory = cfg.soil_memory;

    // stage 1: every (rotation step, unique climate key) season: options and the base of its starting fill
    let jobs: Vec<(usize, ClimateKey)> = ki
        .keys
        .iter()
        .flat_map(|&ck| (0..k).map(move |s| (s, ck)))
        .collect();
    let setups: Vec<SeasonJob> = par_map(&jobs, |&(s, (hi, tb, pb, shape, cb))| {
        let (d_t, d_p) = (f64::from(tb) / 2.0, f64::from(pb) / 25.0);
        let mut o = SimOptions {
            co2_ppm: Some(f64::from(cb) * 25.0),
            ..opts.clone()
        };
        if shape == usize::MAX {
            o.d_t = d_t;
            o.d_p = d_p;
            o.monthly = None;
        } else {
            o.d_t = 0.0;
            o.d_p = 0.0;
            o.monthly = Some(sc.shapes[shape].scaled_to(d_t, d_p));
        }
        let w = farm.weather_by_year.get(&farm.record_years[hi]);
        let base = w.map_or(0.0, |w| {
            let gwet = farm.year_mean_gwet_anomaly(w);
            start_fill_base(farm, w.off_season_precip_shifted(&o), gwet, &carry[s])
        });
        SeasonJob { s, w, o, base }
    });
    // the daily model at a starting-fill knot, run lazily the first time a path needs it (thread-safe: in parallel
    // builds a knot is computed once, the other threads wait for it)
    let knots: Vec<OnceLock<(f64, f64, f64)>> =
        (0..jobs.len() * N_KNOTS).map(|_| OnceLock::new()).collect();
    let run = |job: usize, init: f64| -> (f64, f64, f64) {
        let sj = &setups[job];
        let Some(w) = sj.w else {
            return (0.0, 0.0, FIRST_FILL);
        };
        let ctx = CarryOverContext {
            initial_fill: init,
            rotation_factor: carry[sj.s].rotation_factor,
            cost_delta_usd_ha: carry[sj.s].cost_delta_usd_ha,
        };
        let r = simulate_season_ctx(farm, crops[sj.s], w, &sj.o, false, ctx);
        (r.yield_t_ha, r.cost, r.ending_fill_fraction)
    };
    let season = |job: usize, prev_fill: f64| -> (f64, f64, f64) {
        if memory {
            let init = start_fill_from_base(prev_fill, setups[job].base);
            interp_knots(
                |j| {
                    *knots[job * N_KNOTS + j]
                        .get_or_init(|| run(job, START_FILL_MIN + j as f64 * KNOT_STEP))
                },
                init,
            )
        } else {
            // v1: every season starts from the climatological fill (one exact run)
            *knots[job * N_KNOTS]
                .get_or_init(|| run(job, start_fill_from_base(FIRST_FILL, setups[job].base)))
        }
    };

    // stage 2: walk every path in time; field p grows step (t + p) % k in year t and keeps its own soil water
    let start_fill = cfg
        .initial_soil_fill
        .map_or(FIRST_FILL, |f| f.clamp(START_FILL_MIN, START_FILL_MAX));
    let kf = k.max(1) as f64;
    let idx: Vec<usize> = (0..worlds.len()).collect();
    let rows: Vec<(Vec<f64>, Vec<f64>, Vec<f64>)> = par_map(&idx, |&pi| {
        let mut fill = vec![start_fill; k];
        let mut ys = vec![0.0; n_years * k];
        let mut cs = vec![0.0; n_years * k];
        let mut ef = vec![start_fill; n_years];
        for t in 0..worlds[pi].len() {
            let id = ki.ids[pi * n_years + t] as usize;
            let mut fsum = 0.0;
            for (p, f) in fill.iter_mut().enumerate() {
                let s = (t + p) % k;
                let (y, c, end) = season(id * k + s, *f);
                ys[t * k + s] = y;
                cs[t * k + s] = c;
                *f = end;
                fsum += end;
            }
            ef[t] = fsum / kf;
        }
        (ys, cs, ef)
    });
    let mut yields = Vec::with_capacity(worlds.len() * n_years * k);
    let mut costs = Vec::with_capacity(worlds.len() * n_years * k);
    let mut end_fills = Vec::with_capacity(worlds.len() * n_years);
    for (y, c, ef) in rows {
        yields.extend(y);
        costs.extend(c);
        end_fills.extend(ef);
    }
    SeasonPaths {
        k,
        n_years,
        yields,
        costs,
        end_fills,
    }
}

/// [`season_paths`] of a resolved rotation.
#[allow(clippy::too_many_arguments)]
pub(super) fn rotation_seasons(
    farm: &PreparedFarm,
    rot: &ResolvedRotation,
    opts: &SimOptions,
    cfg: &QuantConfig,
    sc: &Scenario,
    years: &[i32],
    worlds: &[Vec<WorldYear>],
    ki: &KeyIndex,
) -> SeasonPaths {
    let carry = phase_carry(farm, rot);
    season_paths(farm, &rot.crops, &carry, opts, cfg, sc, years, worlds, ki)
}
