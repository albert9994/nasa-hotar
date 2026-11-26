"""
M12 (Contract C11): calibrate the quant engine's market model on MEASURED series
(`pipeline/quant/data/pinksheet_annual.json`, World Bank Pink Sheet, real 2010 dollars) and on the
county yields of `validation/*.json` -> `apps/web/public/data/quant_params.json`.

Method (per crop; window 1990-2025 clipped to the years the crop's own Pink Sheet series cover, so barley and
sorghum, which the World Bank stopped publishing after 2020, end in 2020):
* log real price y_t; the secular real trend and the AR(1) are fitted JOINTLY by OLS on [1, t, y_{t-1}] (detrending
  first and fitting the AR(1) on the residual biases phi downward and defeats the intercept-only correction), with a
  mean-unbiased phi (the simulated expectation of the raw estimate at this sample size is inverted, Kendall 1954 /
  Andrews 1993; the first-order analytic correction (2 + 4 phi) / n leaves a bias of -0.03...-0.07 at n = 36);
  OU speed kappa = -ln phi_c and sigma = innov_sd / sqrt((1 - phi_c^2) / (2 kappa)) (exact OU discretisation, as the
  engine uses);
* parameter uncertainty: a joint stationary block bootstrap (B = 200, mean block 3 years) of the AR(1) innovations
  re-simulates and re-fits every crop with the SAME resampled years (so the cross-crop dependence of the estimation
  error is kept) -> `crops.<c>.draws = {vol: [...], reversion: [...]}`, one (vol, reversion) pair per replicate and
  95 % intervals in `fit`. The engine draws one replicate per Monte-Carlo path (`quant/worlds.rs`);
* cross-crop correlations = correlations of the AR(1) residuals (the engine's copula shocks);
* yield-price correlation (natural hedge) = corr(price residual, detrended regional yield anomaly), shrunk
  toward the literature prior -0.25 with weight n / (n + 10) (no hard clamps);
* input costs: index = 0.55 + 0.35 fertiliser (geometric mean of urea, DAP, potash) + 0.10 crude oil, each
  relative to its window mean (typical cost shares of a grain farm's operating costs, USDA ERS cost-and-
  returns); joint trend + AR(1) of the log index -> jump persistence; residuals above mean + 1.5 sd are the jumps
  (probability, mean size), the rest the diffusion volatility; `priceCorr` = corr(cost residual, maize
  residual) couples fertiliser spikes to grain spikes (2008, 2022);
* inflation drift = geometric mean growth of the MUV deflator 2000-2025;
* proxies where the Pink Sheet has no series (documented in `proxies`): sunflower = 1/2 soybeans + 1/2
  soybean oil, pea = 1/2 wheat HRW + 1/2 soybeans, millet = sorghum (log averages), each with its own basis noise
  (correlation 0.85 with its basket, volatility / 0.85);
* input-cost mean reversion `reversion` = -ln(phi) of the cost index AR(1) (the engine simulates log costs as OU);
* market state: `lastDev` = ln(last nominal price / mean of the nominal prices from 2016 to that year), `lastYear` = its
  year. The engine starts year 1 of every path there instead of in the stationary law: ignoring today's price made
  the 1-year price forecast 40 % worse than no change (`pipeline/experiments/price_reversion.py`).

Run:  python -m pipeline.quant.calibrate
"""

from __future__ import annotations

import json
import math
import random
import sys
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
if __package__ in (None, ""):
    sys.path.insert(0, str(ROOT))

from pipeline.common import atomic_write_json  # noqa: E402  (durable atomic writer shared by the pipeline)

DATA = Path(__file__).resolve().parent / "data" / "pinksheet_annual.json"
VALIDATION_DIR = ROOT / "apps" / "web" / "public" / "data" / "validation"
OUT_PATH = ROOT / "apps" / "web" / "public" / "data" / "quant_params.json"
# the product's farms; the expanded benchmark counties (`ro_<county>`, pipeline/romania) widen the backtest but would
# tilt the yield-price link towards Romania, so they do not enter the calibration
CALIBRATION_FARMS = ("baragan", "dolj", "teleorman", "vaslui", "iowa", "kansas")

FROM, TO = 1990, 2025
PRIOR_YIELD_CORR, PRIOR_WEIGHT = -0.25, 10.0
# parameter-uncertainty bootstrap
BOOT_B, BOOT_MEAN_BLOCK, BOOT_SEED = 200, 3.0, 20260106
# phi <= 0.95 <=> kappa >= 0.051: the engine's own floor of the reversion speed (kappa >= 0.05)
PHI_MIN, PHI_MAX = 0.02, 0.95

# crop -> list of (Pink Sheet series, weight) averaged in logs
CROP_SERIES: dict[str, list[tuple[str, float]]] = {
    "maize": [("Maize", 1.0)],
    "wheat": [("Wheat, US HRW", 1.0)],
    "soybean": [("Soybeans", 1.0)],
    "barley": [("Barley", 1.0)],
    "sorghum": [("Sorghum", 1.0)],
    "sunflower": [("Soybeans", 0.5), ("Soybean oil", 0.5)],
    "pea": [("Wheat, US HRW", 0.5), ("Soybeans", 0.5)],
    "millet": [("Sorghum", 1.0)],
    "rapeseed": [("Soybean oil", 0.55), ("Palm oil", 0.25), ("Soybeans", 0.20)],
}
# Proxy crops are a basket of measured series plus their own basis: corr(proxy, basket) = BASIS_CORR (assumed), which
# keeps the correlation matrix strictly positive definite (millet = sorghum gave a correlation of exactly 1).
BASIS_CORR = 0.85
PROXIES = {
    "sunflower": "1/2 soybeans + 1/2 soybean oil (log)",
    "pea": "1/2 wheat HRW + 1/2 soybeans (log)",
    "millet": "sorghum",
    "rapeseed": "0.55 soybean oil + 0.25 palm oil + 0.20 soybeans (log)",
}
# $/t long-run nominal anchors where no series exists (farm packs override prices anyway)
# (barley: the Pink Sheet series is Canadian feed barley and stops in 2020, far below EU feed barley prices)
PRICE_ANCHOR = {"sunflower": 480.0, "pea": 300.0, "millet": 220.0, "barley": 200.0, "rapeseed": 520.0}


def mean(xs: list[float]) -> float:
    return sum(xs) / len(xs) if xs else 0.0


def sd(xs: list[float]) -> float:
    if len(xs) < 2:
        return 0.0
    m = mean(xs)
    return math.sqrt(sum((x - m) ** 2 for x in xs) / (len(xs) - 1))


def pearson(xs: list[float], ys: list[float]) -> float:
    n = min(len(xs), len(ys))
    if n < 3:
        return 0.0
    mx, my = mean(xs[:n]), mean(ys[:n])
    num = sum((xs[i] - mx) * (ys[i] - my) for i in range(n))
    dx = math.sqrt(sum((xs[i] - mx) ** 2 for i in range(n)))
    dy = math.sqrt(sum((ys[i] - my) ** 2 for i in range(n)))
    return num / (dx * dy) if dx > 1e-12 and dy > 1e-12 else 0.0


def detrend(ys: list[float]) -> list[float]:
    n = len(ys)
    t = [i - (n - 1) / 2 for i in range(n)]
    my = mean(ys)
    stt = sum(x * x for x in t)
    b = sum(t[i] * (ys[i] - my) for i in range(n)) / stt if stt else 0.0
    return [ys[i] - my - b * t[i] for i in range(n)]


def slope(ys: list[float]) -> float:
    n = len(ys)
    t = [i - (n - 1) / 2 for i in range(n)]
    stt = sum(x * x for x in t)
    my = mean(ys)
    return sum(t[i] * (ys[i] - my) for i in range(n)) / stt if stt else 0.0


def ar1(x: list[float]) -> tuple[float, list[float]]:
    """LEGACY detrend-then-fit: OLS AR(1) with intercept + Kendall bias correction on an already detrended series.
    Returns (phi_c, residuals aligned to x[1:]). Kept as the reference the joint fit is compared with in the tests."""
    a, b = x[:-1], x[1:]
    ma, mb = mean(a), mean(b)
    saa = sum((v - ma) ** 2 for v in a)
    phi = sum((a[i] - ma) * (b[i] - mb) for i in range(len(a))) / saa if saa else 0.0
    res = [b[i] - mb - phi * (a[i] - ma) for i in range(len(a))]
    n = len(x)
    phi_c = min(PHI_MAX, max(PHI_MIN, phi + (1 + 3 * phi) / n))
    return phi_c, res


def _solve3(m: list[list[float]], v: list[float]) -> list[float]:
    """Solves the 3x3 system m x = v (Gaussian elimination with partial pivoting)."""
    a = [row[:] + [v[i]] for i, row in enumerate(m)]
    for c in range(3):
        p = max(range(c, 3), key=lambda r: abs(a[r][c]))
        if abs(a[p][c]) < 1e-12:
            raise ValueError("singular normal equations (constant series?)")
        a[c], a[p] = a[p], a[c]
        for r in range(c + 1, 3):
            f = a[r][c] / a[c][c]
            for k in range(c, 4):
                a[r][k] -= f * a[c][k]
    x = [0.0] * 3
    for r in (2, 1, 0):
        x[r] = (a[r][3] - sum(a[r][k] * x[k] for k in range(r + 1, 3))) / a[r][r]
    return x


@dataclass
class TrendAr1:
    """Joint fit y_t = a + b t + x_t, x_t = phi x_{t-1} + e_t (t centred on the sample)."""

    n: int
    phi_raw: float  # OLS coefficient of y_{t-1}
    phi: float  # mean-unbiased (simulation-inverted), clipped to [PHI_MIN, PHI_MAX]
    innov_sd: float  # sd of e_t (residual sum of squares / (n - 1 - 3))
    trend: float  # b, log-price change per year
    level: float  # a at the sample centre
    resid: list[float]  # OLS residuals, aligned to y[1:]


def _raw_phi(y: list[float]) -> float:
    """OLS coefficient of y_{t-1} in y_t ~ 1 + t + y_{t-1} (Frisch-Waugh: both partialled on [1, t])."""
    m = len(y) - 1
    tc = [(t + 1) - (m + 1) / 2 for t in range(m)]
    stt = sum(t * t for t in tc)

    def partial(v: list[float]) -> list[float]:
        mv = sum(v) / m
        b = sum(tc[i] * v[i] for i in range(m)) / stt
        return [v[i] - mv - b * tc[i] for i in range(m)]

    lag, cur = partial(y[:-1]), partial(y[1:])
    den = sum(v * v for v in lag)
    return sum(lag[i] * cur[i] for i in range(m)) / den if den > 0 else 0.0


# true phi -> E[raw OLS phi] of the trend + AR(1) regression at sample size n, by Monte Carlo with common random
# numbers (the OLS estimator is invariant to trend, level and innovation scale, so unit-variance zero-trend
# simulations are exact). Inverting this curve is the mean-unbiased estimator of Andrews (1993) /
# Kendall (1954); the first-order analytic correction (2 + 4 phi) / n still leaves -0.03...-0.07 at phi 0.5-0.85, n 36.
_BIAS_GRID = (0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.85, 0.9, 0.95, 0.98)
_BIAS_SIMS = 1500
_BIAS_TABLES: dict[int, list[float]] = {}


def _bias_table(n: int) -> list[float]:
    if n not in _BIAS_TABLES:
        rng = random.Random(0xB1A5 + n)
        z = [[rng.gauss(0.0, 1.0) for _ in range(n)] for _ in range(_BIAS_SIMS)]
        table = []
        for phi in _BIAS_GRID:
            acc = 0.0
            s0 = 1.0 / math.sqrt(1.0 - phi * phi)
            for zk in z:
                x = zk[0] * s0
                y = [x]
                for t in range(1, n):
                    x = phi * x + zk[t]
                    y.append(x)
                acc += _raw_phi(y)
            table.append(acc / _BIAS_SIMS)
        _BIAS_TABLES[n] = table
    return _BIAS_TABLES[n]


def unbiased_phi(phi_raw: float, n: int) -> float:
    """The true phi whose expected raw estimate at sample size n equals `phi_raw` (linear interpolation of the
    simulated curve), clipped to [PHI_MIN, PHI_MAX]."""
    tab = _bias_table(n)
    if phi_raw <= tab[0]:
        return PHI_MIN
    if phi_raw >= tab[-1]:
        return PHI_MAX
    for i in range(1, len(tab)):
        if phi_raw <= tab[i]:
            f = (phi_raw - tab[i - 1]) / (tab[i] - tab[i - 1])
            phi = _BIAS_GRID[i - 1] + f * (_BIAS_GRID[i] - _BIAS_GRID[i - 1])
            return min(PHI_MAX, max(PHI_MIN, phi))
    return PHI_MAX


def fit_trend_ar1(y: list[float]) -> TrendAr1:
    """OLS of y_t on [1, t, y_{t-1}] (t centred) with a simulation-inverted, mean-unbiased phi.

    With y_t = c + d t + phi y_{t-1} + e_t the level process mu_t = a + b t has b = d / (1 - phi); only
    (phi, innov_sd) enter the OU engine, the trend is reported.
    """
    n = len(y)
    if n < 8:
        raise ValueError(f"need at least 8 observations for a trend + AR(1) fit, got {n}")
    m = n - 1
    tc = [(t + 1) - (m + 1) / 2 for t in range(m)]  # centred time of y[1:]
    lag, cur = y[:-1], y[1:]
    rows = [(1.0, tc[i], lag[i]) for i in range(m)]
    xtx = [[sum(r[i] * r[j] for r in rows) for j in range(3)] for i in range(3)]
    xty = [sum(rows[k][i] * cur[k] for k in range(m)) for i in range(3)]
    c, d, phi_raw = _solve3(xtx, xty)
    resid = [cur[k] - (c + d * tc[k] + phi_raw * lag[k]) for k in range(m)]
    innov_sd = math.sqrt(sum(r * r for r in resid) / max(1, m - 3))
    phi = unbiased_phi(phi_raw, n)
    b_trend = d / (1 - phi_raw) if abs(1 - phi_raw) > 1e-9 else 0.0
    return TrendAr1(n=n, phi_raw=phi_raw, phi=phi, innov_sd=innov_sd, trend=b_trend, level=c / (1 - phi_raw), resid=resid)


def ou_from_innov(phi: float, innov: float) -> tuple[float, float]:
    """(sigma, kappa) of the OU process whose exact discretisation is the AR(1) with coefficient phi and innovation
    sd `innov`."""
    kappa = -math.log(phi)
    sigma = innov / math.sqrt((1 - phi * phi) / (2 * kappa))
    return sigma, kappa


def ou_from_ar1(phi: float, res: list[float]) -> tuple[float, float]:
    """(sigma, kappa) of the OU process whose exact discretisation is this AR(1)."""
    return ou_from_innov(phi, sd(res))


def stationary_block_years(rng: random.Random, pool: list[int], length: int, mean_block: float) -> list[int]:
    """Circular stationary bootstrap (Politis & Romano 1994) of `length` calendar years drawn from `pool`."""
    p_new = 1.0 / max(1.0, mean_block)
    n = len(pool)
    out: list[int] = []
    cur = rng.randrange(n)
    out.append(pool[cur])
    while len(out) < length:
        cur = rng.randrange(n) if rng.random() < p_new else (cur + 1) % n
        out.append(pool[cur])
    return out


def bootstrap_draws(
    fits: dict[str, TrendAr1],
    years: dict[str, list[int]],
    b: int = BOOT_B,
    mean_block: float = BOOT_MEAN_BLOCK,
    seed: int = BOOT_SEED,
) -> dict[str, list[tuple[float, float, float]]]:
    """Joint residual block bootstrap of the trend + AR(1) fits.

    Every replicate resamples calendar years once (stationary blocks over the union of the crops' residual years) and
    every crop rebuilds its own residual sequence from them (years it does not have are skipped), re-simulates
    y* = trend + AR(1)(phi_c, resampled centred residuals) and re-fits with the SAME estimator (joint OLS + bias
    correction). Returns, per crop, `b` tuples (phi*, vol*, reversion*) with vol = OU sigma, reversion = kappa.
    """
    rng = random.Random(seed)
    resid_by_year: dict[str, dict[int, float]] = {}
    for c, f in fits.items():
        r = f.resid
        mu = mean(r)
        scale = math.sqrt(len(r) / max(1, len(r) - 3))
        resid_by_year[c] = {y: (v - mu) * scale for y, v in zip(years[c][1:], r)}
    pool = sorted({y for d in resid_by_year.values() for y in d})
    longest = max(len(d) for d in resid_by_year.values())
    out: dict[str, list[tuple[float, float, float]]] = {c: [] for c in fits}
    for _ in range(b):
        seq = stationary_block_years(rng, pool, 4 * longest, mean_block)
        z0 = rng.gauss(0.0, 1.0)  # shared initial shock: crops on the same series get identical replicates
        for c, f in fits.items():
            have = resid_by_year[c]
            m = f.n - 1
            e = [have[y] for y in seq if y in have][:m]
            while len(e) < m:  # pathological (very short crop windows): top up from its own pool
                e.append(have[rng.choice(list(have))])
            # x_0: the sample's first deviation from the fitted level/trend is unknown after the joint fit; start the
            # re-simulation in the stationary law (innov_sd / sqrt(1 - phi^2)) like the model assumes
            sd_x = f.innov_sd / math.sqrt(max(1e-6, 1 - f.phi * f.phi))
            x = sd_x * z0
            y_star = []
            for t in range(m + 1):
                if t > 0:
                    x = f.phi * x + e[t - 1]
                y_star.append(f.trend * (t - m / 2) + x)
            g = fit_trend_ar1(y_star)
            sigma, kappa = ou_from_innov(g.phi, g.innov_sd)
            out[c].append((g.phi, sigma, kappa))
    return out


def quantile(xs: list[float], q: float) -> float:
    s = sorted(xs)
    if not s:
        return 0.0
    pos = q * (len(s) - 1)
    lo = int(math.floor(pos))
    hi = min(len(s) - 1, lo + 1)
    return s[lo] + (pos - lo) * (s[hi] - s[lo])


def load_series() -> dict:
    return json.loads(DATA.read_text(encoding="utf-8"))


def series_last_year(doc: dict, parts: list[tuple[str, float]], kind: str = "real") -> int:
    """Last year (<= TO) in which EVERY Pink Sheet series of the crop has a positive value (per-crop end year: barley
    and sorghum stop in 2020, everything else runs to 2025). Raises when a series is missing altogether."""
    last = TO
    for name, _ in parts:
        by_year = doc[kind].get(name)
        if not by_year:
            raise ValueError(f"Pink Sheet series {name!r} is missing from pinksheet_annual.json")
        ys = [int(y) for y, v in by_year.items() if v and v > 0 and FROM <= int(y) <= TO]
        if not ys:
            raise ValueError(f"Pink Sheet series {name!r} has no values in {FROM}-{TO}")
        last = min(last, max(ys))
    return last


def log_series(doc: dict, parts: list[tuple[str, float]], kind: str = "real") -> dict[int, float]:
    """Weighted log of the crop's series over FROM..its own last year (see `series_last_year`)."""
    out: dict[int, float] = {}
    end = series_last_year(doc, parts, kind)
    for y in range(FROM, end + 1):
        vals = []
        for name, w in parts:
            v = doc[kind].get(name, {}).get(str(y))
            if v is None or v <= 0:
                break
            vals.append(w * math.log(v))
        else:
            out[y] = sum(vals)
    return out


def contiguous_years(crop: str, ls: dict[int, float]) -> list[int]:
    """The sorted years of a log-price series, which must be gap-free: the AR(1) regresses on the previous year."""
    years = sorted(ls)
    if len(years) < 20:
        raise ValueError(f"{crop}: only {len(years)} usable years, need >= 20")
    if years != list(range(years[0], years[-1] + 1)):
        gaps = sorted(set(range(years[0], years[-1] + 1)) - set(years))
        raise ValueError(f"{crop}: gaps in the Pink Sheet series at {gaps}")
    return years


def regional_yield_anomalies() -> dict[str, dict[int, float]]:
    """Detrended relative county-yield anomalies averaged over the product farms (`CALIBRATION_FARMS`), per crop and
    year."""
    acc: dict[str, dict[int, list[float]]] = {}
    for f in sorted(VALIDATION_DIR.glob("*.json")):
        if f.stem not in CALIBRATION_FARMS:
            continue
        data = json.loads(f.read_text(encoding="utf-8"))
        for crop, c in data.get("crops", {}).items():
            pts = sorted((int(y), v) for y, v in c.get("years", {}).items() if v and v > 0 and FROM <= int(y) <= TO)
            if len(pts) < 10:
                continue
            ys = [v for _, v in pts]
            m = mean(ys)
            res = detrend(ys)
            for (y, _), r in zip(pts, res):
                acc.setdefault(crop, {}).setdefault(y, []).append(r / m)
    return {c: {y: mean(v) for y, v in by.items()} for c, by in acc.items()}


def calibrate() -> dict:
    doc = load_series()
    yields = regional_yield_anomalies()
    crops: dict[str, dict] = {}
    resid: dict[str, dict[int, float]] = {}
    fit: dict[str, dict] = {}
    trend_fits: dict[str, TrendAr1] = {}
    fit_years: dict[str, list[int]] = {}
    for crop, parts in CROP_SERIES.items():
        ls = log_series(doc, parts)
        years = contiguous_years(crop, ls)
        f = fit_trend_ar1([ls[y] for y in years])
        trend_fits[crop], fit_years[crop] = f, years
        sigma, kappa = ou_from_innov(f.phi, f.innov_sd)
        resid[crop] = dict(zip(years[1:], f.resid))
        nom = log_series(doc, parts, "nominal")
        recent = [math.exp(nom[y]) for y in range(2016, years[-1] + 1) if y in nom]
        price_mean = round(mean(recent), 1) if crop not in PRICE_ANCHOR and recent else PRICE_ANCHOR.get(crop, 200.0)
        # natural hedge: price residual vs detrended regional yield anomaly, shrunk toward the prior
        ya = yields.get(crop, {})
        common = [y for y in years[1:] if y in ya]
        r = pearson([resid[crop][y] for y in common], [ya[y] for y in common]) if len(common) >= 8 else 0.0
        n = len(common) if len(common) >= 8 else 0
        ycorr = (n * r + PRIOR_WEIGHT * PRIOR_YIELD_CORR) / (n + PRIOR_WEIGHT)
        crops[crop] = {
            "priceMean": price_mean,
            "vol": round(sigma, 3),
            "reversion": round(kappa, 3),
            "yieldCorr": round(ycorr, 3),
        }
        # where the market stood at the end of the data, relative to the same ten-year mean (unit-free, so it also
        # applies to anchored and farm-specific price levels): the engine starts year 1 from it
        if recent and years[-1] in nom:
            crops[crop]["lastDev"] = round(nom[years[-1]] - math.log(mean(recent)), 4)
            crops[crop]["lastYear"] = years[-1]
        fit[crop] = {"years": f"{years[0]}-{years[-1]}", "firstYear": years[0], "lastYear": years[-1],
                     "n": len(years), "phi": round(f.phi, 3), "phiRaw": round(f.phi_raw, 3),
                     "trendPerYear": round(f.trend, 4),
                     "yieldCorrRaw": round(r, 3), "yieldCorrN": n}

    # parameter uncertainty: one joint block bootstrap for all crops (the same resampled years for every crop)
    boot = bootstrap_draws(trend_fits, fit_years)
    for crop, reps in boot.items():
        # a proxy crop carries its own basis noise: vol_proxy = vol_basket / BASIS_CORR (as for the point estimate)
        vs = [v / BASIS_CORR if crop in PROXIES else v for _, v, _ in reps]
        ks = [k for _, _, k in reps]
        crops[crop]["draws"] = {"vol": [round(v, 3) for v in vs], "reversion": [round(k, 3) for k in ks]}
        fit[crop]["phiCi95"] = [round(quantile([p for p, _, _ in reps], q), 3) for q in (0.025, 0.975)]
        fit[crop]["reversionCi95"] = [round(quantile(ks, q), 3) for q in (0.025, 0.975)]
        fit[crop]["volCi95"] = [round(quantile(vs, q), 3) for q in (0.025, 0.975)]
    crops["fallow"] = {"priceMean": 0.0, "vol": 0.0, "reversion": 1.0, "yieldCorr": 0.0}

    keys = list(CROP_SERIES)
    price_corr = {}
    for i, a in enumerate(keys):
        for b in keys[i + 1:]:
            common = sorted(set(resid[a]) & set(resid[b]))
            r = pearson([resid[a][y] for y in common], [resid[b][y] for y in common])
            # each proxy carries its own basis noise: correlations with it shrink by BASIS_CORR
            r *= (BASIS_CORR if a in PROXIES else 1.0) * (BASIS_CORR if b in PROXIES else 1.0)
            price_corr[f"{a}|{b}"] = round(r, 3)
    for c in PROXIES:
        # the basis adds variance: vol_proxy = vol_basket / BASIS_CORR
        crops[c]["vol"] = round(crops[c]["vol"] / BASIS_CORR, 3)

    # input-cost index
    def rel(name: str) -> dict[int, float]:
        s = {y: doc["real"][name].get(str(y)) for y in range(FROM, TO + 1)}
        s = {y: v for y, v in s.items() if v and v > 0}
        m = mean(list(s.values()))
        return {y: v / m for y, v in s.items()}

    urea, dap, kcl, oil = rel("Urea"), rel("DAP"), rel("Potassium chloride"), rel("Crude oil, average")
    cyears = sorted(set(urea) & set(dap) & set(kcl) & set(oil))
    fert = {y: (urea[y] * dap[y] * kcl[y]) ** (1 / 3) for y in cyears}
    idx = {y: 0.55 + 0.35 * fert[y] + 0.10 * oil[y] for y in cyears}
    lc = [math.log(idx[y]) for y in cyears]
    cost_fit = fit_trend_ar1(lc)
    phi_c, res_c = cost_fit.phi, cost_fit.resid
    mu, s = mean(res_c), sd(res_c)
    jumps = [r for r in res_c if r > mu + 1.5 * s]
    calm = [r for r in res_c if r <= mu + 1.5 * s]
    c_res = dict(zip(cyears[1:], res_c))
    common = sorted(set(c_res) & set(resid["maize"]))
    cost_price_corr = pearson([c_res[y] for y in common], [resid["maize"][y] for y in common])
    muv = doc["real"]["MUV Index"]
    infl = (muv["2025"] / muv["2000"]) ** (1 / 25) - 1
    # real drift of costs over grain prices (cost-price squeeze), per year
    grain_slope = mean([slope([log_series(doc, CROP_SERIES[c])[y] for y in sorted(log_series(doc, CROP_SERIES[c]))])
                        for c in ("maize", "wheat", "soybean")])
    real_drift = slope(lc) - grain_slope

    inputs = {
        "drift": round(infl, 4),
        "vol": round(sd(calm), 3),
        "realDrift": round(max(-0.01, min(0.01, real_drift)), 4),
        "jumpProb": round(len(jumps) / len(res_c), 3),
        "jumpSize": round(mean([math.exp(r - mu) - 1 for r in jumps]), 3) if jumps else 0.0,
        "jumpPersistence": round(phi_c, 3),
        "reversion": round(-math.log(phi_c), 3),
        "priceCorr": round(cost_price_corr, 3),
        "note": (
            f"Index 0.55 + 0.35 fertiliser (urea, DAP, potash) + 0.10 crude oil, real, {cyears[0]}-{cyears[-1]}; "
            f"{len(jumps)} jump years (residual > mean + 1.5 sd) of {len(res_c)}; inflation = MUV 2000-2025."
        ),
    }
    return {
        "status": "measured",
        "source": (
            f"World Bank Pink Sheet annual real prices {FROM}-{TO} (per crop: up to the last year its own series covers; "
            f"{doc['updated']}, retrieved {doc['retrieved']}): "
            "joint trend + AR(1) log-price fit with a mean-unbiased phi -> OU vol / reversion, block-bootstrap parameter "
            "draws, residual correlations; "
            "yieldCorr from INS TEMPO / USDA NASS county yields (detrended), shrunk toward -0.25. "
            "See pipeline/quant/calibrate.py."
        ),
        "proxies": PROXIES,
        "bootstrap": {
            "B": BOOT_B,
            "meanBlockYears": BOOT_MEAN_BLOCK,
            "seed": BOOT_SEED,
            "method": "joint stationary block bootstrap of the trend + AR(1) innovations, same resampled years for "
                      "every crop, refitted with the same mean-unbiased estimator; draws[i] = (vol, reversion) of "
                      "replicate i (the engine draws one replicate per Monte-Carlo path)",
        },
        "fit": fit,
        "crops": crops,
        "priceCorr": price_corr,
        "inputs": inputs,
    }


def main() -> None:
    q = calibrate()
    atomic_write_json(OUT_PATH, q, indent=2)
    print(f"[M12] wrote {OUT_PATH.relative_to(ROOT)} (status {q['status']})")
    for c, p in q["crops"].items():
        if c == "fallow":
            continue
        f = q["fit"][c]
        print(f"  {c:<10} mean ${p['priceMean']:>6.1f}/t  vol {p['vol']:.3f}  kappa {p['reversion']:.3f}  "
              f"yieldCorr {p['yieldCorr']:+.3f} (raw {f['yieldCorrRaw']:+.2f}, n {f['yieldCorrN']})  {f['years']}")
    print("  inputs", q["inputs"])
    print("  priceCorr", {k: v for k, v in list(q["priceCorr"].items())[:8]})


if __name__ == "__main__":
    sys.exit(main())
