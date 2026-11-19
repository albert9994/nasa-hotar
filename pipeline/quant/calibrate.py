"""
M12 (Contract C11): calibrate the quant engine's market model on MEASURED series
(`pipeline/quant/data/pinksheet_annual.json`, World Bank Pink Sheet, real 2010 dollars) and on the
county yields of `validation/*.json` -> `apps/web/public/data/quant_params.json`.

Method (per crop, window 1990-2025 unless stated):
* log real price, linear trend removed (secular real decline), then AR(1) by OLS with the Kendall (1954)
  small-sample bias correction  phi_c = phi + (1 + 3 phi) / n;  OU speed kappa = -ln phi_c and
  sigma = sd(residual) / sqrt((1 - phi_c^2) / (2 kappa))  (exact OU discretisation, as the engine uses);
* cross-crop correlations = correlations of the AR(1) residuals (the engine's copula shocks);
* yield-price correlation (natural hedge) = corr(price residual, detrended regional yield anomaly), shrunk
  toward the literature prior -0.25 with weight n / (n + 10) (no hard clamps);
* input costs: index = 0.55 + 0.35 fertiliser (geometric mean of urea, DAP, potash) + 0.10 crude oil, each
  relative to its window mean (typical cost shares of a grain farm's operating costs, USDA ERS cost-and-
  returns); AR(1) of the log index -> jump persistence; residuals above mean + 1.5 sd are the jumps
  (probability, mean size), the rest the diffusion volatility; `priceCorr` = corr(cost residual, maize
  residual) couples fertiliser spikes to grain spikes (2008, 2022);
* inflation drift = geometric mean growth of the MUV deflator 2000-2025;
* proxies where the Pink Sheet has no series (documented in `proxies`): sunflower = 1/2 soybeans + 1/2
  soybean oil, pea = 1/2 wheat HRW + 1/2 soybeans, millet = sorghum (log averages), each with its own basis noise
  (correlation 0.85 with its basket, volatility / 0.85);
* input-cost mean reversion `reversion` = -ln(phi) of the cost index AR(1) (the engine simulates log costs as OU).

Run:  python -m pipeline.quant.calibrate
"""

from __future__ import annotations

import json
import math
import os
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
DATA = Path(__file__).resolve().parent / "data" / "pinksheet_annual.json"
VALIDATION_DIR = ROOT / "apps" / "web" / "public" / "data" / "validation"
OUT_PATH = ROOT / "apps" / "web" / "public" / "data" / "quant_params.json"

FROM, TO = 1990, 2025
PRIOR_YIELD_CORR, PRIOR_WEIGHT = -0.25, 10.0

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
    """OLS AR(1) with intercept + Kendall bias correction. Returns (phi_c, residuals aligned to x[1:])."""
    a, b = x[:-1], x[1:]
    ma, mb = mean(a), mean(b)
    saa = sum((v - ma) ** 2 for v in a)
    phi = sum((a[i] - ma) * (b[i] - mb) for i in range(len(a))) / saa if saa else 0.0
    res = [b[i] - mb - phi * (a[i] - ma) for i in range(len(a))]
    n = len(x)
    phi_c = min(0.97, max(0.02, phi + (1 + 3 * phi) / n))
    return phi_c, res


def ou_from_ar1(phi: float, res: list[float]) -> tuple[float, float]:
    """(sigma, kappa) of the OU process whose exact discretisation is this AR(1)."""
    kappa = -math.log(phi)
    innov = sd(res)
    sigma = innov / math.sqrt((1 - phi * phi) / (2 * kappa))
    return sigma, kappa


def load_series() -> dict:
    return json.loads(DATA.read_text(encoding="utf-8"))


def log_series(doc: dict, parts: list[tuple[str, float]], kind: str = "real") -> dict[int, float]:
    out: dict[int, float] = {}
    for y in range(FROM, TO + 1):
        vals = []
        for name, w in parts:
            v = doc[kind].get(name, {}).get(str(y))
            if v is None or v <= 0:
                break
            vals.append(w * math.log(v))
        else:
            out[y] = sum(vals)
    return out


def regional_yield_anomalies() -> dict[str, dict[int, float]]:
    """Detrended relative county-yield anomalies averaged over the validation farms, per crop and year."""
    acc: dict[str, dict[int, list[float]]] = {}
    for f in sorted(VALIDATION_DIR.glob("*.json")):
        if f.name == "summary.json":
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


def write_json_atomic(target: Path, data: dict) -> None:
    target.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=str(target.parent), suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            json.dump(data, fh, indent=2, ensure_ascii=False)
            fh.write("\n")
        os.replace(tmp, target)
    except Exception:
        if os.path.exists(tmp):
            os.unlink(tmp)
        raise


def calibrate() -> dict:
    doc = load_series()
    yields = regional_yield_anomalies()
    crops: dict[str, dict] = {}
    resid: dict[str, dict[int, float]] = {}
    fit: dict[str, dict] = {}
    for crop, parts in CROP_SERIES.items():
        ls = log_series(doc, parts)
        years = sorted(ls)
        x = detrend([ls[y] for y in years])
        phi, res = ar1(x)
        sigma, kappa = ou_from_ar1(phi, res)
        resid[crop] = dict(zip(years[1:], res))
        nom = log_series(doc, parts, "nominal")
        recent = [math.exp(nom[y]) for y in range(2016, TO + 1) if y in nom]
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
        fit[crop] = {"years": f"{years[0]}-{years[-1]}", "n": len(years), "phi": round(phi, 3),
                     "yieldCorrRaw": round(r, 3), "yieldCorrN": n}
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
    phi_c, res_c = ar1(detrend(lc))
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
            f"World Bank Pink Sheet annual real prices {FROM}-{TO} ({doc['updated']}, retrieved {doc['retrieved']}): "
            "detrended log-price AR(1) with Kendall bias correction -> OU vol / reversion, residual correlations; "
            "yieldCorr from INS TEMPO / USDA NASS county yields (detrended), shrunk toward -0.25. "
            "See pipeline/quant/calibrate.py."
        ),
        "proxies": PROXIES,
        "fit": fit,
        "crops": crops,
        "priceCorr": price_corr,
        "inputs": inputs,
    }


def main() -> None:
    q = calibrate()
    write_json_atomic(OUT_PATH, q)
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
