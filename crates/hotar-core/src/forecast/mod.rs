//! Walk-forward yield forecast models: a trend baseline and the cross-region Empirical-Bayes ridge hybrid.
//!
//! These are the models of the Hotar benchmark (`hotar-bench`, `docs/BACKTEST.md`), kept as pure functions of their
//! inputs so that the benchmark scores exactly the code that can ship:
//!
//! * [`trend`]: the linear trend of the last 15 years, its relative residuals, predictive-spread inflation;
//! * [`features`]: the five causal biophysical diagnostics of one simulated season, in-season weather splicing,
//!   MODIS NDVI windows, the observed warming trend;
//! * [`conformal`]: small ridge solvers and the exact leave-one-out (Allen PRESS) conformal residuals;
//! * [`hybrid`]: [`hybrid::forecast_hybrid`], the one narrow entry point: target series + peer series + year + task
//!   in, ensemble out. It reads nothing but those arguments (no globals, no I/O), and only the observed yields of
//!   years before the forecast year, weather of years before it (plus the target year's weather up to the cutoff for
//!   the in-season task, or the whole year for the end-of-season diagnostic).
//!
//! **Status:** backtested (`docs/BACKTEST.md`); the app's harvest outlook shows its output, precomputed per region by
//! `hotar-outlook` (`crates/hotar-bench/src/bin/hotar-outlook.rs`, `docs/OUTLOOK.md`). On the pre-season task it has no
//! skill over the trend (the interval of its skill contains zero): its value is in-season and at the end of the season.

pub mod climate;
pub mod conformal;
pub mod features;
pub mod hybrid;
pub mod seasonal;
pub mod trend;

pub use climate::{AnalogParams, ClimateIndices};
pub use features::{
    extract_features, in_season_cutoff, ndvi_up_to, splice_farm, warming_slope, BioFeatures,
    NDVI_COMPOSITE_SPAN,
};
pub use hybrid::{
    forecast_hybrid, ComputeFeatures, FeatureSource, ForecastTask, HybridParams, Query, Series,
};
pub use seasonal::SeasonalForecast;
pub use trend::{fit_trend, inflation, trend_forecast, widen, Forecast, Trend, TREND_WINDOW};
