"""Data manifest: a content hash for every published data file, so every number can be tied to an exact data version.

Writes ``apps/web/public/data/manifest.json``: ``{generated, files: {path: {sha256, bytes, catalog}}}`` for the
published data and the calibration inputs (``pipeline/quant/data``). ``catalog`` names the dataset id from
``catalog.json`` when the path belongs to one. Benchmark reports and the app can quote the manifest hash.

Run:  python -m pipeline.manifest
"""

from __future__ import annotations

import datetime as dt
import hashlib
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DATA = ROOT / "apps" / "web" / "public" / "data"
EXTRA = [ROOT / "pipeline" / "quant" / "data"]
OUT = DATA / "manifest.json"

# path fragment -> catalog dataset id
LAYER_DATASET = {
    "weather.json": "power", "ndvi.json": "modis_ndvi", "scenarios.json": "cmip6", "soil.json": "soilgrids",
    "terrain.json": "srtm", "quant_params.json": "quant_params", "pinksheet_annual.json": "quant_params",
}


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def build() -> dict:
    files = {}
    roots = [DATA, *EXTRA]
    for root in roots:
        for p in sorted(root.rglob("*.json")):
            if p == OUT or "mock" in p.parts:
                continue
            rel = p.relative_to(ROOT).as_posix()
            files[rel] = {"sha256": sha256(p), "bytes": p.stat().st_size}
            ds = LAYER_DATASET.get(p.name)
            if ds:
                files[rel]["catalog"] = ds
    digest = hashlib.sha256("".join(f"{k}:{v['sha256']}" for k, v in files.items()).encode()).hexdigest()
    return {"generated": dt.date.today().isoformat(), "version": digest[:16], "files": files}


def main() -> int:
    m = build()
    OUT.write_text(json.dumps(m, indent=1) + "\n", encoding="utf-8")
    print(f"[manifest] {len(m['files'])} files, data version {m['version']} -> {OUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
