"""Experiment: IBM Granite TinyTimeMixer (TTM r2, zero-shot) vs our price model on World Bank monthly prices.

Question: would replacing the engine's mean-reverting (AR(1) / OU in log price) price model with IBM's pre-trained
time-series foundation model forecast crop and fertiliser prices better?

Protocol (walk-forward, no look-ahead): every January from ``FIRST_ORIGIN`` to 2025, each model sees the monthly
log prices up to the previous December only and forecasts the next 12 months. Scored on the absolute error of the
log price (so ~percentage error) at horizons 1, 3, 6 and 12, and on the error of the 12-month mean (the quantity the
engine's annual revenue uses).

Models:
* ``no-change``: last observed price for every horizon (random walk);
* ``ar1-log``: AR(1) on monthly log prices fitted by OLS on the trailing 30 years (the engine's OU, monthly);
* ``ttm-r2``: ``ibm-granite/granite-timeseries-ttm-r2`` (Apache-2.0), context 512 months, each context window
  standardised by its own mean and standard deviation, univariate, zero-shot (no fine-tuning). Its frequency
  vocabulary ends at weekly, so monthly prices go in with the out-of-vocabulary token.

Needs Python >= 3.10 with ``torch`` and ``granite-tsfm``:

    uv venv -p 3.11 /tmp/ttm-venv && uv pip install -p /tmp/ttm-venv "granite-tsfm>=0.2.22" torch numpy
    /tmp/ttm-venv/bin/python -m pipeline.experiments.ttm_prices CMO-Historical-Data-Monthly.xlsx

The workbook is the World Bank Pink Sheet monthly file (CC BY 4.0):
https://www.worldbank.org/en/research/commodity-markets
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from pipeline.quant.xlsx import read_sheet, sheet_names

SERIES = ["Maize", "Wheat, US HRW", "Soybeans", "Urea", "DAP"]
CONTEXT = 512
HORIZON = 12
FIRST_ORIGIN = 2004
HORIZONS = (1, 3, 6, 12)


def monthly_table(path: Path) -> dict[str, list[tuple[int, int, float]]]:
    names = sheet_names(path)
    sheet = next(n for n in names if n.lower().startswith("monthly prices"))
    rows = read_sheet(path, sheet)
    hi = next(i for i, r in enumerate(rows) if r and any(isinstance(c, str) and c.startswith("Crude oil") for c in r))
    header = [str(c).strip() if isinstance(c, str) else "" for c in rows[hi]]
    out: dict[str, list[tuple[int, int, float]]] = {}
    for name in SERIES:
        col = header.index(name)
        vals = []
        for r in rows[hi + 2:]:
            if not r or not isinstance(r[0], str) or "M" not in r[0] or col >= len(r):
                continue
            y, m = r[0].split("M")
            v = r[col]
            if isinstance(v, float) and v > 0:
                vals.append((int(y), int(m), v))
        out[name] = vals
    return out


def ar1_forecast(hist: np.ndarray, h: int) -> np.ndarray:
    x = hist[-360:]
    a, b = x[:-1], x[1:]
    phi, c = np.polyfit(a, b, 1)
    phi = float(np.clip(phi, -0.999, 0.999))
    mu = c / (1 - phi)
    last = x[-1]
    return np.array([mu + phi ** k * (last - mu) for k in range(1, h + 1)])


def load_ttm():
    from tsfm_public.toolkit.get_model import get_model

    model = get_model("ibm-granite/granite-timeseries-ttm-r2", context_length=CONTEXT, prediction_length=HORIZON)
    model.eval()
    return model


def ttm_forecast(model, hist: np.ndarray) -> np.ndarray:
    import torch

    ctx = hist[-CONTEXT:]
    m, s = ctx.mean(), ctx.std() + 1e-8
    z = torch.tensor(((ctx - m) / s)[None, :, None], dtype=torch.float32)
    with torch.no_grad():
        # TTM r2's frequency vocabulary stops at weekly: monthly data uses the out-of-vocabulary token 0
        out = model(past_values=z, freq_token=torch.tensor([0])).prediction_outputs[0, :HORIZON, 0].numpy()
    return out * s + m


def evaluate(table: dict[str, list[tuple[int, int, float]]], use_ttm: bool) -> dict:
    model = load_ttm() if use_ttm else None
    names = ["no-change", "ar1-log"] + (["ttm-r2"] if use_ttm else [])
    errs: dict[str, dict[str, list[float]]] = {n: {f"h{h}": [] for h in HORIZONS} | {"mean12": []} for n in names}
    for rows in table.values():
        ym = [(y, m) for y, m, _ in rows]
        logp = np.log([v for _, _, v in rows])
        for oy in range(FIRST_ORIGIN, 2026):
            if (oy - 1, 12) not in ym:
                continue
            k = ym.index((oy - 1, 12)) + 1  # months known: rows[:k]
            if k < CONTEXT or k + HORIZON > len(rows):
                continue
            hist, fut = logp[:k], logp[k:k + HORIZON]
            fc = {"no-change": np.full(HORIZON, hist[-1]), "ar1-log": ar1_forecast(hist, HORIZON)}
            if model is not None:
                fc["ttm-r2"] = ttm_forecast(model, hist)
            for n, f in fc.items():
                for h in HORIZONS:
                    errs[n][f"h{h}"].append(abs(f[h - 1] - fut[h - 1]))
                errs[n]["mean12"].append(abs(np.log(np.exp(f).mean()) - np.log(np.exp(fut).mean())))
    return {
        "protocol": f"walk-forward origins Jan {FIRST_ORIGIN}-2025, series {SERIES}, MAE of log price",
        "n": len(errs["no-change"]["h1"]),
        "mae": {n: {k: round(float(np.mean(v)), 4) for k, v in e.items()} for n, e in errs.items()},
    }


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("xlsx", type=Path)
    ap.add_argument("--no-ttm", action="store_true", help="baselines only (no torch needed)")
    ap.add_argument("--out", type=Path)
    a = ap.parse_args()
    res = evaluate(monthly_table(a.xlsx), not a.no_ttm)
    print(json.dumps(res, indent=2))
    if a.out:
        a.out.write_text(json.dumps(res, indent=2) + "\n")


if __name__ == "__main__":
    main()
