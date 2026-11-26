"""Write the ``location_<crop>_<CC>.csv`` files CY-Bench v1.0 does not ship, from public centroid tables.

CY-Bench's ``adm_id`` is a NUTS code for European countries (e.g. ``FR102``, ``PL21``) and ``US-<state>-<county>``
FIPS for the US. Centroids:

* NUTS: Eurostat GISCO label points ``NUTS_LB_<year>_4326.geojson`` (2016, then 2021 for codes missing in 2016),
  https://gisco-services.ec.europa.eu/distribution/v2/nuts/ (c) EuroGeographics for the administrative boundaries;
* US counties: Census Bureau 2020 Gazetteer ``2020_Gaz_counties_national.txt`` (internal point lat/lon).

Regions of other countries (codes not in either table) get no location and are skipped by the importer.

Usage:
    python -m pipeline.cybench.locations --data pipeline/cache/cybench/data/cybench-data --geo pipeline/cache/cybench/geo
"""

from __future__ import annotations

import argparse
import csv
import json
from pathlib import Path


def nuts_points(geo: Path) -> dict[str, tuple[float, float]]:
    out: dict[str, tuple[float, float]] = {}
    for year in ("2016", "2021"):
        p = geo / f"nuts_lb_{year}.geojson"
        if not p.exists():
            continue
        for f in json.loads(p.read_text())["features"]:
            code = f["properties"].get("NUTS_ID")
            lon, lat = f["geometry"]["coordinates"][:2]
            if code and code not in out:
                out[code] = (float(lat), float(lon))
    return out


def us_points(geo: Path) -> dict[str, tuple[float, float]]:
    p = geo / "2020_Gaz_counties_national.txt"
    out: dict[str, tuple[float, float]] = {}
    if not p.exists():
        return out
    with p.open(encoding="latin-1") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            r = {k.strip(): v.strip() for k, v in r.items() if k}
            geoid = r["GEOID"]
            out[f"US-{geoid[:2]}-{geoid[2:]}"] = (float(r["INTPTLAT"]), float(r["INTPTLONG"]))
    return out


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--data", type=Path, required=True)
    ap.add_argument("--geo", type=Path, required=True)
    a = ap.parse_args()
    pts = nuts_points(a.geo) | us_points(a.geo)
    for yf in sorted(a.data.glob("*/*/yield_*.csv")):
        crop, cc = yf.parent.parent.name, yf.parent.name
        with yf.open(newline="", encoding="utf-8") as f:
            adms = sorted({r["adm_id"] for r in csv.DictReader(f)})
        found = [(adm, *pts[adm]) for adm in adms if adm in pts]
        out = yf.parent / f"location_{crop}_{cc}.csv"
        with out.open("w", newline="", encoding="utf-8") as f:
            w = csv.writer(f)
            w.writerow(["crop_name", "adm_id", "latitude", "longitude"])
            for adm, lat, lon in found:
                w.writerow([crop, adm, f"{lat:.5f}", f"{lon:.5f}"])
        print(f"{crop}/{cc}: {len(found)}/{len(adms)} regions located")


if __name__ == "__main__":
    main()
