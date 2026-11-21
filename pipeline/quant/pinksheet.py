"""Extract the annual series Hotar needs from the World Bank Commodity Price Data (the "Pink Sheet").

Input:  CMO-Historical-Data-Annual.xlsx (https://www.worldbank.org/en/research/commodity-markets, CC BY 4.0)
Output: pipeline/quant/data/pinksheet_annual.json  {source, sourceSha256, retrieved, updated, units,
        coverage: {nominal|real: {name: {first, last, n}}}, nominal: {name: {year: v}}, real: {name: {year: v}}}
        (real = constant 2010 US dollars, deflated by the MUV index)

A series missing from the workbook, or present but with no annual values, is an error (the World Bank has dropped
series before, e.g. barley and sorghum after 2020); `coverage` records the first/last year and count of every series so
a short series is visible instead of silently truncating calibration and backtests.

Run:  python -m pipeline.quant.pinksheet path/to/CMO-Historical-Data-Annual.xlsx
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import sys
from pathlib import Path

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from pipeline.common import atomic_write_json
from pipeline.quant.xlsx import read_sheet

OUT = Path(__file__).resolve().parent / "data" / "pinksheet_annual.json"
SERIES = [
    "Maize", "Wheat, US HRW", "Wheat, US SRW", "Soybeans", "Soybean oil", "Soybean meal", "Barley", "Sorghum",
    "Palm oil", "Urea", "DAP", "Potassium chloride", "Crude oil, average", "Natural gas, Europe", "MUV Index",
]


def _table(rows: list[list]) -> tuple[dict[str, dict[str, float]], str, dict[str, str]]:
    header_i = next(i for i, r in enumerate(rows) if r and any(isinstance(c, str) and c.startswith("Crude oil") for c in r))
    header = [str(c).strip() if isinstance(c, str) else "" for c in rows[header_i]]
    units = [str(c).strip() if isinstance(c, str) else "" for c in rows[header_i + 1]]
    updated = next((r[0] for r in rows[:6] if r and isinstance(r[0], str) and r[0].startswith("Updated")), "")
    out: dict[str, dict[str, float]] = {}
    unit_of: dict[str, str] = {}
    for name in SERIES:
        col = next((j for j, h in enumerate(header) if h == name), None)
        if col is None:
            raise ValueError(f"Pink Sheet series {name!r} not found in the workbook header (columns: {sorted(h for h in header if h)})")
        unit_of[name] = units[col] if col < len(units) else ""
        vals: dict[str, float] = {}
        for r in rows[header_i + 2:]:
            if not r or not isinstance(r[0], float) or col >= len(r):
                continue
            v = r[col]
            if isinstance(v, float):
                vals[str(int(r[0]))] = round(v, 4)
        if not vals:
            raise ValueError(f"Pink Sheet series {name!r} has a column but no annual values")
        out[name] = vals
    return out, str(updated), unit_of


def coverage(table: dict[str, dict[str, float]]) -> dict[str, dict[str, int]]:
    """Per-series first year, last year and number of annual points."""
    return {
        name: {"first": min(int(y) for y in vals), "last": max(int(y) for y in vals), "n": len(vals)}
        for name, vals in table.items()
    }


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("xlsx", type=Path)
    a = ap.parse_args(argv)
    nominal, updated, units = _table(read_sheet(a.xlsx, "Annual Prices (Nominal)"))
    real, _, _ = _table(read_sheet(a.xlsx, "Annual Prices (Real)"))
    doc = {
        "source": "World Bank Commodity Price Data (The Pink Sheet), CMO-Historical-Data-Annual.xlsx, CC BY 4.0",
        "sourceSha256": sha256_file(a.xlsx),
        "url": "https://www.worldbank.org/en/research/commodity-markets",
        "updated": updated,
        "retrieved": dt.date.today().isoformat(),
        "units": units,
        "coverage": {"nominal": coverage(nominal), "real": coverage(real)},
        "nominal": nominal,
        "real": real,
    }
    atomic_write_json(OUT, doc, indent=1)
    short = {n: c for n, c in doc["coverage"]["nominal"].items() if c["last"] < max(x["last"] for x in doc["coverage"]["nominal"].values())}
    for n, c in sorted(short.items()):
        print(f"[pinksheet] WARNING: {n} ends in {c['last']} ({c['n']} points, from {c['first']})", file=sys.stderr)
    print(f"[pinksheet] {len(nominal)} nominal / {len(real)} real series -> {OUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
