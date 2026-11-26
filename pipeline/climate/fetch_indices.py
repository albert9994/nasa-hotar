"""Large-scale climate indices known before a season starts (NOAA, public, no key).

For every year ``y`` the file holds the state of the climate system at the **end** of ``y`` - what a forecaster
standing on 1 January of ``y + 1`` knows:

* ``oniOND``: Oceanic Nino Index (ENSO), Oct-Nov-Dec 3-month mean SST anomaly in Nino 3.4 (NOAA CPC, ERSST v5);
* ``naoOND``: North Atlantic Oscillation, mean of the Oct, Nov and Dec monthly standardised indices (NOAA CPC);
* ``dmiSON``: Indian Ocean Dipole Mode Index, mean of Sep, Oct and Nov (NOAA PSL, HadISST 1.1).

The pre-season forecast of year ``y + 1`` reads only ``years[y]``. Caveat: ONI anomalies are computed against
centred 30-year base periods that NOAA updates every 5 years, so values of past years carry a small amount of
later climatology. It is a few hundredths of a degree, far below the index's year-to-year spread.

Writes ``apps/web/public/data/climate_indices.json``.

Usage: ``python -m pipeline.climate.fetch_indices`` (or ``--from-dir DIR`` with the three raw files already
downloaded as ``oni.txt``, ``nao.txt``, ``dmi.txt``).
"""

from __future__ import annotations

import argparse
import datetime as dt
import sys
from pathlib import Path

import requests

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from pipeline.common import PUBLIC_DATA_DIR, atomic_write_json

ONI_URL = "https://www.cpc.ncep.noaa.gov/data/indices/oni.ascii.txt"
NAO_URL = "https://www.cpc.ncep.noaa.gov/products/precip/CWlink/pna/norm.nao.monthly.b5001.current.ascii"
DMI_URL = "https://psl.noaa.gov/gcos_wgsp/Timeseries/Data/dmi.had.long.data"
OUT_PATH = PUBLIC_DATA_DIR / "climate_indices.json"
FIRST_YEAR = 1980


def parse_oni(text: str) -> dict[int, float]:
    """Year -> ONI anomaly of the OND season."""
    out: dict[int, float] = {}
    for line in text.splitlines():
        parts = line.split()
        if len(parts) == 4 and parts[0] == "OND":
            try:
                out[int(parts[1])] = float(parts[3])
            except ValueError:
                continue
    return out


def parse_monthly(text: str) -> dict[tuple[int, int], float]:
    """``year month value`` rows -> {(year, month): value}."""
    out: dict[tuple[int, int], float] = {}
    for line in text.splitlines():
        parts = line.split()
        if len(parts) != 3:
            continue
        try:
            y, m, v = int(parts[0]), int(parts[1]), float(parts[2])
        except ValueError:
            continue
        if 1 <= m <= 12 and v > -99:
            out[(y, m)] = v
    return out


def parse_psl_table(text: str) -> dict[tuple[int, int], float]:
    """NOAA PSL ``year v1 .. v12`` table (first line is the year range, -9999 is missing)."""
    out: dict[tuple[int, int], float] = {}
    lines = text.splitlines()
    for line in lines[1:]:
        parts = line.split()
        if len(parts) != 13:
            continue
        try:
            y = int(parts[0])
            vals = [float(p) for p in parts[1:]]
        except ValueError:
            continue
        for m, v in enumerate(vals, start=1):
            if v > -999:
                out[(y, m)] = v
    return out


def season_mean(monthly: dict[tuple[int, int], float], year: int, months: tuple[int, ...]) -> float | None:
    vals = [monthly.get((year, m)) for m in months]
    if any(v is None for v in vals):
        return None
    return round(sum(vals) / len(vals), 4)  # type: ignore[arg-type]


def build(oni_text: str, nao_text: str, dmi_text: str) -> dict:
    oni = parse_oni(oni_text)
    nao = parse_monthly(nao_text)
    dmi = parse_psl_table(dmi_text)
    years: dict[str, dict[str, float]] = {}
    for y in sorted(oni):
        if y < FIRST_YEAR:
            continue
        n = season_mean(nao, y, (10, 11, 12))
        d = season_mean(dmi, y, (9, 10, 11))
        if n is None or d is None:
            continue
        years[str(y)] = {"oniOND": oni[y], "naoOND": n, "dmiSON": d}
    return {
        "schemaVersion": 1,
        "description": "Climate state at the end of each year (known on 1 January of the next year).",
        "fields": {
            "oniOND": "ENSO Oceanic Nino Index, Oct-Dec (degC anomaly), NOAA CPC",
            "naoOND": "North Atlantic Oscillation, Oct-Dec mean of monthly standardised index, NOAA CPC",
            "dmiSON": "Indian Ocean Dipole Mode Index, Sep-Nov mean (degC), NOAA PSL HadISST1.1",
        },
        "sources": [ONI_URL, NAO_URL, DMI_URL],
        "fetched": dt.date.today().isoformat(),
        "years": years,
    }


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--from-dir", type=Path, help="read oni.txt, nao.txt and dmi.txt from this directory")
    ap.add_argument("--out", type=Path, default=OUT_PATH)
    a = ap.parse_args()
    if a.from_dir:
        texts = [(a.from_dir / f).read_text() for f in ("oni.txt", "nao.txt", "dmi.txt")]
    else:
        texts = []
        for url in (ONI_URL, NAO_URL, DMI_URL):
            r = requests.get(url, timeout=60)
            r.raise_for_status()
            texts.append(r.text)
    doc = build(*texts)
    atomic_write_json(a.out, doc)
    ys = sorted(doc["years"])
    print(f"wrote {a.out} ({len(ys)} years, {ys[0]}-{ys[-1]})")


if __name__ == "__main__":
    main()
