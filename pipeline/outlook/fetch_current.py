"""Fetch this year's daily weather so far (NASA POWER) for every region with official yields.

The farm packs hold complete calendar years only (1984 to last year): the quant engine replays whole record years, so
a partial year must never enter a pack. The harvest outlook (`hotar-outlook`, `crates/hotar-bench/src/bin/outlook.rs`)
needs the current season, so it is written next to the pack instead:

    layers/<id>/weather_current.json  {"year": 2026, "days": 327, "through": "2026-11-23", "weather": {"tmax": [...], ...}}

`days` counts the days from 1 January that NASA POWER has published (its near-real-time feed lags by about two days);
the arrays have exactly that length. Run it as often as the outlook should refresh (weekly in season).

Usage:
    python -m pipeline.outlook.fetch_current            # every region with a validation file
    python -m pipeline.outlook.fetch_current --ids iowa,baragan
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

import requests

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from pipeline.common import FARMS_DIR, LAYERS_DIR, VALIDATION_DIR, atomic_write_json
from pipeline.power.fetch_weather import PARAM_MAP, POWER_ENDPOINT, parse_power_response


def regions(ids: set[str] | None) -> list[tuple[str, float, float]]:
    out = []
    for p in sorted(VALIDATION_DIR.glob("*.json")):
        fp = FARMS_DIR / p.name
        if not fp.exists() or (ids and p.stem not in ids):
            continue
        meta = json.loads(fp.read_text(encoding="utf-8")).get("meta", {})
        if "lat" in meta and "lon" in meta:
            out.append((p.stem, float(meta["lat"]), float(meta["lon"])))
    return out


def published_days(payload: dict[str, Any], year: int) -> int:
    """Days from 1 January of `year` up to the last date on which every parameter has a value."""
    params = payload["properties"]["parameter"]
    last = None
    for d in sorted(params["T2M_MAX"]):
        if d.startswith(str(year)) and all((params[k].get(d) or -999.0) > -900.0 for k in PARAM_MAP):
            last = d
    if last is None:
        return 0
    return (dt.date(int(last[:4]), int(last[4:6]), int(last[6:])) - dt.date(year, 1, 1)).days + 1


def fetch(lat: float, lon: float, today: dt.date) -> dict[str, Any]:
    year = today.year
    end = today - dt.timedelta(days=1)
    query = {
        "parameters": ",".join(PARAM_MAP), "community": "AG", "longitude": lon, "latitude": lat,
        "start": f"{year}0101", "end": end.strftime("%Y%m%d"), "format": "JSON",
    }
    resp = requests.get(POWER_ENDPOINT, params=query, timeout=120)
    resp.raise_for_status()
    payload = resp.json()
    days = published_days(payload, year)
    weather, _ = parse_power_response(payload, start_year=year, end_year=year)
    w = weather.get(str(year), {})
    through = dt.date(year, 1, 1) + dt.timedelta(days=days - 1)
    return {
        "schemaVersion": 1,
        "source": "NASA POWER daily (near real time), community AG",
        "year": year,
        "days": days,
        "through": through.isoformat(),
        "weather": {k: v[:days] for k, v in w.items()},
    }


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--ids", help="comma-separated region ids (default: every region with official yields)")
    ap.add_argument("--workers", type=int, default=6)
    a = ap.parse_args()
    todo = regions({x.strip() for x in a.ids.split(",")} if a.ids else None)
    today = dt.date.today()

    def one(r: tuple[str, float, float]) -> str:
        rid, lat, lon = r
        for attempt in range(3):
            try:
                doc = fetch(lat, lon, today)
                atomic_write_json(LAYERS_DIR / rid / "weather_current.json", doc)
                return f"{rid}: {doc['days']} days through {doc['through']}"
            except (requests.RequestException, KeyError, ValueError) as exc:
                if attempt == 2:
                    return f"{rid}: FAILED ({str(exc)[:80]})"
        return f"{rid}: FAILED"

    with ThreadPoolExecutor(a.workers) as ex:
        for line in ex.map(one, todo):
            print(line, flush=True)


if __name__ == "__main__":
    main()
