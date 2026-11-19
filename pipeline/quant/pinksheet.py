"""Extract the annual series Hotar needs from the World Bank Commodity Price Data (the "Pink Sheet").

Input:  CMO-Historical-Data-Annual.xlsx (https://www.worldbank.org/en/research/commodity-markets, CC BY 4.0)
Output: pipeline/quant/data/pinksheet_annual.json  {source, retrieved, updated, units, nominal: {name: {year: v}},
        real: {name: {year: v}}}  (real = constant 2010 US dollars, deflated by the MUV index)

Run:  python -m pipeline.quant.pinksheet path/to/CMO-Historical-Data-Annual.xlsx
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import sys
from pathlib import Path

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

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
            continue
        unit_of[name] = units[col] if col < len(units) else ""
        vals: dict[str, float] = {}
        for r in rows[header_i + 2:]:
            if not r or not isinstance(r[0], float) or col >= len(r):
                continue
            v = r[col]
            if isinstance(v, float):
                vals[str(int(r[0]))] = round(v, 4)
        out[name] = vals
    return out, str(updated), unit_of


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("xlsx", type=Path)
    a = ap.parse_args(argv)
    nominal, updated, units = _table(read_sheet(a.xlsx, "Annual Prices (Nominal)"))
    real, _, _ = _table(read_sheet(a.xlsx, "Annual Prices (Real)"))
    doc = {
        "source": "World Bank Commodity Price Data (The Pink Sheet), CMO-Historical-Data-Annual.xlsx, CC BY 4.0",
        "url": "https://www.worldbank.org/en/research/commodity-markets",
        "updated": updated,
        "retrieved": dt.date.today().isoformat(),
        "units": units,
        "nominal": nominal,
        "real": real,
    }
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(doc, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"[pinksheet] {len(nominal)} nominal / {len(real)} real series -> {OUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
