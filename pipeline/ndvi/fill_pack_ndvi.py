"""Replace a pack's inherited NDVI with the county's own MODIS MOD13Q1 NDVI.

County packs built by ``pipeline.romania.expand_counties`` copy their NDVI from a zone template and list ``ndvi``
in ``meta.inherited``. This requests, for every year 2001-2025, the growing-season composites (the same dates as
``pipeline.ndvi.fetch_ndvi``) of a box of ``2 * KM + 1`` km around the pack's coordinates from the ORNL DAAC subset
API, keeps the pixels whose reliability flag is 0 or 1, and writes their **median** per composite (``null`` when fewer
than a quarter of the box's pixels are usable). Yields are county averages, so a box median is a better match than one
250 m pixel. The box is not masked to cropland (a WorldCereal mask is the next refinement), so forests and towns in it
damp the signal.

Raw responses are cached under ``pipeline/cache/ndvi_box/`` (gitignored).

Usage:
    python -m pipeline.ndvi.fill_pack_ndvi                 # every pack that inherits its NDVI
    python -m pipeline.ndvi.fill_pack_ndvi --farm ro_timis
"""

from __future__ import annotations

import argparse
import json
import statistics
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

import requests

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from pipeline.common import FARMS_DIR, REPO_ROOT, atomic_write_json
from pipeline.ndvi.fetch_ndvi import END_YEAR, ORNL, START_YEAR, WINDOWS

KM = 4
CACHE_DIR = REPO_ROOT / "pipeline" / "cache" / "ndvi_box"
MIN_GOOD_SHARE = 0.25
_session = requests.Session()


def _request(lat: float, lon: float, band: str, year: int, d0: int, d1: int) -> list[dict[str, Any]]:
    params = {
        "latitude": f"{lat:.4f}", "longitude": f"{lon:.4f}", "band": band,
        "startDate": f"A{year}{d0:03d}", "endDate": f"A{year}{d1:03d}",
        "kmAboveBelow": KM, "kmLeftRight": KM,
    }
    last: Exception | None = None
    for attempt in range(8):
        try:
            r = _session.get(ORNL, params=params, timeout=120, headers={"Accept": "application/json"})
            r.raise_for_status()
            return r.json().get("subset", [])
        except (requests.RequestException, ValueError) as exc:
            last = exc
            time.sleep(3 * (attempt + 1))
    raise RuntimeError(f"ORNL request failed ({band} {year}): {last}")


def box_median(ndvi: list[int], rel: list[int]) -> float | None:
    good = [v * 0.0001 for v, r in zip(ndvi, rel) if v > -2000 and r in (0, 1)]
    if not ndvi or len(good) < MIN_GOOD_SHARE * len(ndvi):
        return None
    return round(statistics.median(good), 3)


def season(farm_id: str, lat: float, lon: float, year: int) -> list[list[Any]]:
    out: list[list[Any]] = []
    for d0, d1 in WINDOWS:
        cache = CACHE_DIR / farm_id / f"{year}_{d0}_{d1}.json"
        if cache.exists():
            out.extend(json.loads(cache.read_text()))
            continue
        nd = _request(lat, lon, "250m_16_days_NDVI", year, d0, d1)
        rl = {r["modis_date"]: r.get("data", []) for r in _request(lat, lon, "250m_16_days_pixel_reliability", year, d0, d1)}
        rows = [[int(i["modis_date"][5:]), box_median(i.get("data", []), rl.get(i["modis_date"], []))] for i in nd]
        atomic_write_json(cache, rows)
        out.extend(rows)
    return sorted(out, key=lambda p: p[0])


def fill(path: Path, workers: int) -> str:
    pack = json.loads(path.read_text())
    meta = pack["meta"]
    if "ndvi" not in meta.get("inherited", []):
        return "own NDVI already"
    lat, lon = float(meta["lat"]), float(meta["lon"])
    years = list(range(START_YEAR, END_YEAR + 1))
    with ThreadPoolExecutor(max_workers=workers) as pool:
        seasons = dict(zip(years, pool.map(lambda y: season(path.stem, lat, lon, y), years)))
    ndvi = {str(y): s for y, s in seasons.items() if s}
    if len(ndvi) < len(years) - 2:
        return f"only {len(ndvi)} seasons, left inherited"
    pack["ndvi"] = ndvi
    meta["inherited"] = [layer for layer in meta["inherited"] if layer != "ndvi"]
    if isinstance(meta.get("sources"), dict):
        meta["sources"]["ndvi"] = f"MODIS MOD13Q1 v061 (ORNL DAAC), median of reliable pixels in a {2 * KM + 1} km box"
    atomic_write_json(path, pack)
    peaks = [max((v for _, v in s if v is not None), default=0.0) for s in ndvi.values()]
    return f"{len(ndvi)} seasons, mean peak {sum(peaks) / len(peaks):.2f}"


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--farm")
    ap.add_argument("--workers", type=int, default=6)
    a = ap.parse_args()
    for p in sorted(q for q in FARMS_DIR.glob("*.json") if q.stem != "index" and (not a.farm or q.stem == a.farm)):
        try:
            print(f"{p.stem}: {fill(p, a.workers)}", flush=True)
        except RuntimeError as exc:
            print(f"{p.stem}: failed ({str(exc)[:80]})", flush=True)


if __name__ == "__main__":
    main()
