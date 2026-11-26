# Hotar backtest

Out-of-sample test of the **backtest-only** Hotar forecast models against observed county yields, run by `hotar-bench`
(`crates/hotar-bench`). Numbers: [`backtest.json`](backtest.json) (machine-readable, with a provenance block) and the full
tables with intervals in [`BACKTEST.tables.md`](BACKTEST.tables.md).

```bash
scripts/bench-repro.sh            # re-run hotar-bench --json and diff numerically against docs/backtest.json
scripts/bench-repro.sh --update   # regenerate docs/backtest.json and docs/BACKTEST.tables.md
```

Provenance of the committed numbers (`backtest.json` -> `provenance`): data version `c18adb7890468ca1`, manifest sha256
`76a1905dfcc0c11a...`, produced at git `09dbee7206ed` (every re-run stamps its exact commit;
`scripts/bench-repro.sh` checks the numbers reproduce).

**123 regions.** The same models on all 41 Romanian counties, the six, and 76 CY-Bench regions in 17 more
countries (5758 region-crop-years, `hotar-bench --all`): [`backtest_all.json`](backtest_all.json),
[`BACKTEST_ALL.tables.md`](BACKTEST_ALL.tables.md); summary and the experiments behind them (ENSO/NAO/IOD analog
weighting = `hotar-hybrid-climate`, SEAS5 analog weighting = `hotar-hybrid-seas5`, TTM prices, CY-Bench) in
[`EXPERIMENTS.md`](EXPERIMENTS.md).

## What this does and does not measure

* **Scope: bench-only models.** The models scored here (`trend`, `hotar-fao56`, `hotar-canopy`, `hotar-ensemble`,
  `hotar-hybrid`) are the benchmark's *forecast models*: the walk-forward "trend + simulated anomaly" and the cross-region ridge
  hybrid. The hybrid lives in `hotar_core::forecast` (research status, pinned by a bit-identical golden test) and the
  benchmark calls exactly that code. The app's **Harvest outlook** tab shows its output, precomputed per region by
  `hotar-outlook` from the same models and constants ([`OUTLOOK.md`](OUTLOOK.md)); no WASM call runs it live. The product's
  pre-season futures (`quant_simulate`) are *not* scored here, so this document is not a validation of the shipped futures.
* **Lead with what a farmer can use before the season: the pre-season row.** End-of-season and in-season rows are
  **diagnostics**: end-of-season uses the weather of the year being "forecast"; in-season uses observed weather and NDVI up
  to a mid-season cutoff (DOY 165 for winter/spring crops, 205 for summer crops).
* Six counties, 2006-2025 test years, 502 county-years (revenue 473). Years are strongly cross-correlated across counties
  (the 2007 and 2012 droughts hit all four Romanian counties), so every interval below is a **year-cluster bootstrap**
  (resampling whole test years, B = 2000, seeded), not a per-case interval.

## Headline

**Pre-season (no weather of the year): no model beats the trend.** Skill vs the trend is indistinguishable from zero, and
under the fair CRPS the mechanistic ensembles are slightly *worse* than the trend (their intervals are too wide for the
information they carry):

| model | n | skill vs trend [95 % CI] | CRPS vs trend, pp [95 % CI] | cover 80 % [95 % CI] |
|---|---:|---:|---:|---:|
| hotar-canopy | 502 | -0.001 [-0.016, 0.011] | 1.023 [0.456, 1.528] | 0.767 [0.682, 0.83] |
| hotar-ensemble | 502 | 0.008 [-0.012, 0.023] | 1.01 [0.415, 1.54] | 0.775 [0.689, 0.838] |
| hotar-fao56 | 502 | 0.018 [-0.006, 0.037] | 0.964 [0.405, 1.462] | 0.779 [0.69, 0.845] |
| hotar-hybrid | 502 | 0.002 [-0.01, 0.012] | 1.056 [0.6, 1.476] | 0.749 [0.663, 0.813] |
| trend | 502 | 0.0 [0.0, 0.0] | 0.0 [0.0, 0.0] | 0.713 [0.629, 0.783] |

**In-season (observed weather + NDVI to the cutoff, a real forecast made mid-season): `hotar-hybrid` clearly beats the
trend**, with skill 0.467 [0.345, 0.584] (all crops) and the CRPS gain interval excluding zero:

| model | n | skill vs trend [95 % CI] | CRPS vs trend, pp [95 % CI] | cover 80 % [95 % CI] |
|---|---:|---:|---:|---:|
| hotar-canopy | 502 | 0.364 [0.265, 0.472] | -2.088 [-3.747, -0.841] | 0.781 [0.713, 0.84] |
| hotar-ensemble | 502 | 0.385 [0.276, 0.503] | -2.348 [-4.24, -0.933] | 0.783 [0.713, 0.846] |
| hotar-fao56 | 502 | 0.368 [0.257, 0.489] | -2.235 [-4.17, -0.751] | 0.767 [0.695, 0.833] |
| hotar-hybrid | 502 | 0.467 [0.345, 0.584] | -3.19 [-5.392, -1.427] | 0.787 [0.719, 0.845] |
| trend | 502 | 0.0 [0.0, 0.0] | 0.0 [0.0, 0.0] | 0.713 [0.629, 0.783] |

**End-of-season (diagnostic, weather of the year known):**

| model | n | skill vs trend [95 % CI] | CRPS vs trend, pp [95 % CI] | cover 80 % [95 % CI] |
|---|---:|---:|---:|---:|
| hotar-canopy | 502 | 0.371 [0.264, 0.468] | -3.036 [-4.848, -1.66] | 0.747 [0.661, 0.816] |
| hotar-ensemble | 502 | 0.384 [0.272, 0.494] | -3.252 [-5.3, -1.713] | 0.745 [0.669, 0.811] |
| hotar-fao56 | 502 | 0.359 [0.24, 0.475] | -3.139 [-5.169, -1.522] | 0.721 [0.649, 0.788] |
| hotar-hybrid | 502 | 0.465 [0.338, 0.579] | -4.062 [-6.387, -2.197] | 0.769 [0.699, 0.829] |
| trend | 502 | 0.0 [0.0, 0.0] | 0.0 [0.0, 0.0] | 0.713 [0.629, 0.783] |

**Frozen holdout (test years 2023-2025, never used to choose a constant), all crops, in-season and end-of-season** (3
year-clusters: the intervals are indicative only):

| model | n | skill vs trend [95 % CI] | CRPS vs trend, pp [95 % CI] | cover 80 % [95 % CI] |
|---|---:|---:|---:|---:|
| hotar-canopy | 81 | 0.43 [0.245, 0.609] | -3.368 [-7.201, -0.939] | 0.728 [0.655, 0.786] |
| hotar-ensemble | 81 | 0.439 [0.232, 0.659] | -3.398 [-8.154, -0.409] | 0.716 [0.679, 0.792] |
| hotar-fao56 | 81 | 0.388 [0.158, 0.656] | -2.633 [-8.174, 0.583] | 0.691 [0.643, 0.724] |
| hotar-hybrid | 81 | 0.52 [0.126, 0.821] | -4.256 [-10.816, -0.15] | 0.716 [0.708, 0.724] |
| trend | 81 | 0.0 [0.0, 0.0] | 0.0 [0.0, 0.0] | 0.617 [0.517, 0.679] |

| model | n | skill vs trend [95 % CI] | CRPS vs trend, pp [95 % CI] | cover 80 % [95 % CI] |
|---|---:|---:|---:|---:|
| hotar-canopy | 81 | 0.431 [0.259, 0.613] | -4.397 [-8.475, -2.0] | 0.704 [0.621, 0.786] |
| hotar-ensemble | 81 | 0.441 [0.26, 0.659] | -4.457 [-9.375, -1.619] | 0.679 [0.655, 0.708] |
| hotar-fao56 | 81 | 0.393 [0.128, 0.652] | -3.735 [-9.263, -0.868] | 0.63 [0.607, 0.667] |
| hotar-hybrid | 81 | 0.509 [0.126, 0.803] | -5.105 [-11.513, -0.904] | 0.704 [0.679, 0.724] |
| trend | 81 | 0.0 [0.0, 0.0] | 0.0 [0.0, 0.0] | 0.617 [0.517, 0.679] |

Pre-season revenue (yield x real price, no-change price forecast) shows the same picture as pre-season yield: skill -0.007 to 0.018,
all intervals contain zero (full table in `BACKTEST.tables.md`).

## Protocol

* **Regions:** six canonical counties with a farm pack and observed yields: Bărăgan (Ialomița), Dolj, Teleorman, Vaslui
  (INS TEMPO, 1990-2025) and Story County IA, Finney County KS (USDA NASS curated table, `verified: false`, 2001-2024).
  The 41-county Romanian set (`--all`, `pipeline/romania/expand_counties.py`) is **not committed** and its packs inherit NDVI,
  soil and scenario layers from a donor county (`meta.inherited`): the bench refuses the in-season task on such packs (no
  41-county in-season numbers can be produced) and loads regions from an explicit list, failing on corrupt files and
  reporting skips.
* **Walk-forward:** for every test year Y from 2006 to 2025, models see only observed yields of years strictly before Y
  (at least 12), simulator mean normalisation strictly on years before Y, and pre-season weather strictly before Y. The farm
  packs' own yield calibration (`calib`, `yieldVar`) is cleared before evaluation.
* **Causality is checked structurally, not only by tampering.** `tests/bench.rs` re-prepares packs *truncated* to what a
  forecaster standing before Y may know (weather, NDVI, yields of years < Y; Y itself only up to the cutoff in-season;
  nothing after Y for end-of-season) and requires **bit-identical** forecasts versus the full pack, for the
  single-simulator and hybrid models, three tasks, two years, three regions, wheat and maize. A second test proves the
  harness has power: with the old whole-record normal it reports mismatches. The older tamper tests are kept.
* **Look-ahead found and closed.** The groundwater-wetness "normal" subtracted from every simulated season's spring
  wetness (`PreparedFarm::mean_gwet`) was the mean over the *whole* record, including the test years. Hindcast farms now use
  per-year causal normals (`with_causal_gwet_normals`: the value a pack truncated before that year would carry, bit-identical).
  Measured effect: <= 0.002 skill, <= 0.002 coverage on every model and task, so the earlier numbers were not materially
  inflated by it. Production simulations keep the whole-record normal (nothing is "in the future" for a live forecast).
* **NDVI composites.** MOD13Q1 composites are labelled with their first day and span 16 days; a composite is now used only
  when complete by the cutoff (`label + 15 <= cutoff`). Effect on `hotar-hybrid` in-season: skill 0.457 -> 0.455.
* **Fair CRPS.** The score is the ensemble-size-neutral (Ferro 2014) estimator `E|X-y| - 1/2 E|X-X'|` over distinct
  pairs; the plug-in estimator was inflated by `E|X-X'|/(2n)`, which is ~1.3 CRPS points for the 15-member trend and ~0.1 for
  the 225-member simulator ensembles. Unit test: the mean fair CRPS of iid N(0,1) ensembles equals the analytic 1/sqrt(pi) at
  n = 15 and n = 225. CRPS is reported as % of the mean yield and as a paired difference to the trend (pp).
* **Nested tuning, frozen holdout.** `alpha_pool`, `alpha_reg` and the end-of-season interval constant of `hotar-hybrid` are
  chosen on a 90-point grid by the mean fair end-of-season CRPS over the test years 2006-2022 only; 2023-2025 is
  never seen by the selection. Selected: alpha_pool 40.0, alpha_reg 24.0, k_eos_c 0.0
  (previous hand-set constants 10 / 14 / 1.1; tuning-window CRPS 0.4275 -> 0.4223 t/ha).
  The "development" tables (`BACKTEST.tables.md`) are therefore in-sample for these three constants; the holdout tables are not.
* **Tasks:** end of season, in-season (ESP splice + causal NDVI anomaly), pre-season, revenue (pre-season yield x price;
  price = last year's real price with the spread of all past one-year changes (no change; it replaced an AR(1) around
  a linear trend whose 80 % bands were far too narrow, `EXPERIMENTS.md` item 7); the revenue forecast reuses the pre-season yield forecast).
* **Models:** `average` and `trend` (OLS on the last 15 training years) as baselines; `hotar-fao56`, `hotar-canopy`
  (trend + simulated anomaly scaled on training years < Y); `hotar-ensemble` (equal-weight relative anomaly of the two);
  `hotar-hybrid` (scale-invariant cross-region Empirical-Bayes ridge on 5 causal biophysical features with exact
  leave-one-out conformal residuals).
* **Scores:** NRMSE; skill vs trend (`1 - MSE / MSE_trend`); fair CRPS; coverage of the central 80 % and 90 % intervals;
  Brier score of a bad year (yield < 85 % of the trend). Aggregate rows carry year-cluster 95 % bootstrap intervals for skill,
  CRPS difference and 80 % coverage.
* **Loader integrity:** every replaced weather value, dropped observation and dropped NDVI point is counted
  (`backtest.json` -> `loadReport`: 0 / 0 / 0 for the committed data); a missing canonical region, an unreadable or corrupt
  file or an unsupported `schemaVersion` fails the run instead of shrinking it.

## Reading

* **Pre-season skill is zero, honestly.** With no weather of the year the models carry no information beyond climatology and
  the trend: skill 0.002 for the hybrid, interval [-0.01, 0.012]. Under the fair CRPS the trend baseline is *better* than every
  mechanistic ensemble by about 1 pp (intervals exclude zero), the opposite of the ranking the size-biased CRPS implied
  (it showed the models 0.1-0.2 pp *ahead*). Their 80 % intervals cover 75-78 % against the trend's 71 %, i.e. they are
  better calibrated but too wide.
* **In-season is where the hybrid earns its keep:** skill 0.467 (all crops), 0.559 (wheat and maize), CRPS 3.2 pp better
  than the trend with a 95 % interval excluding zero, and 0.52 on the frozen holdout (small sample).
* **Ranking changes versus the previous report:** pre-season CRPS ranking flips from "all four models ahead of the trend by
  0.1-0.2 pp" to "trend ahead of all by ~1 pp"; end-of-season/in-season rankings are unchanged (hybrid > ensemble > canopy
  ~ fao56 > trend > average); the hybrid's all-crop skill moves 0.449 -> 0.465 (end of season) and 0.455 -> 0.467
  (in-season) from the nested constants.
* **Calibration:** 80 % bands of the hybrid cover 76.9 % (end of season), 78.7 % (in-season), 74.9 % (pre-season); with about
  20 effective years the sampling interval of a coverage estimate is about +/- 6 points, so "75-85 %" is a plausibility
  band, not evidence of precise calibration.
* **Caveats.** Six counties, two countries; US yields come from a curated table (`verified: false`); the pre-2006 years are
  used for training only; the holdout has 81 cases in 3 years.
