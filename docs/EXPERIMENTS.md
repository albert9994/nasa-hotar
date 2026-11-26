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

## 3. ECMWF SEAS5 seasonal forecasts (pipeline ready, blocked on an account)

`pipeline/seas5/fetch_seas5.py` downloads SEAS5 (system 51) monthly means for a box around each pack, hindcasts
1993-2016 and forecasts 2017-, and writes growing-season temperature and precipitation anomalies per ensemble member to
`layers/<farm>/seas5.json`. It needs a free Copernicus CDS account and key in `~/.cdsapirc` (see the module docstring).

Integration plan: a **pre-planting** task (weather to the end of February known, SEAS5 initialised 1 March) weighting
the analog years by the distance of their observed growing-season (T, P) anomaly to the SEAS5 ensemble, with the same
kernel as item 2. Not scored yet.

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
12-month price forecasts worse than no change** (0.131 vs 0.118 on the annual mean). Follow-up: check whether the
engine's annual OU (`pipeline/quant/calibrate.py`) should revert more slowly over the first year, scored on the revenue
task.

## 5. Prithvi-EO crop features (designed, not built)

`pipeline/prithvi/` already runs Prithvi-EO-2.0 for crop-type maps of two farms. Turning it into yield features needs,
per region and year, the clear HLS scenes of the season up to the in-season cutoff, Prithvi embeddings averaged over
cropland pixels (WorldCereal mask), and a low-dimensional projection (PCA fitted on training years only) added to the
hybrid's in-season NDVI adjustment. About 1 minute of CPU inference per 16 km block per scene: roughly 47 regions x
25 years x 4 scenes = 80 h of CPU, so it needs a GPU machine or a cloud batch. Expected value: in-season only, the
task where NDVI already helps.

## 6. CY-Bench (needs a decision)

The public CY-Bench dataset (Zenodo record 11502143, v1.0) is a single 14.4 GB zip with subnational maize and wheat
yields for ~40 countries plus their predictors. Importing it would take the benchmark from one country plus two US
counties to many. The importer is not written until the data is downloaded and its exact layout is known.
