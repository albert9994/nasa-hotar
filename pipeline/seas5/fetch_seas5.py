"""ECMWF SEAS5 seasonal forecasts (hindcasts 1993-2016 + real-time forecasts 2017-) for every farm pack.

What it writes: ``apps/web/public/data/layers/<farm>/seas5.json`` with, for each initialisation year and month, the
ensemble of growing-season mean 2 m temperature and total precipitation **anomalies** (against the hindcast
climatology of the same init month and lead), member by member:

    {"initMonth": 3, "leads": [1, 2, 3, 4, 5, 6], "years": {"2012": {"t2m": [..51..], "tp": [..51..]}, ...}}

How the engine uses it (planned): a pre-planting forecast weights its analog years by how close each analog's
observed growing-season (T, P) anomaly is to the SEAS5 ensemble (`hotar_core::forecast::climate` holds the
kernel), the same way it already does for ENSO/NAO/IOD. A March initialisation is only known in March, so it
belongs to a **pre-planting** task (weather to the end of February known), not to the 1 January pre-season task.

Requirements (not in ``pipeline/requirements.txt``, because they are only needed for this step):

    pip install "cdsapi>=0.7" xarray netCDF4

and a free Copernicus Climate Data Store account: create it at https://cds.climate.copernicus.eu, accept the
licence of the dataset "Seasonal forecast monthly statistics on single levels", and put your key in ``~/.cdsapirc``:

    url: https://cds.climate.copernicus.eu/api
    key: <your-personal-access-token>

Usage:
    python -m pipeline.seas5.fetch_seas5 --farm iowa --init-month 3
    python -m pipeline.seas5.fetch_seas5 --all --init-month 3          # every farm pack
    python -m pipeline.seas5.fetch_seas5 --farm iowa --from-nc FILE    # parse an already downloaded file
"""

from __future__ import annotations

import argparse
import math
import sys
from pathlib import Path
from typing import Any

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from pipeline.common import FARMS_DIR, LAYERS_DIR, REPO_ROOT, atomic_write_json

DATASET = "seasonal-monthly-single-levels"
FIRST_YEAR = 1993
LAST_HINDCAST = 2016
CACHE_DIR = REPO_ROOT / "pipeline" / "cache" / "seas5"
# a 1.5 x 1.5 degree box around the farm: SEAS5 is distributed on a 1-degree grid
HALF_BOX = 0.75
# growing-season months covered by each init month (lead 1 = the init month itself)
SEASON_LEADS = {3: [2, 3, 4, 5, 6], 10: [1, 2, 3, 4, 5, 6]}


def _need(mod: str) -> Any:
    try:
        return __import__(mod)
    except ImportError:
        sys.exit(f"`{mod}` is not installed: pip install 'cdsapi>=0.7' xarray netCDF4 (see the module docstring)")


def request(lat: float, lon: float, init_month: int, years: list[int]) -> dict[str, Any]:
    return {
        "originating_centre": "ecmwf",
        "system": "51",
        "variable": ["2m_temperature", "total_precipitation"],
        "product_type": ["monthly_mean"],
        "year": [str(y) for y in years],
        "month": [f"{init_month:02d}"],
        "leadtime_month": [str(m) for m in range(1, 7)],
        "data_format": "netcdf",
        "area": [lat + HALF_BOX, lon - HALF_BOX, lat - HALF_BOX, lon + HALF_BOX],
    }


def download(farm_id: str, lat: float, lon: float, init_month: int, last_year: int) -> Path:
    cdsapi = _need("cdsapi")
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    out = CACHE_DIR / f"{farm_id}_m{init_month:02d}_{FIRST_YEAR}-{last_year}.nc"
    if out.exists():
        return out
    client = cdsapi.Client()  # reads ~/.cdsapirc; fails with the CDS's own message when the key is missing
    client.retrieve(DATASET, request(lat, lon, init_month, list(range(FIRST_YEAR, last_year + 1))), str(out))
    return out


def season_anomalies(nc_path: Path, init_month: int) -> dict[str, Any]:
    """Box-mean growing-season T (degC) and P (mm) per member and init year, as anomalies against the
    1993-2016 hindcast mean of the same init month."""
    xr = _need("xarray")
    ds = xr.open_dataset(nc_path)
    leads = SEASON_LEADS.get(init_month, list(range(1, 7)))
    # CDS netCDF: dims (number, forecast_reference_time, forecastMonth, latitude, longitude)
    sel = ds.sel(forecastMonth=leads).mean(dim=["latitude", "longitude"])
    t2m = sel["t2m"].mean("forecastMonth") - 273.15
    # tp is a mean rate in m/s: to mm over ~30.4 days per month, summed over the leads
    tp = (sel["tp"] * 1000.0 * 86400.0 * 30.4).sum("forecastMonth")
    years = [int(str(t)[:4]) for t in sel["forecast_reference_time"].values]
    hind = [i for i, y in enumerate(years) if y <= LAST_HINDCAST]
    t_clim = float(t2m.isel(forecast_reference_time=hind).mean())
    p_clim = float(tp.isel(forecast_reference_time=hind).mean())
    out: dict[str, Any] = {}
    for i, y in enumerate(years):
        tm = [round(float(v) - t_clim, 3) for v in t2m.isel(forecast_reference_time=i).values if math.isfinite(v)]
        pm = [round(float(v) - p_clim, 2) for v in tp.isel(forecast_reference_time=i).values if math.isfinite(v)]
        if tm and pm:
            out[str(y)] = {"t2m": tm, "tp": pm}
    return {
        "schemaVersion": 1,
        "source": "ECMWF SEAS5 (system 51) via Copernicus C3S CDS, dataset seasonal-monthly-single-levels",
        "initMonth": init_month,
        "leads": leads,
        "climatology": {"years": [FIRST_YEAR, LAST_HINDCAST], "t2mC": round(t_clim, 3), "tpMm": round(p_clim, 2)},
        "note": "Anomalies vs the hindcast mean of the same init month; hindcasts have 25 members, forecasts 51.",
        "years": out,
    }


def farms(selected: str | None) -> list[tuple[str, float, float]]:
    import json

    out = []
    for p in sorted(FARMS_DIR.glob("*.json")):
        if p.stem == "index" or (selected and p.stem != selected):
            continue
        meta = json.loads(p.read_text()).get("meta", {})
        if "lat" in meta and "lon" in meta:
            out.append((p.stem, float(meta["lat"]), float(meta["lon"])))
    return out


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    g = ap.add_mutually_exclusive_group(required=True)
    g.add_argument("--farm")
    g.add_argument("--all", action="store_true")
    ap.add_argument("--init-month", type=int, default=3, choices=sorted(SEASON_LEADS))
    ap.add_argument("--last-year", type=int, default=2025)
    ap.add_argument("--from-nc", type=Path, help="parse this netCDF instead of downloading (needs --farm)")
    a = ap.parse_args()
    todo = farms(None if a.all else a.farm)
    if not todo:
        sys.exit("no matching farm pack")
    for farm_id, lat, lon in todo:
        nc = a.from_nc if a.from_nc else download(farm_id, lat, lon, a.init_month, a.last_year)
        doc = season_anomalies(nc, a.init_month)
        out = LAYERS_DIR / farm_id / "seas5.json"
        out.parent.mkdir(parents=True, exist_ok=True)
        atomic_write_json(out, doc)
        print(f"wrote {out} ({len(doc['years'])} init years)")


if __name__ == "__main__":
    main()
