"""Import CY-Bench subnational maize and wheat yields as Hotar benchmark regions (`cyb_<adm_id>`).

CY-Bench v1.0 (Paudel et al. 2025, Zenodo record 11502143, CC BY 4.0) ships, per crop and country,
``<crop>/<CC>/yield_<crop>_<CC>.csv`` (adm_id, harvest_year, yield t/ha, harvest_area) and
``location_<crop>_<CC>.csv`` (adm_id, latitude, longitude; v1.0 does not ship these: ``pipeline.cybench.locations``
writes them from Eurostat NUTS and US Census centroids). Spring-wheat rows are skipped. Only those two files are read; the predictors
(AgERA5 weather, FPAR, soil moisture) are not, because every Hotar pack takes the same inputs from the same sources:

* weather: NASA POWER daily at the region centroid (``pipeline.power.fetch_weather``), like the other 47 regions;
* soil: SoilGrids 2.0 box median at the centroid (``pipeline.soil.fill_pack_soil``);
* NDVI: none (the in-season task then runs without the NDVI adjustment for these regions).

Selection, per country: regions whose centroid lies at 30-58 N (Hotar's crop calendars are northern-hemisphere and
winter-wheat based), with at least ``MIN_YEARS`` yields in 2001-2025, ranked by mean harvest area; the top
``--per-country`` are kept. A region with both crops becomes one pack with both in its validation file.

Writes ``farms/cyb_<adm>.json`` and ``validation/cyb_<adm>.json``. The pack's crop-economics metadata is copied from
a template pack (``iowa`` for the Americas, ``baragan`` elsewhere) and is not used by the backtest.

Usage:
    python -m pipeline.cybench.import_cybench --data pipeline/cache/cybench/data --list
    python -m pipeline.cybench.import_cybench --data pipeline/cache/cybench/data --per-country 6
    python -m pipeline.cybench.import_cybench --data ... --countries FR,DE,US --per-country 10
"""

from __future__ import annotations

import argparse
import copy
import csv
import json
import math
import sys
from collections import defaultdict
from pathlib import Path
from typing import Any

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from pipeline.common import FARMS_DIR, SCHEMA_VERSION, VALIDATION_DIR, atomic_write_json
from pipeline.power.fetch_weather import fetch_farm_weather
from pipeline.soil.fill_pack_soil import complete, fetch_box
from pipeline.yields.fetch_yields import _summarise

CROPS = ("maize", "wheat")
FIRST, LAST = 2001, 2025
MIN_YEARS = 18
LAT_MIN, LAT_MAX = 30.0, 58.0
SOURCE = "CY-Bench v1.0 (Paudel et al. 2025), https://doi.org/10.5281/zenodo.11502142, CC BY 4.0"


def read_csv(path: Path) -> list[dict[str, str]]:
    with path.open(newline="", encoding="utf-8") as f:
        return list(csv.DictReader(f))


def pack_id(adm: str) -> str:
    return "cyb_" + "".join(ch if ch.isalnum() else "_" for ch in adm.lower())


def candidates(data: Path, countries: set[str] | None) -> dict[str, dict[str, Any]]:
    """adm_id -> {country, lat, lon, crops: {crop: {year: t/ha}}, area: mean harvest area over both crops}."""
    regions: dict[str, dict[str, Any]] = {}
    for crop in CROPS:
        for cdir in sorted((data / crop).glob("*")):
            cc = cdir.name
            if countries and cc not in countries:
                continue
            yf, lf = cdir / f"yield_{crop}_{cc}.csv", cdir / f"location_{crop}_{cc}.csv"
            if not yf.exists() or not lf.exists():
                continue
            loc = {r["adm_id"]: (float(r["latitude"]), float(r["longitude"])) for r in read_csv(lf)}
            years: dict[str, dict[int, float]] = defaultdict(dict)
            areas: dict[str, list[float]] = defaultdict(list)
            for r in read_csv(yf):
                if "spring" in r.get("crop_name", ""):  # Hotar's wheat is winter wheat
                    continue
                try:
                    y, v = int(r["harvest_year"]), float(r["yield"])
                except (KeyError, ValueError):
                    continue
                if FIRST <= y <= LAST and 0 < v < 25:
                    years[r["adm_id"]][y] = round(v, 3)
                    try:
                        areas[r["adm_id"]].append(float(r.get("harvest_area") or "nan"))
                    except ValueError:
                        pass
            for adm, ys in years.items():
                if adm not in loc or len(ys) < MIN_YEARS:
                    continue
                lat, lon = loc[adm]
                if not LAT_MIN <= lat <= LAT_MAX:
                    continue
                reg = regions.setdefault(adm, {"country": cc, "lat": lat, "lon": lon, "crops": {}, "area": 0.0})
                reg["crops"][crop] = ys
                good = [a for a in areas[adm] if math.isfinite(a)]
                reg["area"] += sum(good) / len(good) if good else 0.0
    return regions


def select(regions: dict[str, dict[str, Any]], per_country: int) -> list[str]:
    by_cc: dict[str, list[str]] = defaultdict(list)
    for adm, r in regions.items():
        by_cc[r["country"]].append(adm)
    out: list[str] = []
    for ids in by_cc.values():
        ids.sort(key=lambda a: (-len(regions[a]["crops"]), -regions[a]["area"], a))
        out.extend(ids[:per_country])
    return sorted(out)


def build(adm: str, r: dict[str, Any]) -> tuple[dict[str, Any], dict[str, Any]]:
    fid = pack_id(adm)
    template = "iowa" if r["lon"] < -30 else "baragan"
    base = copy.deepcopy(json.loads((FARMS_DIR / f"{template}.json").read_text(encoding="utf-8")))
    weather, elev = fetch_farm_weather(r["lat"], r["lon"])
    soil = fetch_box(r["lat"], r["lon"])
    if not complete(soil):
        raise RuntimeError("incomplete SoilGrids response")
    meta = base["meta"]
    meta.update(
        id=fid, name=f"{adm} ({r['country']}, CY-Bench)", nameRo=f"{adm} ({r['country']})", country=r["country"],
        region=adm, lat=round(r["lat"], 4), lon=round(r["lon"], 4), calib={}, yieldVar={},
        inherited=["scenarios"], inheritedFrom=template,
    )
    if elev is not None:
        meta["elev"] = round(elev, 1)
    meta["note"] = f"CY-Bench benchmark region {adm}; weather NASA POWER, soil SoilGrids 2.0 at the centroid."
    if isinstance(meta.get("sources"), dict):
        meta["sources"] = {"yields": SOURCE, "weather": "NASA POWER daily", "soil": "SoilGrids 2.0 (0.2 deg box median)"}
    base["weather"] = weather
    base["soil"] = soil
    base.pop("ndvi", None)
    pack = {"schemaVersion": SCHEMA_VERSION, **{k: v for k, v in base.items() if k != "schemaVersion"}}
    crops = {
        c: {"unit": "t/ha", "years": {str(y): v for y, v in sorted(ys.items())}, **_summarise({str(y): v for y, v in ys.items()})}
        for c, ys in r["crops"].items()
    }
    val = {
        "schemaVersion": SCHEMA_VERSION, "farm": fid, "region": f"{adm} ({r['country']})", "source": SOURCE,
        "url": "https://doi.org/10.5281/zenodo.11502142", "verified": True,
        "retrieved": "CY-Bench yield_<crop>_<CC>.csv, harvest years 2001-2025", "crops": crops,
    }
    return pack, val


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--data", type=Path, required=True, help="directory holding maize/ and wheat/")
    ap.add_argument("--countries", help="comma-separated ISO2 codes (default: all)")
    ap.add_argument("--per-country", type=int, default=6)
    ap.add_argument("--list", action="store_true", help="print the selection and exit")
    a = ap.parse_args()
    cc = {c.strip().upper() for c in a.countries.split(",")} if a.countries else None
    regions = candidates(a.data, cc)
    chosen = select(regions, a.per_country)
    if a.list:
        for adm in chosen:
            r = regions[adm]
            print(f"{adm:12} {r['country']} {r['lat']:6.2f} {r['lon']:7.2f} " + " ".join(
                f"{c}:{len(v)}y" for c, v in sorted(r["crops"].items())))
        print(f"{len(chosen)} regions from {len({regions[x]['country'] for x in chosen})} countries")
        return
    for adm in chosen:
        fid = pack_id(adm)
        if (FARMS_DIR / f"{fid}.json").exists():
            print(f"{fid}: exists, skipped", flush=True)
            continue
        try:
            pack, val = build(adm, regions[adm])
        except Exception as exc:  # noqa: BLE001 - network: report and go on with the next region
            print(f"{fid}: failed ({str(exc)[:80]})", flush=True)
            continue
        atomic_write_json(VALIDATION_DIR / f"{fid}.json", val)
        atomic_write_json(FARMS_DIR / f"{fid}.json", pack)
        print(f"{fid}: {', '.join(sorted(val['crops']))}", flush=True)


if __name__ == "__main__":
    main()
