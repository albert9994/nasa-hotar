# Hotar experiments

What was tried to close the gaps listed in the November 2026 review, what the backtest said, and what was kept.
Rule: an input or model enters the product only if it beats the current one on the **development** test years
(2006-2022) with a year-cluster bootstrap interval that clears zero, and does not get worse on the frozen 2023-2025
holdout. Negative results are recorded here so they are not retried blind.

## 1. More regions: 6 -> 47 (kept)

`pipeline/romania/expand_counties.py --all` added all 41 Romanian counties (INS TEMPO county yields 1990-2025, NASA
POWER daily weather 1984-2025). Each county then got its **own** soil and NDVI instead of a copy of a template
county's:

* `pipeline/soil/fill_pack_soil.py`: SoilGrids 2.0, median of a 0.2 degree box at the county centroid (yields are
  county averages). Template soils were noticeably wrong: Timis has 45 % clay against its donor Dolj's 30 %.
* `pipeline/ndvi/fill_pack_ndvi.py`: MODIS MOD13Q1 v061 (ORNL DAAC), median of the reliable pixels of a 9 km box,
  2001-2025. Not cropland-masked yet (a WorldCereal mask is the next refinement). Counties whose template had no NDVI
  layer still have none (no NDVI adjustment in-season).

The six canonical regions stay the headline of `docs/BACKTEST.md` (the regression gate); the 47-region run is
`hotar-bench --all`, committed as [`backtest_all.json`](backtest_all.json) and
[`BACKTEST_ALL.tables.md`](BACKTEST_ALL.tables.md). The product calibration (`pipeline/quant/calibrate.py`) keeps using the six
product farms only, so 41 Romanian counties do not tilt the yield-price correlation.

Result (all crops, 47 regions, 4795 county-years; skill vs trend [95 % year-cluster CI]):

| task | hotar-fao56 | hotar-hybrid | 6-region hybrid, for comparison |
|---|---|---|---|
| end of season | 0.311 [0.198, 0.427] | 0.375 [0.246, 0.487] | 0.465 |
| pre-season | 0.000 [-0.019, 0.017] | -0.004 [-0.014, 0.004] | 0.000 |
| in-season | 0.297 [0.180, 0.424] | 0.372 [0.253, 0.484] | 0.467 [0.345, 0.584] |

The end-of-season skill generalises to 41 counties the models were never tuned on (holdout 2023-2025: hybrid 0.479),
with intervals about half as wide as on six regions. `hotar-fao56`'s pre-season 80 % bands hold 78.3 % of outcomes
(revenue 76.3 %), inside the 75-85 % product gate.

## 2. ENSO / NAO / IOD analog weighting for the pre-season forecast (not kept)

`pipeline/climate/fetch_indices.py` writes `climate_indices.json` (NOAA CPC ONI Oct-Dec, NAO Oct-Dec, NOAA PSL DMI
Sep-Nov) - the climate state known on 1 January. `hotar_core::forecast::climate` weights the hybrid's pre-season
analog years by how close their own preceding end-of-year state was (Gaussian kernel, bandwidth 1 sd, 50 % kept uniform;
constants fixed before the first run, not tuned). Scored as the research row `hotar-hybrid-climate`.

| regions | development skill vs trend | holdout skill |
|---|---|---|
| 6 | 0.017 [-0.056, 0.084] | -0.039 |
| 47 | 0.003 [-0.047, 0.053] | -0.040 |

No skill. ENSO's influence on Romanian and US Midwest yields is weak, and on 1 January the spring predictability barrier
lies between the index and the season. Kept as a research row (it costs nothing and documents the null result); not
used by the product. Seasonal **forecasts** (SEAS5, below) are the better-founded route.

## 3. ECMWF SEAS5 seasonal forecasts for the pre-season forecast (not kept)

`pipeline/seas5/fetch_seas5.py --grids` downloads SEAS5 (system 51) monthly means initialised 1 March, hindcasts
1993-2016 (25 members) and forecasts 2017-2025 (51 members), as two regional 1-degree grids (Europe, CONUS: one CDS
request each), and cuts out a 1.5-degree box around every region: April-August mean temperature and total
precipitation anomalies per member, in `layers/<farm>/seas5.json`. `hotar_core::forecast::seasonal` re-centres each
year's ensemble on the mean of the previous 15 years' ensemble means (causal; cancels the model's drift against its
hindcast climatology) and weights the hybrid's pre-season analog years by how likely their observed, trend-shifted
April-August (T, P) is under the ensemble (Gaussian kernel, bandwidth 1 analog sd, 50 % uniform; the item-2 constants,
not tuned). Scored as the research row `hotar-hybrid-seas5`.

**The row is generous to SEAS5:** it gives the 1 January pre-season task a forecast only issued in March. A null result
is therefore an upper bound on what SEAS5 can add to this forecast design.

Result, all crops, 123 regions (skill vs trend [95 % year-cluster CI]):

| window | hotar-hybrid (equal analog weights) | hotar-hybrid-seas5 |
|---|---|---|
| development 2006-2022 (4923 cases) | -0.009 [-0.020, 0.000] | 0.008 [-0.019, 0.031] |
| holdout 2023-2025 (835 cases) | 0.006 | 0.010 |
| revenue, development | -0.034 [-0.065, -0.009] | -0.030 [-0.064, 0.000] |

The sign is right in both windows, but the gain is about 0.015 skill (roughly 1.5 % of the trend's squared error) and
the interval contains zero, so it fails the entry rule. This fits the literature: SEAS5's April-August skill over
Europe and the US Midwest is weak, and much of it is the warming trend the forecast already has. Kept as a research row;
not used by the product. The pre-season forecast stays "trend plus an honest spread".

Data bug found on the way (fixed before scoring): the CDS netCDF pads the 25 hindcast members to 51 with NaN, and a
plain sum over months turned those into 0 mm of rain, halving the precipitation climatology. `min_count` now keeps
them missing.

## 4. IBM Granite TinyTimeMixer for prices (not kept)

`pipeline/experiments/ttm_prices.py`: walk-forward, every January 2004-2025, forecast the next 12 monthly log prices of
maize, HRW wheat, soybeans, urea and DAP (World Bank Pink Sheet monthly, CC BY 4.0). Mean absolute error of the log
price ([`experiments/ttm_prices.json`](experiments/ttm_prices.json), 99 origins):

| model | 1 month | 3 | 6 | 12 | 12-month mean |
|---|---|---|---|---|---|
| no-change (random walk) | **0.045** | **0.103** | **0.138** | **0.211** | **0.118** |
| AR(1) in log price (the engine's OU, monthly) | 0.046 | 0.106 | 0.146 | 0.220 | 0.131 |
| TTM r2 zero-shot (`ibm-granite/granite-timeseries-ttm-r2`) | 0.049 | 0.118 | 0.158 | 0.216 | 0.135 |

TTM loses to the random walk at every horizon (its frequency vocabulary ends at weekly, so monthly prices are
out-of-vocabulary for it). The more useful finding is about our own model: **mean reversion fitted on 30 years makes
12-month price forecasts worse than no change** (0.131 vs 0.118 on the annual mean). The annual follow-up is item 7:
the engine's annual OU is fine; where it started was not.

## 5. Prithvi-EO crop features (designed, not built)

`pipeline/prithvi/` already runs Prithvi-EO-2.0 for crop-type maps of two farms. Turning it into yield features needs,
per region and year, the clear HLS scenes of the season up to the in-season cutoff, Prithvi embeddings averaged over
cropland pixels (WorldCereal mask), and a low-dimensional projection (PCA fitted on training years only) added to the
hybrid's in-season NDVI adjustment. About 1 minute of CPU inference per 16 km block per scene: roughly 47 regions x
25 years x 4 scenes = 80 h of CPU, so it needs a GPU machine or a cloud batch. Expected value: in-season only, the
task where NDVI already helps.

## 6. CY-Bench: 47 -> 123 regions in 18 countries (kept)

CY-Bench v1.0 (Paudel et al. 2025, Zenodo 11502143, CC BY 4.0) ships subnational yields but, in v1.0, no region
locations. `pipeline/cybench/locations.py` writes them from Eurostat GISCO NUTS label points and US Census county
internal points; `pipeline/cybench/import_cybench.py` keeps regions at 30-58 N with at least 18 yields in 2001-2025
(winter wheat and grain maize; spring wheat skipped), the six largest per country, and builds `cyb_<adm>` packs with
the same inputs as every other region (NASA POWER weather, SoilGrids soil, no NDVI). Only the yield tables are read,
not CY-Bench's own predictors. 76 regions in 17 countries were added; `hotar-bench --all` now covers 123 regions and
5758 region-crop-years.

| task | hotar-fao56 | hotar-hybrid | 47-region hybrid |
|---|---|---|---|
| end of season | 0.250 [0.149, 0.378] | 0.339 [0.228, 0.449] | 0.375 |
| in-season | 0.250 [0.151, 0.378] | 0.323 [0.215, 0.437] | 0.372 |
| pre-season | -0.008 [-0.026, 0.009] | -0.007 [-0.017, 0.001] | -0.004 |
| holdout 2023-2025, in-season | 0.384 | 0.476 | 0.485 |

Skill drops a little on countries the models were never tuned on (no NDVI for them, soils and calendars from
templates), but stays clearly positive with intervals that exclude zero. `hotar-fao56`'s pre-season 80 % bands hold
77.6 % of outcomes, inside the 75-85 % gate. The ranking (hybrid > fao56 > trend in season, nobody beats the trend
before it) holds everywhere.

Not done: an official CY-Bench leaderboard submission (it needs CY-Bench's own predictors and splits, a separate run).
The 14.4 GB zip can be deleted from `pipeline/cache/cybench/` once the selection is final.

## 7. Annual price model: start from the market (kept)

`pipeline/experiments/price_reversion.py` ([`experiments/price_reversion.json`](experiments/price_reversion.json)):
walk-forward on World Bank annual real prices (maize, HRW wheat, soybeans, barley, sorghum), origins 1994-2024, every
rule fitted only on the years up to the origin. Mean absolute error of the log price (fair Gaussian CRPS in brackets,
80 % coverage after the slash):

| rule | 1 year | 2 | 3 | 5 | 10 |
|---|---|---|---|---|---|
| no change | 0.133 (0.094) / 0.75 | 0.204 | 0.227 | 0.241 | 0.283 |
| product before: OU in the stationary law (today's price ignored) | 0.187 (0.134) / 0.90 | 0.204 | 0.210 | 0.228 | 0.284 |
| **product now: the same OU started from the last price** | **0.131 (0.092) / 0.74** | **0.189** | **0.203** | 0.228 | 0.264 |
| benchmark before: AR(1) around a linear trend (1990-) | 0.150 (0.108) / 0.63 | 0.211 | 0.244 | 0.297 | 0.329 |

* **The annual mean reversion is not the problem** (unlike the monthly fit of item 4): started from today's price, the
  calibrated OU ties no change at 1 year and beats it at 2-10 years.
* **The defect was the start.** Without a live spot price the engine drew year 0 from the stationary law, so year 1
  was centred on the ten-year mean whatever the market did: 40 % more error than no change at 1 year. The calibration
  now writes `lastDev` / `lastYear` per crop and the engine starts there (exact OU conditional law, so a stale
  observation, e.g. barley and sorghum whose series end in 2020, is decayed by `phi` per missing year).
* **The benchmark's price forecast was the worst rule**, with 80 % bands holding 63 % of outcomes at 1 year. Its revenue
  task now uses no change with the spread of all past one-year changes (within 0.002 of the product's rule at 1 year).
  Revenue, 123 regions: trend CRPS 18.3 % -> 18.0 %, `hotar-fao56` 80 % coverage 0.771 -> 0.786; yield rows unchanged.
* Not adopted: anchoring on the whole-history mean instead of the last ten years wins at 10 years (0.179), but on only
  100 heavily overlapping cases (about 20 origins per crop), and it is no better at 1-5 years; a Kendall-corrected AR(1) (simpler than the
  calibration's simulation-inverted phi) was worse at every horizon.
* Side effect: a known year-0 price removes randomness, so Monte-Carlo error falls (Baragan, 1280 paths: PRNG 8.8 ->
  5.3 $/ha, RQMC 5.8 -> 4.4). The RQMC-gain test now measures the sampler on the stationary start, as before.
