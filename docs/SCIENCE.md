# Hotar science notes: simulator and quant engine

Everything here is implemented in `crates/hotar-core` (one Rust crate: native server, desktop and browser WASM).
Numbers are **scenario probabilities, not forecasts**; the UI and the AI advisor must say so.

## 1. Crop simulator (`season.rs`, `et0.rs`, `co2.rs`, `climate.rs`)

One field-season is a daily FAO-56 root-zone water balance driven by NASA POWER Tmax, Tmin, precipitation, solar
radiation, RH2M and WS2M, plus SoilGrids water-holding capacity and curve number.

### 1.1 Reference evapotranspiration: FAO-56 Penman-Monteith (daily, Eq. 6)

```
ET0 = [0.408 Δ (Rn - G) + γ 900/(T+273) u2 (es - ea)] / [Δ + γ (1 + 0.34 u2)]
```

* `T` = (Tmax + Tmin)/2, `Δ` = slope of the saturation vapour pressure curve (Eq. 13), `γ = 0.000665 P`, `P` from
  elevation (Eq. 7), `G = 0` at the daily step (Eq. 42).
* `es` = mean of e0(Tmax), e0(Tmin) (Eq. 12); `ea = RHmean/100 · es` (Eq. 19) using POWER RH2M.
* `Rn = 0.77 Rs - Rnl`; `Rnl = σ (Tmax,K⁴ + Tmin,K⁴)/2 (0.34 - 0.14 √ea)(1.35 Rs/Rso - 0.35)` (Eq. 39), `Rso = (0.75 + 2e-5 z) Ra`
  (Eq. 37), `Ra` from latitude and day of year (Eq. 21). `u2` = POWER WS2M (already at 2 m), floored at 0.5 m/s.
* **Fallback**: radiation-calibrated Hargreaves-Samani when RH or wind are missing in the pack.
* **Test**: FAO-56 Example 18 (Brussels, 6 July) reproduces ET0 = 3.9 mm/day and Ra = 41.1 MJ m⁻² d⁻¹.
* **Grid bias factor `POWER_ET0_BIAS = 0.92`** (`et0.rs`): point-scale station comparisons find POWER (MERRA-2/CERES)
  shortwave radiation and wind a few percent too high, which inflates PM-ET0 by roughly 5-10 % (e.g. Duarte & Sentelhas
  2020). The exact value is an *empirical calibration*: the largest factor that keeps Story County (Iowa) maize
  9-12 and soybean 3-3.8 t/ha (USDA NASS county range). Set it to 1.0 to disable; refresh it with `validate` (§4) whenever
  county yields change.

Warming keeps relative humidity constant (vapour pressure rises with `es`), so a warmer day is also a drier-air day.

### 1.2 Water stress and yield (unchanged structure)

Ks (FAO-56 Eq. 84), stage-wise FAO-33 water-yield response `Π [1 - Ky_s (1 - ETa/ETc)]`, flowering heat penalty and
Schlenker & Roberts (2009) extreme-degree-day penalty (applied to (Tmax+Tmean)/2 because the data are daily), frost,
season-length and rotation carry-over multipliers.

### 1.3 CO₂ fertilisation (`co2.rs`)

| Crop type | Yield (RUE) | Transpiration demand |
|---|---|---|
| C3 (wheat, barley, soybean, pea, sunflower) | +0.1 % per ppm above 420, capped at +15 % | −5 % per +130 ppm |
| C4 (maize, sorghum, millet) | none | −3 % at 550 ppm (water-use efficiency) |

Sources: Ainsworth & Long (2005, *New Phytologist* 165) and Long et al. (2006, *Science* 312) for the FACE response
(the cap reflects that field FACE gains are smaller than chamber studies under N and water limits); Leakey (2009,
*Proc. R. Soc. B*) for the C4 water-use benefit. Default `opts.co2ppm` = 420 (today): no effect on existing numbers.

SSP concentration pathways (Meinshausen et al. 2020, *GMD* 13): SSP2-4.5 ≈ 440 / 487 / 603 ppm in 2030 / 2050 / 2100,
SSP5-8.5 ≈ 449 / 541 / 1135 ppm (linear in between). The quant engine applies them per year (`co2` flag, default on).
Note: the project brief quoted 530 / 570 ppm for 2050; the harmonised CMIP6 values above are lower, and are what the
CMIP6 temperature deltas in the pack were computed with.

### 1.4 Climate shifts (`climate.rs`)

* Sliders: `opts.dT` (added to Tmax and Tmin) and `opts.dP` (rain multiplier) are uniform over the year.
* **Monthly CMIP6 deltas**: `opts.monthly = { dT: [12], dP: [12] }` adds per-calendar-month shifts on top. The pack carries
  `scenarios.<ssp>.monthly` (2050 anchor vs 2001-2020). Along a trajectory the pattern is rescaled so its annual means equal
  the year's ΔT/ΔP (`MonthlyShift::scaled_to`), so *when* the heat arrives is preserved. Used by `marginYear` (set
  `opts.ssp`) and the quant engine; `margin`/`frontier` axes stay uniform annual shifts by design.
* `opts.ssp` also selects the CO₂ pathway in `marginYear`.

### 1.5 Southern hemisphere

For `lat < 0` seasons are shifted 182 days and may run past 31 December: each weather year carries the first 300 days of the
next one (`WeatherYear::head`), sowing windows search the extended calendar and winter crops resume growth in late August
instead of late February. `sow`/`harvest` are day indices from 1 January of the sowing year (> 365 means next year).
The final year of a southern pack has no continuation and is dropped rather than simulated truncated.

## 2. Quant engine (`quant.rs`)

Each of N paths is one possible future (default 2026-2050). All rotations are evaluated on the same paths.

### 2.1 Weather

* **Stationary bootstrap** (Politis & Romano 1994): geometric block lengths with mean 3 years; a block that reaches the
  last historical year continues with the first (circular indexing), so every record year has marginal frequency
  exactly `1/n` (the earlier non-circular variant drew the first years at ~0.36x their share). Real simulated seasons
  are resampled, so the distribution of droughts and heat waves stays physical.
* **CMIP6 model per path**: weighted draw (v2, §2.6) from `scenarios.<ssp>.perModel` (each with its own ΔT/ΔP trajectory and optional
  monthly shape). Without per-model data: ΔT and ΔP of 2050 are drawn from a skewed normal matched to the ensemble
  p10/p50/p90 (warm-dry correlation −0.5) and the ensemble trajectory is scaled to the draw.

### 2.2 Prices

Per crop, log-price deviation `x` follows an exact Ornstein-Uhlenbeck discretisation
`x_{t+1} = e^{-κ} x_t + σ sqrt((1-e^{-2κ})/(2κ)) ε_t`, price = mean · e^{drift·t} · exp(x - σ²/(4κ)) (the last term makes the
long-run *mean* price equal the drifting mean: no convexity drift). The drift is the inflation `inputs.drift`, shared with
costs; money is reported in today's dollars by default.

`ε` comes from a **Student-t copula** (ν = 5, Demarta & McNeil 2005): correlated Gaussians from the Cholesky factor of the
C11 `priceCorr` matrix (repaired to the nearest positive-definite correlation matrix by eigenvalue clipping if needed)
divided by a shared √(χ²_ν/ν), rescaled to unit variance. Marginals have excess kurtosis 6/(ν-4) and joint crashes are
likelier than under a Gaussian copula. Each crop's shock also contains `yieldCorr` × the standardised regional yield shock
(rain deficit and heat of the bootstrapped year plus the path's climate shift): a bad regional harvest raises prices, a
natural hedge for the farmer.

### 2.3 Costs

Index = GBM `exp((μ - σ²/2) t + σ W)` with `μ = drift (+ realDrift)`, times `1 + J`, where `J` is a compound-Poisson jump
state (probability `jumpProb` per year, Exp(mean `jumpSize`) size, share `jumpPersistence` carried to the next year). Jumps
are centred (divided by `1 + E[J]`): they add risk, not expected cost.

### 2.4 Metrics (per rotation)

Annual income fan p10/p50/p90; P(bad year) per year (`net < failNet`); VaR95 / CVaR95 of annual income (5 % quantile and tail
mean over all path-years) and of cumulative income at the horizon; **probability of ruin**
(`cash_t = reserve + Σ(net - debtService - livingCost) < 0` at any year-end; `debtService`, `livingCost` in $/ha/yr, default 0);
median maximum drawdown in $/ha and as a share of the running peak wealth; margin-year p10/p50/p90 (first year with more than
`failShare` bad years in a 5-year window); mean, sd, Sharpe-like `mean/sd`.
**Monte-Carlo standard errors** for the mean, VaR, CVaR and P(ruin): batch means over 20 groups of paths for the plain
PRNG mode; under RQMC the batches are the independent Owen-scrambled replicates (`G x 64` paths each) once at least 4
fit, else the standard deviation of 8 independent re-randomisations of the run divided by `sqrt(8)` (§2.10).
`sensitivity: true` adds tornado rows: price volatility ×1.5, warming +0.5 °C, jump size ×2 (same random numbers).

### 2.5 Reproducibility and speed

Path `i` is seeded by splitmix64(`seed`, `i`) with ChaCha8: independent of the number of paths, of thread count and of the
rotations requested (common random numbers). Unique (rotation phase, weather year, climate bucket) seasons are simulated
once, in parallel (rayon on native), and looked up for every path.

### 2.6 Engine v2 (`quant/climate.rs`, `quant/ledger.rs`, `validate.rs`)

v2 changes what the futures *mean*, not how many there are: the sampling error was already small (common random numbers,
a fixed seed and Monte-Carlo standard errors); the large errors were in the model.

* **Baseline-consistent climate.** NEX-GDDP-CMIP6 deltas are relative to 1995-2014 (mid-year 2005), while the resampled
  record is 2001-2025. A world year that replays record year `h` in target year `t` is shifted by `Δ(t) − Δ(h)` (ΔP:
  `(1+ΔP(t))/(1+ΔP(h)) − 1`), with `Δ(h)` from the ensemble trajectory. This removes the double counting of the warming
  already in the record (v1 anchored `Δ = 0` at 2020 on top of a ~2013 record, about 0.4-0.5 °C too warm by 2050 and too
  cool early on) and detrends the record to the target year.
* **Pattern scaling.** Packs that carry only the 2041-2060 anchor follow the AR6 global-warming curve of the SSP
  (`Δ(t) = Δ₂₀₅₀ · GSAT(t) / GSAT(2050)`, GSAT from IPCC AR6 WG1 Table SPM.1 rebased to 1995-2014; Tebaldi & Arblaster
  2014) instead of a straight line to 2050 that stays flat afterwards.
* **Monthly shapes.** `scenarios.monthly.<ssp>["2050"]` (the layout `nex_gddp.py` writes) is now read, so the CMIP6 seasonal
  pattern (summer warming above the annual mean) is applied on every real pack (v1 silently used a uniform shift).
* **GCM weights.** Each CMIP6 model is drawn with the likelihood of its transient climate response under the AR6 assessment
  (normal, 1.8 °C, sd 0.42 °C so 1.4-2.2 °C is the central 66 %; TCR values from Meehl et al. 2020). The two "hot models" of
  the pack ensemble (UKESM1-0-LL, TCR 2.8; ACCESS-CM2, 2.1) get about 2 % and 20 % of the paths (Hausfather et al. 2022).
  `gcmWeighting: "equal"` restores one model, one vote.
* **Soil-water memory.** Every field carries its ending soil-water fill into its next season, as the deterministic rotation
  engine does. Each unique (rotation step, record year, climate bucket) season is simulated with the full daily model at 5
  starting fills (0.22…0.94) and interpolated linearly in between (max error < 4 % of the largest yield, tested). v1 restarted
  every season at 0.72; on Bărăgan maize-wheat that overstated income by about 75 $/ha/yr and hid multi-year droughts.
  With memory the quant mean matches the deterministic engine (207 vs 210 $/ha at today's climate).
* **Variance calibration against observations.** The hindcast (`validate`, now with `rDetrended`, `cvObs`, `cvSim`,
  `cvRatio`, `worstHit`) shows good year-to-year timing (detrended r 0.40-0.81 on the main crops of Iowa, Kansas, Bărăgan and
  Dolj) but the wrong amplitude: the rain-fed simulator swings 4× more than Iowa's county yields, and about half as much as
  Romanian wheat. Since the tails *are* this variability, the quant engine scales each year's yield anomalies around that
  year's mean over all paths by `meta.yieldVar` = `cvObs × 1.4 / cvSim` (1.4 = farm/county variability ratio, Marra & Schurle
  1994, Coble et al. 2007; clamped 0.3-2.0; only where n ≥ 10 and detrended r ≥ 0.2). Means and climate trends are untouched
  (variance scaling, Teutschbein & Seibert 2012). Written by `cargo run --release -p hotar-core --example calibrate_yields`
  to `layers/<farm>/yield_calib.json`, folded into meta by `generate_meta.py`. Since v3 the anomalies are scaled around
  each CMIP6 model's own yearly mean (§2.7).
* **Farm ledger** (all optional, default off): technology trend `(1+g)^t` on yields; decoupled subsidy $/ha; crop insurance
  following the US federal design (RMA; Coble et al. 2010): APH = rolling 5-year mean yield of the path, yield protection
  `max(0, c·APH − y)·P_proj` or revenue protection with harvest-price option `max(0, c·APH·max(P_proj, P_harv) − y·P_harv)`,
  projected price = conditional mean of the OU price given last year, premium = fair premium of that year and crop ×
  (1 + load) × (1 − state share); operating credit line (ruin = cash below −limit, real interest on the drawn line).
* **Risk outputs.** Inner-quartile fan (`incomeIqr`); per-model mean / CVaR / P(ruin) (`byModel`) and the worst-model CVaR
  with the ensemble gap (`robust`, a distributionally robust bound over the model set); bad-year attribution
  (`riskAttribution`): for the worst 5 % of path-years, `net − mean` is split *exactly* into the yearly-mean trend plus, per
  crop step, the two-player Shapley values of `yield × price` and `cost × cost index` around the year means
  (`φ_a = (a − ā)(b + b̄)/2`) and the insurance deviation; the covariance residual (the price-yield natural hedge) is booked on
  prices.

### 2.7 Engine v3: data, calibration, decisions (`hotar-quant-3`)

* **Stratified climate models.** Path `i` follows CMIP6 model `i mod G`; the TCR weights enter every statistic as path
  weights `W_g N / n_g` (Cochran 1977, disproportionate stratified sampling). Every model, even UKESM1-0-LL at 2 %
  weight, is simulated on `N / G` paths, so per-model risk and the robust bound are no longer driven by a handful of
  paths, and model sampling noise in the ensemble is gone. Fans, VaR / CVaR, P(ruin), margin years, the insurance
  premium and the attribution are all weighted (`quant/stats.rs`).
* **Variance calibration per model.** Yield anomalies are scaled around the yearly mean *of each CMIP6 model*: the factor
  measured on historical weather scales weather variability only, never the spread between climate models (in v2 a
  factor of 0.35 compressed Iowa's model spread by 65 %).
* **Measured market model.** `pipeline/quant/calibrate.py` on the World Bank Pink Sheet real annual prices 1990-2025:
  log prices with the secular trend and the AR(1) fitted jointly (§2.10), exact OU conversion; every crop uses the
  years its own series covers (barley and sorghum end in 2020 where the World Bank stopped publishing them);
  correlations from the AR(1) residuals; yield-price correlations from detrended county yields shrunk toward -0.25 with
  weight `n / (n + 10)`. Input costs: index `0.55 + 0.35 fertiliser + 0.10 crude oil`, AR(1) persistence -> jump
  persistence, residuals > mean + 1.5 sd -> jumps. Measured: prices revert slowly (jointly fitted κ 0.05-0.23, half-life
  3-14 years, with wide intervals: see `fit.<crop>.reversionCi95`), annual real volatility 13-20 %, and **input-cost shocks correlate 0.69 with maize price shocks** (`inputs.priceCorr`,
  new): fertiliser and grain spike together (2008, 2022), which v1/v2 treated as independent.
* **Longer record, observed detrending.** NASA POWER 1984-2025 (42 years; radiation starts 1984) with dew point. The
  deterministic engine keeps 2001-2025 as "today's climate" (`PreparedFarm::years`); the quant engine resamples the
  whole record (`record_years`) and the hindcast compares every observed year. Record years are detrended with the
  record's *own* warming trend (OLS of the growing-season mean temperature) and CMIP6 adds the warming after the end of
  the record: in Romania the two agree (0.05-0.07 °C/yr), in Iowa and Kansas CMIP6 is twice the observed rate (the
  central-US "warming hole"), which would have overheated the 1980s-90s years.
* **Quadratic detrending of county yields** (>= 20 years): the Romanian record bends (1990s transition, 2007 EU
  accession); with a straight line the detrended skill of wheat fell to 0.26-0.38.
* **Yield-level calibration** (`meta.calib`, `validate::level_factors`): the simulator in a neutral rotation context vs
  the 2016-2025 county means, log-ratio shrunk by `n / (n + 5)`, 0.5-2.0. Before it, Bărăgan maize was simulated at
  2.8 t/ha against 5.8 observed and Iowa maize at 9.0 against 12.4. Part of the Romanian gap is irrigation inside the
  county means, which a rain-fed simulator cannot see; the shrinkage keeps that from being fully transferred.
* **Dew-point ET0** (FAO-56 Eq. 14, its preferred form) with the dew point following 80 % of a temperature shift (land
  relative humidity falls with warming; Byrne & O'Gorman 2018). Neutral on the hindcast (mean detrended r 0.465 ->
  0.463); kept because constant relative humidity understates future drying.
* **Tested and rejected:** stage-dependent spring frost for winter wheat (hardiness -12 / -4 / -2 / -1 °C from
  tillering to flowering, K-State). The residuals of April frost correlate with Romanian wheat losses (r -0.27 to -0.57),
  but no variant improved the mean detrended skill over five wheat sites (0.446 baseline; best variant 0.444, Kansas
  always worse): the POWER grid-cell minimum is too coarse for a canopy frost. Not shipped.
* **Optimizer stage 2** (`optimize::rerank_by_tail_risk`, native and server): the 10 best viable candidates and the
  baseline are re-evaluated on 400 shared futures; their financial-risk sub-score becomes
  `40 (1 - P(ruin)) + 20 (1 - mean P(bad year)) + 40 cushion(CVaR95)`. **C12 score** (`compute_score`) uses the same
  stochastic sub-score (500 futures). **C10 fact sheet**: 1000 futures, mean and its standard error, main bad-year
  driver and share, worst climate model and its CVaR95, and every alternative's ΔCVaR95 / ΔP(ruin) on the same futures.
* **Adaptation roadmap** (`quant/policy.rs`, `adapt: true`): keep, switch from the start, switch in year Y, switch the
  year after cash falls below a threshold, switch after k bad years in 5 - to each alternative, on the same futures,
  scored by `(1 - λ) mean + λ CVaR95` (λ = 0.5; Rockafellar & Uryasev 2000) with a one-off switch cost (40 $/ha).
  Simulation-based policy search (Powell 2011) rather than dynamic programming over discretised states: every policy
  is a rule a farmer can follow, evaluated with the full engine. Reports the best rule, its gain over keeping, the
  value of flexibility (best rule minus best fixed choice) and the score of every switch year.
* **Season cache buckets** 0.5 °C / 4 % rain (from 0.25 °C / 2 %): headline numbers move by < 1 $/ha, 35 % fewer
  unique seasons.

**Still open.** Per-farm costs and prices are illustrative; the US county yields are a curated table
(`verified: false`) until fetched with a NASS key, so the US calibration inherits that status. CMIP6 provides
`tasmax` and `pr` only (no `tasmin`, `hurs`). The simulator still swings 2-4x too much for maize and soybean and too
little for wheat; the variance calibration corrects the risk engine statistically, the physics behind it (Iowa's
shallow water table, wheat establishment and winter kill) is not modelled.

### 2.8 Phase 0 corrections (external audit)

* **No climate leak into world prices.** The yield shock that moves prices is the weather anomaly of the replayed
  (detrended) record year only. v3 added the path's warming, a permanently negative shock that, through the OU price,
  lifted wheat prices by roughly 25-35 % by 2050 under SSP5-8.5. Tested: the mean price path follows inflation under
  SSP5-8.5 with a strong yield-price link.
* **Mean-reverting input costs.** Log costs are an OU process around the drifting level (κ = 0.37 from the Pink Sheet
  AR(1) φ = 0.691), starting at today's known cost, with the mean-preserving correction. v1-v3 used a random walk whose
  spread grew like √t (sd 0.32 at 25 years instead of the stationary 0.09).
* **One market model.** The engine embeds `quant_params.json` at compile time; its defaults are the file.
* **Exact weighted CVaR** (boundary atom split, Rockafellar & Uryasev 2002); **path-weighted APH**; **projected price**
  as the conditional mean under the fat-tailed shock (estimated once per crop) instead of the Gaussian moment;
  **log-space variance calibration** that keeps the mean exact and never clips at zero; **proxy crops** with their own
  basis noise (correlation 0.85 with their basket) so the correlation matrix stays positive definite.
* **Roadmap:** path-years discounted at a real rate (default 6 %); the value of flexibility is cross-fitted (rules
  chosen on half of the futures, scored on the other half). In Phase 1, the transition year `t_sw` of a mid-horizon
  rotation switch carries over the old rotation's actual ending soil-water fill (`end_fill[t_sw - 1]`) and rolling 5-year
  insurance APH ratio (`aph_ratio[t_sw - 1]`) before resuming the target rotation.

### 2.9 Phase 1 upgrades (`hotar-quant-4`, `rqmc.rs`, `portfolio.rs`)

* **Owen-scrambled Sobol' Randomized Quasi-Monte Carlo (`quant/rqmc.rs`).** Within each CMIP6 model stratum `g`,
  stratum path index `s_idx = path_idx / G` is partitioned into independent 64-point Owen-scrambled Sobol' replicates
  (`rep = s_idx / 64`, `local = s_idx % 64`) using Joe & Kuo (2008) direction numbers and Burley (2020) Laine-Karras
  hash-based nested uniform scrambling. Every path depends solely on `(seed, g, rep, local)`, preserving strict prefix
  invariance (`a_path_does_not_depend_on_the_number_of_paths`) and common random numbers while cutting estimator
  variance by ~3x at the same path count.
* **Spectral PCA factorisation & Karhunen-Loeve / Legendre mode projection.** In RQMC mode, the PSD-repaired crop
  price correlation matrix is factored via its spectral principal components `A = V Lambda^{1/2}` (ordered by descending
  eigenvalue, `A A^T = C` identically) so factor 0 captures ~70 % of cross-crop market variance across all crops.
  Gram-Schmidt orthonormal Legendre modes (`inject_orthonormal_modes`) map the leading Sobol' coordinates onto the
  25-year horizon mean, linear trend, and curvature of the global commodity factor, secondary crop spread, Student-t
  radial tail factor `W` (`inv_chi2_over_df`), and input-cost OU process, while `inv_binomial` stratifies compound-Poisson
  fertiliser jump counts without altering the exact marginal distribution.
* **Block-indexed RQMC stationary bootstrap.** Sequential weather blocks draw their starting years from dedicated
  Sobol' dimensions sorted by geometric-weighted 3-year forward drought/heat severity, avoiding Bernoulli thinning of
  the low-discrepancy net while keeping the exact (circular) Politis-Romano stationary bootstrap distribution. The
  allocation of the 32 Sobol' dimensions is one table (`SobolMap` in `quant/worlds.rs`) with a budget test; without
  per-model trajectories the first two dimensions drive the fallback climate draw and the two lowest-priority inputs
  (`g_pc2` level and weather block 15) use the PRNG by design.
* **Commercial farm finance, live Year-0 conditioning, and lender credit stress metrics.** `QuantConfig` adds cash land
  rent (`landRentUsdHa`), arbitrage-free planting-date forward contracting (`forwardShare` of realized harvest priced at
  `proj_prices`), live Year-0 spot price anchoring (`spotPrices`), and spring soil-moisture conditioning
  (`initialSoilFill`). `QuantResult` adds 1-in-100-year catastrophe metrics (`var99`, `cvar99`) and `CreditMetrics`
  (`pd5y`, `pd10y`, `pdHorizon`, and `dscrP10`/`dscrP50` Debt-Service Coverage Ratio quantiles).
* **Year 1 starts from the market, not from the average.** Without `spotPrices`, every price path used to start in
  the OU's stationary law, i.e. centred on the ten-year mean whatever the market was doing. `quant_params.json` now
  carries, per crop, `lastDev` = ln(last annual price / ten-year mean) and `lastYear`; the year-0 state is the exact OU
  conditional law from that observation (`x0 = phi^gap (lastDev + s^2/2) + s sqrt(1 - phi^(2 gap)) z`, gap = years
  from `lastYear` to the year before `fromYear`), so a recent observation fixes year 1 and an old one has decayed to
  the stationary law. A live `spotPrices` entry still wins. Walk-forward on Pink Sheet annual real prices 1994-2025
  (`pipeline/experiments/price_reversion.py`): 1-year log price error 0.131 from the last price vs 0.187 from the
  stationary law (no change: 0.133); after 3 years the two converge.
* **Winter rapeseed (`rapeseed` / *rapiță*, *Brassica napus*).** Added end-to-end across `crops.json`, `crops.rs`,
  `canopy/params.rs`, World Bank Pink Sheet oilseed basket calibration (`quant_params.json`), and Rhai agronomy rule 14
  (`rules/14_rapeseed_break.rhai`: 4-year Sclerotinia/Phoma/clubroot break plus back-to-back rapeseed-sunflower shared
  Sclerotinia host penalty).
* **Exact non-Monte-Carlo Convex Mean-CVaR Acreage Portfolio Optimizer (`portfolio.rs`).** Solves the exact concave
  Rockafellar & Uryasev (2000) program `max_{w in W} (1 - lambda) E[w^T R] + lambda CVaR_{0.95}(w^T R)` over the
  agronomic box-constrained simplex (`0 <= w_i <= u_i`, `sum w_i = 1`, `w_sunflower + w_rapeseed <= 0.35`) on shared
  RQMC crop-margin scenarios via deterministic projected supergradient ascent with exact Euclidean box-simplex
  projection and backtracking line search, returning the optimal continuous hectare split and 7-point efficient frontier.


### 2.10 Stochastic-core fidelity (`hotar-quant-4`, audit R02 / R07 / R18)

* **Joint trend + AR(1) fit with a mean-unbiased persistence.** Detrending the log price first and fitting an AR(1) on
  the residual leaves φ biased low: at n = 36 and a true φ of 0.75 the previous estimate averaged 0.66. `calibrate.py` now
  fits `y_t = c + d t + φ y_{t-1} + e_t` by OLS and inverts the simulated expectation of the raw estimate at the sample
  size (Kendall 1954; Andrews 1993, mean-unbiased; the first-order `(2 + 4φ)/n` correction still leaves a bias of
  -0.03 to -0.07). Result: φ 0.80-0.95 (maize 0.83, wheat 0.86), κ roughly halves against the earlier
  detrend-then-fit numbers (maize 0.32 -> 0.19), and the stationary price spread grows with it. φ is clipped to
  [0.02, 0.95], the engine's own floor κ >= 0.05.
* **Parameter uncertainty.** A joint stationary block bootstrap (B = 200, mean block 3 years) of the AR(1) innovations
  re-simulates and re-fits every crop with the same resampled years (the cross-crop dependence of the estimation error
  is kept), written as `crops.<crop>.draws = {vol: [...], reversion: [...]}` with 95 % intervals in `fit`. With a
  model that carries them (and `paramUncertainty`, default true) the engine draws one replicate index per path from a
  stream of its own (`mix(seed ^ salt, path)`: the weather, price and cost streams of a path are unchanged, a path
  still depends only on `(seed, path)`), uses that replicate's `(vol, reversion)` for every crop, and obtains the shock
  MGF of the projected insurance price by interpolation over the replicates' innovation range. The `priceVol` stress
  scales the replicates too. A model without `draws`, or `paramUncertainty: false`, reproduces the point-estimate run
  bit for bit. Mean wheat price stays within ~2 % of its inflation path with replicates (the wider stationary spread
  meets the 0.3-3.5 price clamps and lifts it slightly).
* **Honest RQMC standard errors.** The replicate error needs complete 64-point nets: `paths >= 4 x 64 x n_models` (1 280 with
  5 GCMs). Below that the default run (1 000 paths) used batch means of a single net, which share the scramble and are
  not an error estimate. Now `mcSe` comes from 8 independent re-randomisations (`seed' = mix(seed, r)`, `paths / 8` each,
  same rotations, options and model), `sd / sqrt(8)`; on Iowa at 192 paths the reported error of the mean was 7.7 against
  an empirical 8.5 over 24 seeds (batch means: 11.0). It costs about one extra run of the same size, so `mcSeRerandomise:
  false` switches it off for callers that ignore `mcSe` (stage-two rerank, score).
* **Bounded inputs.** `toYear - fromYear + 1` is capped at 60 years (`HorizonTooLong`, also for a reversed range an
  error instead of a one-year run) and `paths x years x rotation steps` (x 4 with `sensitivity`; one step per crop for
  the portfolio kernel) at 50 000 x 60 x 32 (`WorkBudgetExceeded`), so one request cannot allocate without bound in any
  front door (WASM, Tauri, server, bench). `rngMode`, `gcmWeighting`, `insuranceType` and `ssp` are enums: a typo is a
  deserialisation error, not a silent default; unknown keys are still ignored (forward compatibility).

## 5. Hotar Canopy (`canopy/`)

A mechanistic daily canopy-photosynthesis and crop-growth model in Rust grounded in peer-reviewed crop ecophysiology
(Goudriaan & van Laar 1994; Spitters 1986; Boons-Prins et al. 1993; Ritchie 1972; Feddes et al. 1978; Blum 1998):
phenology with vernalisation and photoperiod, canopy photosynthesis by 3-point Gaussian integration over the day and
canopy depth (sunlit and shaded leaves, direct and diffuse PAR), maintenance respiration, assimilate conversion and
partitioning, pre-anthesis stem soluble-carbohydrate remobilisation during grain fill (26 % for winter crops, 16 % for
spring crops), flowering heat sterility (`DVS 0.85..1.30`) and terminal heat senescence, leaf age classes, root growth,
and a two-layer water balance with SCS curve-number runoff, finite gravitational drainage, and root-zone aeration /
waterlogging stress (`rfos`). All 9 arable crops (`wheat`, `maize`, `barley`, `sunflower`, `soybean`, `sorghum`, `pea`,
`millet`, `rapeseed`) are parameterised. In the walk-forward backtest (`docs/BACKTEST.md`), `hotar-canopy` outperforms
`hotar-fao56` across all 502 county-years (`0.371` vs `0.358`), and the stacked biophysical-statistical model
`hotar-hybrid` reaches an end-of-season skill of `0.465` [0.338, 0.579] and an in-season skill of `0.467`
[0.345, 0.584] on all crops (year-cluster bootstrap 95 % CIs). These are diagnostic: pre-season skill is ~0 for every
model and the trend baseline has the lower fair CRPS before the season starts (see `docs/BACKTEST.md`).

## 6. Benchmark (`hotar-bench`)

Hotar's walk-forward yield and income benchmark harness: strict no-leakage protocol (tested), baselines, crop models
as trend + simulated anomaly, CRPS, interval coverage and Brier scores. See `docs/BACKTEST.md`.

## 3. Parameters (C11 `quant_params.json`)

Read by the server from `apps/web/public/data/quant_params.json` (or `HOTAR_QUANT_PARAMS`), passed as the 5th argument of
`quantSimulate` in WASM (the browser adapter fetches `/data/quant_params.json`), or inline as `params.quantParams` in
`POST /api/stress`. Missing file or crops fall back to literature defaults (FAO GIEWS / World Bank Pink Sheet: annual
log-price volatility 20-26 %, reversion 0.5-0.55 /yr, yield-price correlation −0.2…−0.3). Additions to C11 (all optional):
`inputs.vol`, `inputs.realDrift`, `inputs.jumpPersistence`, and per crop `draws` (`{vol: [...], reversion: [...]}`: bootstrap
replicates of the parameters, §2.10; absent = point estimates).

## 4. Calibration report (`validate.rs`)

`validate(farm, observed, opts)` (WASM `validate`, `POST /api/validate`) simulates each crop every year and compares with the
C5 county yields: Pearson `r`, RMSE and bias (simulated − observed, t/ha), `calib` = mean observed / mean simulated
(informational) and the `[year, observed, simulated]` pairs. It never changes `meta.calib`.

## References

* Allen, R.G., Pereira, L.S., Raes, D., Smith, M. (1998) *Crop evapotranspiration*, FAO Irrigation and Drainage Paper 56.
* Doorenbos, J., Kassam, A.H. (1979) *Yield response to water*, FAO Irrigation and Drainage Paper 33.
* Politis, D.N., Romano, J.P. (1994) The stationary bootstrap. *J. Am. Stat. Assoc.* 89, 1303-1313.
* Schlenker, W., Roberts, M.J. (2009) Nonlinear temperature effects indicate severe damages to U.S. crop yields under climate
  change. *PNAS* 106, 15594-15598.
* Ainsworth, E.A., Long, S.P. (2005) What have we learned from 15 years of free-air CO₂ enrichment (FACE)? *New Phytologist* 165, 351-372.
* Long, S.P., Ainsworth, E.A., Leakey, A.D.B., Nösberger, J., Ort, D.R. (2006) Food for thought: lower-than-expected crop yield
  stimulation with rising CO₂ concentrations. *Science* 312, 1918-1921.
* Leakey, A.D.B. (2009) Rising atmospheric CO₂ concentration and the future of C4 crops for food and fuel. *Proc. R. Soc. B* 276, 2333-2343.
* Demarta, S., McNeil, A.J. (2005) The t copula and related copulas. *Int. Stat. Review* 73, 111-129.
* Meinshausen, M. et al. (2020) The shared socio-economic pathway (SSP) greenhouse gas concentrations and their extensions to
  2500. *Geosci. Model Dev.* 13, 3571-3605.
* Marsaglia, G., Tsang, W.W. (2000) A simple method for generating gamma variables. *ACM TOMS* 26, 363-372.
* IPCC (2021) *Climate Change 2021: The Physical Science Basis*, WG1 Summary for Policymakers, Table SPM.1.
* Tebaldi, C., Arblaster, J.M. (2014) Pattern scaling: its strengths and limitations. *Climatic Change* 122, 459-471.
* Meehl, G.A. et al. (2020) Context for interpreting equilibrium climate sensitivity and transient climate response from the
  CMIP6 Earth system models. *Sci. Adv.* 6, eaba1981.
* Hausfather, Z., Marvel, K., Schmidt, G.A., Nielsen-Gammon, J.W., Zelinka, M. (2022) Climate simulations: recognize the
  'hot model' problem. *Nature* 605, 26-29.
* Marra, M.C., Schurle, B.W. (1994) Kansas wheat yield risk measures and aggregation. *J. Agric. Resour. Econ.* 19, 69-77.
* Coble, K.H., Dismukes, R., Thomas, S. (2007) Policy implications of crop yield and revenue variability at differing levels
  of disaggregation. AAEA annual meeting paper.
* Coble, K.H. et al. (2010) *Review of the Premium Rating Methodology for the Federal Crop Insurance Program* (USDA RMA).
* Teutschbein, C., Seibert, J. (2012) Bias correction of regional climate model simulations for hydrological climate-change
  impact studies. *J. Hydrol.* 456-457, 12-29.
* Shapley, L.S. (1953) A value for n-person games. *Contributions to the Theory of Games* II, 307-317.
* Cochran, W.G. (1977) *Sampling Techniques*, 3rd ed. Wiley (stratified sampling, ch. 5).
* Kendall, M.G. (1954) Note on bias in the estimation of autocorrelation. *Biometrika* 41, 403-404.
* Andrews, D.W.K. (1993) Exactly median-unbiased estimation of first order autoregressive/unit root models. *Econometrica* 61, 139-165.
* World Bank (2026) Commodity Markets: Pink Sheet historical data (annual). CC BY 4.0.
* Byrne, M.P., O'Gorman, P.A. (2018) Trends in continental temperature and humidity directly linked to ocean warming.
  *PNAS* 115, 4863-4868.
* Shroyer, J.P., Mikesell, M.E., Paulsen, G.M. (1995) Spring freeze injury to Kansas wheat. K-State Research and
  Extension C-646.
* Rockafellar, R.T., Uryasev, S. (2000) Optimization of conditional value-at-risk. *J. Risk* 2, 21-42.
* Powell, W.B. (2011) *Approximate Dynamic Programming*, 2nd ed. Wiley.
