"""Replace a pack's inherited soil layer with the county's own SoilGrids 2.0 profile.

County packs built by ``pipeline.romania.expand_counties`` copy their soil from a zone template and list ``soil`` in
``meta.inherited``. This fetches SoilGrids at the pack's own coordinates - the median over a box of
``2 * HALF_DEG`` degrees (about 20 km), because the yields it is scored against are county averages, not one
250 m pixel - writes it into the pack's ``soil`` and removes ``soil`` from ``meta.inherited``.

Usage:
    python -m pipeline.soil.fill_pack_soil                 # every pack that inherits its soil
    python -m pipeline.soil.fill_pack_soil --farm ro_timis
"""

from __future__ import annotations

import argparse
import json
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from pipeline.common import FARMS_DIR, atomic_write_json
from pipeline.soil.fetch_soil import SOIL_DEPTHS, SOIL_PROPS, fetch_wcs_cell

HALF_DEG = 0.1


def fetch_box(lat: float, lon: float, retries: int = 3) -> dict[str, dict[str, dict[str, float]]]:
    def one(pd: tuple[str, str]) -> tuple[str, str, float | None]:
        prop, depth = pd
        last: Exception | None = None
        for _ in range(retries):
            try:
                return prop, depth, fetch_wcs_cell(prop, depth, lat, lon, half_deg=HALF_DEG, timeout=60)
            except Exception as exc:  # noqa: BLE001 - network: retry, then report missing
                last = exc
        print(f"[soil] {prop} {depth} at {lat:.2f},{lon:.2f}: giving up ({last})", file=sys.stderr)
        return prop, depth, None

    out: dict[str, dict[str, dict[str, float]]] = {p: {} for p in SOIL_PROPS}
    with ThreadPoolExecutor(max_workers=6) as pool:
        for prop, depth, val in pool.map(one, [(p, d) for p in SOIL_PROPS for d in SOIL_DEPTHS]):
            if val is not None:
                out[prop][depth] = {"mean": val}
    return {p: {d: out[p][d] for d in SOIL_DEPTHS if d in out[p]} for p in SOIL_PROPS}


def complete(soil: dict[str, Any]) -> bool:
    return all(len(soil.get(p, {})) == len(SOIL_DEPTHS) for p in SOIL_PROPS)


def fill(path: Path) -> str:
    pack = json.loads(path.read_text())
    meta = pack["meta"]
    if "soil" not in meta.get("inherited", []):
        return "own soil already"
    soil = fetch_box(float(meta["lat"]), float(meta["lon"]))
    if not complete(soil):
        return "incomplete SoilGrids response, left inherited"
    pack["soil"] = soil
    meta["inherited"] = [layer for layer in meta["inherited"] if layer != "soil"]
    meta.setdefault("sources", {})
    if isinstance(meta["sources"], dict):
        meta["sources"]["soil"] = f"SoilGrids 2.0 WCS, median of a {2 * HALF_DEG:.1f} deg box at the county centroid"
    atomic_write_json(path, pack)
    return f"sand {soil['sand']['0-5cm']['mean']} % clay {soil['clay']['0-5cm']['mean']} % (0-5 cm)"


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--farm")
    a = ap.parse_args()
    paths = sorted(p for p in FARMS_DIR.glob("*.json") if p.stem != "index" and (not a.farm or p.stem == a.farm))
    for p in paths:
        print(f"{p.stem}: {fill(p)}", flush=True)


if __name__ == "__main__":
    main()
