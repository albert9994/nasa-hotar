"""Experiment: how should the engine's annual crop-price model start and revert?

Question: the product's price paths (`hotar_core::quant::worlds`) are an OU in log real price toward the mean of the
last ten years (`priceMean`), with phi = exp(-kappa) from `pipeline/quant/calibrate.py`. When no live spot price is
passed, year 1 starts from the *stationary law* (today's price is ignored); with one, it starts from it. The monthly
TTM experiment found mean reversion worse than no change at 12 months. Which annual rule forecasts best?

Protocol (walk-forward, annual World Bank Pink Sheet real prices, `pipeline/quant/data/pinksheet_annual.json`): for
every origin year T-1 = 1994..2024 and horizon h in 1, 2, 3, 5, 10 (target T-1+h <= 2025), each rule sees log real
prices up to T-1 only. Scored on the absolute error of the log price (~ % error) and on the fair Gaussian CRPS of its
predictive distribution in log price, pooled over maize, HRW wheat, soybeans, barley and sorghum.

Rules (all parameters fitted on the trailing window 1960..T-1 of that crop, nothing from the future):
* ``no-change``: last price; spread = sd of past h-year log changes;
* ``bench-ar1``: the benchmark's AR(1) around a straight-line trend (1990..T-1), iterated h steps;
* ``engine-stationary``: the product today: the 10-year mean, spread = the OU stationary sd (today's price ignored);
* ``engine-spot``: OU from today's price toward the 10-year mean with the calibrated phi (bias-corrected, <= 0.95);
* ``ou-long-mean``: OU from today's price toward the mean of the whole trailing window (not the last ten years).

Run:  python -m pipeline.experiments.price_reversion   (writes docs/experiments/price_reversion.json)
"""

from __future__ import annotations

import json
import math
import sys
from pathlib import Path

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from pipeline.quant.calibrate import DATA, fit_trend_ar1

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "docs" / "experiments" / "price_reversion.json"
SERIES = {"maize": "Maize", "wheat": "Wheat, US HRW", "soybean": "Soybeans", "barley": "Barley", "sorghum": "Sorghum"}
HORIZONS = (1, 2, 3, 5, 10)
FIRST_ORIGIN, LAST_YEAR = 1994, 2025
MEAN_YEARS = 10  # priceMean = mean of the last ten years (calibrate.py: 2016-2025)


def _pdf(z: float) -> float:
    return math.exp(-0.5 * z * z) / math.sqrt(2 * math.pi)


def _cdf(z: float) -> float:
    return 0.5 * (1 + math.erf(z / math.sqrt(2)))


def crps_normal(mu: float, s: float, x: float) -> float:
    s = max(s, 1e-6)
    z = (x - mu) / s
    return s * (z * (2 * _cdf(z) - 1) + 2 * _pdf(z) - 1 / math.sqrt(math.pi))


def _mean(xs: list[float]) -> float:
    return sum(xs) / len(xs)


def _sd(xs: list[float]) -> float:
    m = _mean(xs)
    return math.sqrt(sum((x - m) ** 2 for x in xs) / max(1, len(xs) - 1))


def ou_forecast(x0: float, mu: float, phi: float, innov: float, h: int) -> tuple[float, float]:
    """Mean and sd of log price h years ahead of an AR(1) in log price around `mu` starting at `x0`."""
    m = mu + phi**h * (x0 - mu)
    var = innov**2 * sum(phi ** (2 * k) for k in range(h))
    return m, math.sqrt(var)


def bench_ar1(hist: dict[int, float], origin: int, h: int) -> tuple[float, float] | None:
    """`hotar-bench`'s PriceTable::forecast (linear trend 1990..origin + AR(1) of the residual), iterated."""
    pts = [(y, v) for y, v in sorted(hist.items()) if 1990 <= y <= origin]
    if len(pts) < 12:
        return None
    n = len(pts)
    mx, my = _mean([p[0] for p in pts]), _mean([p[1] for p in pts])
    b = sum((p[0] - mx) * (p[1] - my) for p in pts) / sum((p[0] - mx) ** 2 for p in pts)
    x = [p[1] - my - b * (p[0] - mx) for p in pts]
    xa, xb = x[:-1], x[1:]
    phi = min(0.98, max(0.0, sum(a * c for a, c in zip(xa, xb)) / max(1e-12, sum(a * a for a in xa))))
    res = [c - phi * a for a, c in zip(xa, xb)]
    sd = math.sqrt(sum(r * r for r in res) / max(1, n - 2))
    t = origin + h
    mean = my + b * (t - mx) + phi**h * x[-1]
    return mean, sd * math.sqrt(sum(phi ** (2 * k) for k in range(h)))


def forecasts(hist: dict[int, float], origin: int, h: int) -> dict[str, tuple[float, float]]:
    ys = [hist[y] for y in sorted(hist) if y <= origin]
    last = ys[-1]
    out: dict[str, tuple[float, float]] = {}
    changes = [ys[i + h] - ys[i] for i in range(len(ys) - h)]
    out["no-change"] = (last, math.sqrt(sum(c * c for c in changes) / len(changes)))
    b = bench_ar1(hist, origin, h)
    if b:
        out["bench-ar1"] = b
    f = fit_trend_ar1(ys[-36:])  # calibrate.py fits 1990-2025: 36 years
    phi, innov = f.phi, f.innov_sd
    mu10 = math.log(_mean([math.exp(v) for v in ys[-MEAN_YEARS:]]))
    stat = innov / math.sqrt(1 - phi * phi)
    out["engine-stationary"] = (mu10, stat)
    out["engine-spot"] = ou_forecast(last, mu10, phi, innov, h)
    out["ou-long-mean"] = ou_forecast(last, _mean(ys), phi, innov, h)
    k = kendall_phi(hist, origin)
    if k:
        out["ou-spot-kendall"] = ou_forecast(last, mu10, k[0], k[1], h)
    return out


def kendall_phi(hist: dict[int, float], origin: int) -> tuple[float, float] | None:
    """`hotar-bench`'s rule: AR(1) of the demeaned log price 1990..origin, Kendall's first-order bias correction
    phi + (1 + 3 phi) / n, clipped to [0.02, 0.95]; returns (phi, innovation sd)."""
    ys = [v for y, v in sorted(hist.items()) if 1990 <= y <= origin]
    n = len(ys)
    if n < 12:
        return None
    m = _mean(ys)
    x = [v - m for v in ys]
    xa, xb = x[:-1], x[1:]
    raw = sum(a * c for a, c in zip(xa, xb)) / max(1e-12, sum(a * a for a in xa))
    phi = min(0.95, max(0.02, raw + (1 + 3 * raw) / n))
    res = [c - raw * a for a, c in zip(xa, xb)]
    return phi, math.sqrt(sum(r * r for r in res) / max(1, n - 2))


def run() -> dict:
    doc = json.loads(DATA.read_text(encoding="utf-8"))
    acc: dict[str, dict[int, dict[str, list[float]]]] = {}
    for series in SERIES.values():
        hist = {int(y): math.log(v) for y, v in doc["real"][series].items() if v and v > 0}
        for origin in range(FIRST_ORIGIN, LAST_YEAR):
            for h in HORIZONS:
                target = origin + h
                if target not in hist or target > LAST_YEAR or origin not in hist:
                    continue
                for name, (m, s) in forecasts(hist, origin, h).items():
                    cell = acc.setdefault(name, {}).setdefault(h, {"ae": [], "crps": [], "in80": []})
                    x = hist[target]
                    cell["ae"].append(abs(x - m))
                    cell["crps"].append(crps_normal(m, s, x))
                    cell["in80"].append(1.0 if abs(x - m) <= 1.2816 * s else 0.0)
    table = {
        name: {
            str(h): {k: round(_mean(v), 4) for k, v in c.items()} | {"n": len(c["ae"])} for h, c in sorted(by_h.items())
        }
        for name, by_h in acc.items()
    }
    return {
        "question": "annual log real price forecast: no change vs mean reversion (the engine's OU)",
        "data": "World Bank Pink Sheet annual real prices (CC BY 4.0), maize, HRW wheat, soybeans, barley, sorghum",
        "origins": f"{FIRST_ORIGIN}-{LAST_YEAR - 1}",
        "metrics": "ae = mean absolute error of log price; crps = fair Gaussian CRPS in log price; in80 = 80 % coverage",
        "results": table,
    }


def main() -> None:
    res = run()
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(res, indent=2) + "\n", encoding="utf-8")
    names = list(res["results"])
    print(f"{'rule':<18}" + "".join(f"  h={h:<2} ae / crps / cov80" for h in HORIZONS))
    for n in names:
        row = res["results"][n]
        print(f"{n:<18}" + "".join(
            f"  {row[str(h)]['ae']:.3f}/{row[str(h)]['crps']:.3f}/{row[str(h)]['in80']:.2f}   " if str(h) in row else " " * 24
            for h in HORIZONS))


if __name__ == "__main__":
    main()
