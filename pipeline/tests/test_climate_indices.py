"""Tests for pipeline.climate.fetch_indices (offline: parses fixed text snippets)."""

from __future__ import annotations

import json

from pipeline.climate.fetch_indices import (
    build,
    parse_monthly,
    parse_oni,
    parse_psl_table,
)
from pipeline.common import PUBLIC_DATA_DIR

ONI = """ SEAS  YR   TOTAL   ANOM
  SON 1997  28.81   2.20
  OND 1997  28.98   2.34
  NDJ 1997  28.98   2.40
  OND 1998  25.37  -1.40
"""
NAO = "\n".join(f" {y}  {m}  {0.1 * m:.4f}" for y in (1997, 1998) for m in range(1, 13))
DMI = "1870 2026\n" + "\n".join(
    f"{y} " + " ".join(f"{0.01 * m:.3f}" for m in range(1, 13)) for y in (1997, 1998)
) + "\n2026 0.1 " + " ".join(["-9999.000"] * 11) + "\n-9999\n"


def test_oni_takes_the_ond_season_only():
    assert parse_oni(ONI) == {1997: 2.34, 1998: -1.40}


def test_monthly_parsers_skip_missing_values():
    assert parse_monthly(NAO)[(1998, 10)] == 1.0
    psl = parse_psl_table(DMI)
    assert psl[(1997, 9)] == 0.09
    assert (2026, 2) not in psl


def test_build_uses_end_of_year_seasons():
    doc = build(ONI, NAO, DMI)
    y = doc["years"]["1997"]
    assert y["oniOND"] == 2.34
    assert abs(y["naoOND"] - 1.1) < 1e-9  # mean of Oct, Nov, Dec = 1.0, 1.1, 1.2
    assert abs(y["dmiSON"] - 0.10) < 1e-9  # mean of Sep, Oct, Nov = 0.09, 0.10, 0.11


def test_published_file_is_complete_for_the_backtest_window():
    doc = json.loads((PUBLIC_DATA_DIR / "climate_indices.json").read_text())
    years = {int(y) for y in doc["years"]}
    assert set(range(1983, 2025)) <= years
    for v in doc["years"].values():
        assert -4 < v["oniOND"] < 4 and -4 < v["naoOND"] < 4 and -3 < v["dmiSON"] < 3
