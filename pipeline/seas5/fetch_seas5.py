"""ECMWF SEAS5 seasonal forecasts (hindcasts 1993-2016 + real-time forecasts 2017-) for every farm pack.

What it writes: ``apps/web/public/data/layers/<farm>/seas5.json`` with, for each initialisation year and month, the
ensemble of growing-season mean 2 m temperature and total precipitation **anomalies** (against the hindcast
climatology of the same init month and lead), member by member:

    {"initMonth": 3, "leads": [1, 2, 3, 4, 5, 6], "years": {"2012": {"t2m": [..51..], "tp": [..51..]}, ...}}

How the engine uses it: the research row `hotar-hybrid-seas5` weights the pre-season analog years by how likely each
analog's observed growing-season (T, P) is under the SEAS5 ensemble (`hotar_core::forecast::seasonal`). Result: no
skill that clears zero, so the product does not use it (`docs/EXPERIMENTS.md`, item 3). A March initialisation is
only known in March, so scoring it on the 1 January pre-season task is generous to SEAS5.

Requirements (not in ``pipeline/requirements.txt``, because they are only needed for this step):

    pip install "cdsapi>=0.7" xarray netCDF4

and a free Copernicus Climate Data Store login, which is an **ECMWF account** (there is no separate SEAS5 login):

1. https://cds.climate.copernicus.eu -> "Login - Register" (top right) -> on accounts.ecmwf.int click
   "Register new user", fill the form, confirm the e-mail;
2. log in to the CDS, open the dataset "Seasonal forecast monthly statistics on single levels"
   (``seasonal-monthly-single-levels``), tab "Download", scroll to "Terms of use" and accept the licence;
3. copy the "Personal Access Token" from your CDS profile page (click your name, top right) into ``~/.cdsapirc``:

    url: https://cds.climate.copernicus.eu/api
    key: <your-personal-access-token>

Usage:
    python -m pipeline.seas5.fetch_seas5 --farm iowa --init-month 3
    python -m pipeline.seas5.fetch_seas5 --grids --init-month 3        # every farm pack, from 2 regional grids
    python -m pipeline.seas5.fetch_seas5 --all --init-month 3          # every farm pack, one request each (slow)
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
# regional grids [N, W, S, E]: every benchmark region lies in one of them; one queued CDS request each instead of one per
# region (a request waits ~40 min in the CDS queue whatever its area)
GRIDS: dict[str, list[float]] = {"europe": [61.0, -11.0, 34.0, 32.0], "conus": [50.0, -126.0, 24.0, -66.0]}
# growing-season months covered by each init month (lead 1 = the init month itself)
SEASON_LEADS = {3: [2, 3, 4, 5, 6], 10: [1, 2, 3, 4, 5, 6]}


def _need(mod: str) -> Any:
    try:
        return __import__(mod)
    except ImportError:
        sys.exit(f"`{mod}` is not installed: pip install 'cdsapi>=0.7' xarray netCDF4 (see the module docstring)")


def request(lat: float, lon: float, init_month: int, years: list[int], area: list[float] | None = None) -> dict[str, Any]:
    return {
        "originating_centre": "ecmwf",
        "system": "51",
        "variable": ["2m_temperature", "total_precipitation"],
        "product_type": ["monthly_mean"],
        "year": [str(y) for y in years],
        "month": [f"{init_month:02d}"],
        "leadtime_month": [str(m) for m in range(1, 7)],
        "data_format": "netcdf",
        "area": area or [lat + HALF_BOX, lon - HALF_BOX, lat - HALF_BOX, lon + HALF_BOX],
    }


def grid_of(lat: float, lon: float) -> str | None:
    for name, (n, w, so, e) in GRIDS.items():
        if so + HALF_BOX <= lat <= n - HALF_BOX and w + HALF_BOX <= lon <= e - HALF_BOX:
            return name
    return None


def download_grid(name: str, init_month: int, last_year: int) -> Path:
    cdsapi = _need("cdsapi")
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    out = CACHE_DIR / f"grid_{name}_m{init_month:02d}_{FIRST_YEAR}-{last_year}.nc"
    if not out.exists():
        req = request(0.0, 0.0, init_month, list(range(FIRST_YEAR, last_year + 1)), area=GRIDS[name])
        cdsapi.Client().retrieve(DATASET, req, str(out))
    return out


def download(farm_id: str, lat: float, lon: float, init_month: int, last_year: int) -> Path:
    cdsapi = _need("cdsapi")
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    out = CACHE_DIR / f"{farm_id}_m{init_month:02d}_{FIRST_YEAR}-{last_year}.nc"
    if out.exists():
        return out
    client = cdsapi.Client()  # reads ~/.cdsapirc; fails with the CDS's own message when the key is missing
    client.retrieve(DATASET, request(lat, lon, init_month, list(range(FIRST_YEAR, last_year + 1))), str(out))
    return out


def season_anomalies(
    nc_path: Path, init_month: int, lat: float | None = None, lon: float | None = None
) -> dict[str, Any]:
    """Box-mean growing-season T (degC) and P (mm) per member and init year, as anomalies against the
    1993-2016 hindcast mean of the same init month. With `lat`/`lon`, only the grid cells within `HALF_BOX` degrees
    of the point are averaged (the file is then a regional grid)."""
    xr = _need("xarray")
    ds = xr.open_dataset(nc_path)
    if lat is not None and lon is not None:
        near = (abs(ds["latitude"] - lat) <= HALF_BOX + 1e-6, abs(ds["longitude"] - lon) <= HALF_BOX + 1e-6)
        ds = ds.where(near[0], drop=True).where(near[1], drop=True)
        if ds.sizes.get("latitude", 0) == 0 or ds.sizes.get("longitude", 0) == 0:
            raise ValueError(f"no grid cell within {HALF_BOX} deg of {lat}, {lon}")
    leads = SEASON_LEADS.get(init_month, list(range(1, 7)))
    # CDS netCDF: dims (number, forecast_reference_time, forecastMonth, latitude, longitude)
    sel = ds.sel(forecastMonth=leads).mean(dim=["latitude", "longitude"])
    t2m = sel["t2m"].mean("forecastMonth") - 273.15
    # precipitation is a mean rate in m/s, named `tprate` in the CDS netCDF (`tp` in older conversions)
    rate = sel["tprate"] if "tprate" in sel else sel["tp"]
    # min_count: hindcast years have 25 members padded to 51 with NaN; a plain sum would turn those into 0 mm
    tp = (rate * 1000.0 * 86400.0 * 30.4).sum("forecastMonth", min_count=len(leads))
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
    g.add_argument("--grids", action="store_true", help="download the regional grids once, then cut out every farm")
    ap.add_argument("--init-month", type=int, default=3, choices=sorted(SEASON_LEADS))
    ap.add_argument("--last-year", type=int, default=2025)
    ap.add_argument("--from-nc", type=Path, help="parse this netCDF instead of downloading (needs --farm)")
    a = ap.parse_args()
    if a.grids:
        ncs: dict[str, Path] = {}
        for farm_id, lat, lon in farms(None):
            g = grid_of(lat, lon)
            if g is None:
                print(f"{farm_id}: outside the regional grids, skipped")
                continue
            if g not in ncs:
                ncs[g] = download_grid(g, a.init_month, a.last_year)
            doc = season_anomalies(ncs[g], a.init_month, lat, lon)
            out = LAYERS_DIR / farm_id / "seas5.json"
            out.parent.mkdir(parents=True, exist_ok=True)
            atomic_write_json(out, doc)
            print(f"wrote {out} ({len(doc['years'])} init years)")
        return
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
