"""Tests of the quant calibration (pipeline/quant/calibrate.py): joint trend + AR(1) fit, bootstrap draws, windows."""

from __future__ import annotations

import json
import math
import random
import statistics as st

import pytest

from pipeline.quant import calibrate as cal


def simulate(phi: float, n: int, trend: float, sigma: float, rng: random.Random) -> list[float]:
    """y_t = trend (t - n/2) + x_t with x a stationary AR(1)."""
    x = rng.gauss(0.0, sigma / math.sqrt(1 - phi * phi))
    ys = []
    for t in range(n):
        if t:
            x = phi * x + rng.gauss(0.0, sigma)
        ys.append(trend * (t - n / 2) + x)
    return ys


def test_joint_fit_recovers_the_parameters_and_beats_detrend_then_fit() -> None:
    rng = random.Random(7)
    true_phi, n = 0.75, 36
    joint, legacy, innov, trend = [], [], [], []
    for _ in range(500):
        y = simulate(true_phi, n, -0.02, 0.2, rng)
        f = cal.fit_trend_ar1(y)
        joint.append(f.phi)
        innov.append(f.innov_sd)
        trend.append(f.trend)
        legacy.append(cal.ar1(cal.detrend(y))[0])
    # mean-unbiased: |bias| < 0.03 (the Monte-Carlo error of 500 draws is ~0.006)
    assert abs(st.mean(joint) - true_phi) < 0.03, st.mean(joint)
    # the legacy detrend-then-fit estimator with the intercept-only correction stays about 0.09 low
    assert true_phi - st.mean(legacy) > 0.06, st.mean(legacy)
    assert abs(st.mean(joint) - true_phi) < true_phi - st.mean(legacy)
    assert abs(st.mean(innov) - 0.2) < 0.012
    assert abs(st.mean(trend) - (-0.02)) < 0.004


def test_fit_validates_its_input_and_clips_phi() -> None:
    with pytest.raises(ValueError):
        cal.fit_trend_ar1([1.0, 2.0, 1.5])
    with pytest.raises(ValueError):
        cal.fit_trend_ar1([1.0] * 20)  # constant: singular normal equations
    # a random walk is clipped to the engine's phi range
    rng = random.Random(3)
    walk = [0.0]
    for _ in range(40):
        walk.append(walk[-1] + rng.gauss(0, 0.2))
    f = cal.fit_trend_ar1(walk)
    assert cal.PHI_MIN <= f.phi <= cal.PHI_MAX


def test_unbiased_phi_inverts_the_expected_raw_estimate() -> None:
    n = 36
    tab = cal._bias_table(n)
    # monotone curve, and inverting a tabulated point returns its grid phi
    assert all(a < b for a, b in zip(tab, tab[1:]))
    for g, e in zip(cal._BIAS_GRID, tab):
        if cal.PHI_MIN < g < cal.PHI_MAX:
            assert cal.unbiased_phi(e, n) == pytest.approx(g, abs=1e-9)
    assert cal.unbiased_phi(-5.0, n) == cal.PHI_MIN
    assert cal.unbiased_phi(5.0, n) == cal.PHI_MAX


def _panel(rng: random.Random, n: int, phi: float, rho: float) -> dict[str, list[float]]:
    """Two crops with innovations correlated by rho."""
    xs = [0.0, 0.0]
    out: list[list[float]] = [[], []]
    for t in range(n + 20):
        z0 = rng.gauss(0, 1)
        z1 = rho * z0 + math.sqrt(1 - rho * rho) * rng.gauss(0, 1)
        for i, z in enumerate((z0, z1)):
            xs[i] = phi * xs[i] + 0.2 * z
            if t >= 20:
                out[i].append(xs[i] - 0.01 * (t - 20))
    return {"a": out[0], "b": out[1]}


def _draws_for(panel: dict[str, list[float]], b: int = 120, seed: int = 5):
    fits = {c: cal.fit_trend_ar1(y) for c, y in panel.items()}
    years = {c: list(range(1990, 1990 + len(y))) for c, y in panel.items()}
    return fits, cal.bootstrap_draws(fits, years, b=b, seed=seed)


def test_bootstrap_draws_shape_determinism_and_parameter_range() -> None:
    panel = _panel(random.Random(11), 36, 0.7, 0.8)
    fits, d1 = _draws_for(panel)
    _, d2 = _draws_for(panel)
    assert d1 == d2, "fixed seed => identical draws"
    for c, reps in d1.items():
        assert len(reps) == 120
        for phi, vol, kappa in reps:
            assert cal.PHI_MIN <= phi <= cal.PHI_MAX
            assert vol > 0 and kappa == pytest.approx(-math.log(phi))
    # the replicates centre near the point estimate and are not degenerate
    phis = [p for p, _, _ in d1["a"]]
    assert abs(st.median(phis) - fits["a"].phi) < 0.12
    assert st.pstdev(phis) > 0.02


def test_bootstrap_is_joint_across_crops() -> None:
    """Same resampled years for every crop: the estimation errors of two crops with correlated innovations move
    together (and not for independent crops)."""

    def corr(rho: float) -> float:
        _, d = _draws_for(_panel(random.Random(21), 36, 0.7, rho), b=200)
        return cal.pearson([v for _, v, _ in d["a"]], [v for _, v, _ in d["b"]])

    assert corr(0.9) > corr(0.0) + 0.2


def test_bootstrap_interval_covers_the_true_phi_reasonably() -> None:
    rng = random.Random(99)
    hit, runs = 0, 40
    for k in range(runs):
        y = simulate(0.7, 36, -0.02, 0.2, rng)
        fit = {"a": cal.fit_trend_ar1(y)}
        d = cal.bootstrap_draws(fit, {"a": list(range(36))}, b=80, seed=k)["a"]
        ph = sorted(p for p, _, _ in d)
        lo, hi = ph[int(0.05 * len(ph))], ph[int(0.95 * len(ph)) - 1]
        hit += lo <= 0.7 <= hi
    # nominal 0.90; a residual bootstrap on 36 points under-covers a little, but must be far from the ~0.3 of a point
    assert hit / runs >= 0.70, hit / runs


def test_per_crop_end_years_and_gap_detection() -> None:
    doc = {"real": {"A": {str(y): 10.0 + y % 3 for y in range(1990, 2026)},
                    "B": {str(y): 5.0 + y % 4 for y in range(1990, 2021)}}}
    assert cal.series_last_year(doc, [("A", 1.0)]) == 2025
    assert cal.series_last_year(doc, [("B", 1.0)]) == 2020
    assert cal.series_last_year(doc, [("A", 0.5), ("B", 0.5)]) == 2020  # a basket ends with its shortest series
    with pytest.raises(ValueError, match="missing"):
        cal.series_last_year(doc, [("C", 1.0)])
    doc["real"]["A"]["2005"] = None
    ls = cal.log_series(doc, [("A", 1.0)])
    with pytest.raises(ValueError, match="gaps"):
        cal.contiguous_years("A", ls)


@pytest.fixture(scope="module")
def calibrated() -> dict:
    return cal.calibrate()


def test_calibrate_uses_each_crops_own_window(calibrated: dict) -> None:
    fit = calibrated["fit"]
    assert fit["barley"]["lastYear"] == 2020 and fit["sorghum"]["lastYear"] == 2020
    assert fit["millet"]["lastYear"] == 2020  # proxy of sorghum
    for c in ("maize", "wheat", "soybean", "sunflower", "rapeseed"):
        assert fit[c]["lastYear"] == 2025, c
    assert fit["barley"]["n"] == 31 and fit["maize"]["n"] == 36


def test_calibrate_emits_parameter_draws_and_intervals(calibrated: dict) -> None:
    b = calibrated["bootstrap"]["B"]
    for c, p in calibrated["crops"].items():
        if c == "fallow":
            assert "draws" not in p
            continue
        d = p["draws"]
        assert len(d["vol"]) == len(d["reversion"]) == b, c
        lo, hi = calibrated["fit"][c]["reversionCi95"]
        assert lo <= p["reversion"] <= hi or abs(p["reversion"] - lo) < 0.05, (c, lo, p["reversion"], hi)
        assert min(d["reversion"]) >= -math.log(cal.PHI_MAX) - 1e-3
        assert all(0 < v < 1 for v in d["vol"])
    # proxies carry the basis noise in their draws exactly like in the point estimate
    s, m = calibrated["crops"]["sorghum"]["draws"]["vol"], calibrated["crops"]["millet"]["draws"]["vol"]
    assert all(abs(a / cal.BASIS_CORR - c) < 2e-3 for a, c in zip(s, m))


def _close(a, b, path="") -> None:
    if isinstance(a, dict):
        assert a.keys() == b.keys(), path
        for k in a:
            _close(a[k], b[k], f"{path}/{k}")
    elif isinstance(a, list):
        assert len(a) == len(b), path
        for i, (x, y) in enumerate(zip(a, b)):
            _close(x, y, f"{path}[{i}]")
    elif isinstance(a, float):
        assert a == pytest.approx(b, abs=2.5e-3), f"{path}: {a} vs {b}"
    else:
        assert a == b, path


def test_committed_quant_params_are_the_current_calibration(calibrated: dict) -> None:
    """quant_params.json must be regenerated (python -m pipeline.quant.calibrate) whenever the code or the Pink Sheet
    data change; the engine embeds the file as its default model."""
    shipped = json.loads(cal.OUT_PATH.read_text(encoding="utf-8"))
    _close(calibrated, shipped)
