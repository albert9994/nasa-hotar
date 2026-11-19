# Hotar backtest

Out-of-sample test of every Hotar yield model against observed county yields, run by `hotar-bench`, our own
CY-Bench-style harness (`crates/hotar-bench`). Re-run it with:

```bash
cargo run --release -p hotar-bench -- --json docs/backtest.json --md docs/BACKTEST.tables.md
```

Data version (`apps/web/public/data/manifest.json`): `0ffd0f5420b23fd0`.

## Protocol

* **Regions:** six counties with a farm pack and observed yields: Bărăgan (Ialomița), Dolj, Teleorman, Vaslui (INS TEMPO,
  1990-2025) and Story County IA, Finney County KS (USDA NASS curated table, `verified: false`, 2001-2024).
* **Walk-forward:** for every test year Y from 2006 to 2025, models see only observed yields of years before Y (at least 12)
  and, pre-season, only weather before Y. The farm packs' own yield calibration (`calib`, `yieldVar`) is removed, since it
  was fitted on years that include the test years. A test checks that changing future yields does not change a forecast.
* **Tasks:**
  * end of season: yield of Y given Y's weather (the CY-Bench task);
  * pre-season: probability distribution of Y's yield with no weather of Y (what the app's futures do);
  * revenue: pre-season distribution of yield x real price (World Bank Pink Sheet, AR(1) price forecast from years before Y).
* **Models:**
  * `average` and `trend` (OLS on the last 15 training years) as baselines;
  * `hotar-fao56`, `hotar-wofost` and `hotar-ensemble`, each as **trend + simulated anomaly**: the technology
    trend from observed yields, the year-to-year deviation from the crop model, scaled by a factor fitted on training
    years only (the JRC MARS decomposition).

  Ensembles are inflated by `sqrt((n+1)/(n-p))` for the finite-sample error of the fitted trend.
* **Scores:**
  * NRMSE;
  * skill vs trend (`1 - MSE / MSE_trend`, > 0 beats the trend);
  * CRPS (as % of the mean yield);
  * coverage of the central 80 % and 90 % intervals;
  * Brier score of a bad year (yield below 85 % of the trend).

## Results

### All crops

Protocol: walk-forward 2006-2025, >= 12 training years, bad year < 85 % of trend.

#### End of season (weather of the year known)

| model | n | NRMSE % | skill vs trend | CRPS % | cover 80 % | cover 90 % | Brier (bad year) |
|---|---:|---:|---:|---:|---:|---:|---:|
| average | 502 | 38.4 | -0.089 | 20.3 | 0.604 | 0.713 | 0.225 |
| hotar-fao56 | 502 | 29.4 | 0.358 | 15.8 | 0.721 | 0.807 | 0.155 |
| trend | 502 | 36.8 | 0 | 19.1 | 0.713 | 0.803 | 0.205 |

#### Pre-season (probabilistic, no weather of the year)

| model | n | NRMSE % | skill vs trend | CRPS % | cover 80 % | cover 90 % | Brier (bad year) |
|---|---:|---:|---:|---:|---:|---:|---:|
| average | 502 | 38.4 | -0.089 | 20.3 | 0.604 | 0.713 | 0.225 |
| hotar-fao56 | 502 | 36.4 | 0.018 | 18.9 | 0.779 | 0.892 | 0.208 |
| trend | 502 | 36.8 | 0 | 19.1 | 0.713 | 0.803 | 0.205 |

#### Pre-season gross revenue (yield x real price)

| model | n | NRMSE % | skill vs trend | CRPS % | cover 80 % | cover 90 % | Brier (bad year) |
|---|---:|---:|---:|---:|---:|---:|---:|
| average | 473 | 40.7 | 0.047 | 21.9 | 0.687 | 0.793 | - |
| hotar-fao56 | 473 | 41.4 | 0.012 | 21.8 | 0.778 | 0.854 | - |
| trend | 473 | 41.7 | 0 | 22 | 0.753 | 0.848 | - |


### Wheat and maize (all models on the same cases)

Protocol: walk-forward 2006-2025, >= 12 training years, bad year < 85 % of trend.

#### End of season (weather of the year known)

| model | n | NRMSE % | skill vs trend | CRPS % | cover 80 % | cover 90 % | Brier (bad year) |
|---|---:|---:|---:|---:|---:|---:|---:|
| average | 183 | 36.9 | -0.049 | 20.4 | 0.585 | 0.71 | 0.22 |
| hotar-ensemble | 183 | 25.6 | 0.494 | 14.5 | 0.792 | 0.847 | 0.134 |
| hotar-fao56 | 183 | 26.2 | 0.473 | 14.5 | 0.743 | 0.809 | 0.124 |
| hotar-wofost | 183 | 26.6 | 0.453 | 15 | 0.743 | 0.836 | 0.141 |
| trend | 183 | 36 | 0 | 19.5 | 0.716 | 0.82 | 0.206 |

#### Pre-season (probabilistic, no weather of the year)

| model | n | NRMSE % | skill vs trend | CRPS % | cover 80 % | cover 90 % | Brier (bad year) |
|---|---:|---:|---:|---:|---:|---:|---:|
| average | 183 | 36.9 | -0.049 | 20.4 | 0.585 | 0.71 | 0.22 |
| hotar-ensemble | 183 | 35.9 | 0.009 | 19.2 | 0.776 | 0.913 | 0.201 |
| hotar-fao56 | 183 | 35.6 | 0.026 | 19.2 | 0.776 | 0.918 | 0.203 |
| hotar-wofost | 183 | 36.1 | -0.003 | 19.2 | 0.77 | 0.907 | 0.202 |
| trend | 183 | 36 | 0 | 19.5 | 0.716 | 0.82 | 0.206 |

#### Pre-season gross revenue (yield x real price)

| model | n | NRMSE % | skill vs trend | CRPS % | cover 80 % | cover 90 % | Brier (bad year) |
|---|---:|---:|---:|---:|---:|---:|---:|
| average | 183 | 39 | 0.054 | 22 | 0.683 | 0.76 | - |
| hotar-ensemble | 183 | 39.9 | 0.01 | 21.9 | 0.77 | 0.852 | - |
| hotar-fao56 | 183 | 39.6 | 0.025 | 21.9 | 0.787 | 0.858 | - |
| hotar-wofost | 183 | 40.2 | -0.002 | 21.9 | 0.765 | 0.852 | - |
| trend | 183 | 40.1 | 0 | 22.2 | 0.76 | 0.831 | - |


## Reading

* **The crop models carry real weather information.** End of season, `hotar-fao56` beats the trend by 36 % in MSE on
  all crops (502 county-years) and 47 % on wheat and maize. The clean-room WOFOST, still uncalibrated, reaches 45 %. The
  two-model ensemble is the best on wheat and maize (49 %, CRPS 14.5 % of the mean yield) and has the best-calibrated
  intervals.
* **Pre-season, nobody beats the trend by much**, as expected: without the season's weather, the trend and the
  climatology carry most of the information. What the crop models add pre-season is *calibrated uncertainty*: their 80 %
  bands hold 78 % of outcomes and their 90 % bands 89-92 %, against 72 % and 82 % for the trend's own residuals.
* **Phase 0 gate met:** pre-season yield and revenue 80 % bands contain 75-85 % of outcomes (`backtest_meets_the_phase_zero_gate`).
* **Still to do:** end-of-season intervals of the single models are slightly narrow (74 % in the 80 % band); in-season
  updates (satellite, seasonal forecasts) are where pre-season skill should come from (roadmap phase 3).
