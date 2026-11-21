"""Data manifest: a content hash for every published data file, so every number can be tied to an exact data version.

Writes ``apps/web/public/data/manifest.json``: ``{generated, files: {path: {sha256, bytes, catalog}}}`` for the
published data and the calibration inputs (``pipeline/quant/data``). ``catalog`` names the dataset id from
``catalog.json`` when the path belongs to one. Benchmark reports and the app can quote the manifest hash.

Run:  python -m pipeline.manifest           (rewrite the manifest)
      python -m pipeline.manifest --check   (recompute and compare; exit 1 on any drift, writes nothing)
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import sys
from pathlib import Path

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from pipeline.common import atomic_write_json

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


def diff(committed: dict, fresh: dict) -> list[str]:
    """Human-readable differences between a committed manifest and a freshly computed one (empty = in sync)."""
    problems: list[str] = []
    old, new = committed.get("files", {}), fresh["files"]
    for path in sorted(set(old) | set(new)):
        if path not in new:
            problems.append(f"removed from disk but still listed: {path}")
        elif path not in old:
            problems.append(f"on disk but not in manifest: {path}")
        elif old[path].get("sha256") != new[path]["sha256"] or old[path].get("bytes") != new[path]["bytes"]:
            problems.append(f"stale hash: {path} (manifest {old[path].get('bytes')} B, disk {new[path]['bytes']} B)")
        elif old[path].get("catalog") != new[path].get("catalog"):
            problems.append(f"catalog id differs: {path}")
    if not problems and committed.get("version") != fresh["version"]:
        problems.append(f"version differs: manifest {committed.get('version')} vs computed {fresh['version']}")
    return problems


def check() -> int:
    """Recompute and compare against the committed manifest without writing. Returns the process exit code."""
    try:
        committed = json.loads(OUT.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        print(f"[manifest] cannot read {OUT.relative_to(ROOT)}: {exc}", file=sys.stderr)
        return 1
    problems = diff(committed, build())
    if problems:
        for line in problems:
            print(f"[manifest] {line}", file=sys.stderr)
        print(f"[manifest] FAILED: {len(problems)} problem(s); run `python -m pipeline.manifest` to regenerate", file=sys.stderr)
        return 1
    print(f"[manifest] OK: {len(committed['files'])} files, data version {committed['version']}")
    return 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--check", action="store_true", help="recompute and compare; exit 1 on drift; write nothing")
    args = ap.parse_args(argv)
    if args.check:
        return check()
    m = build()
    atomic_write_json(OUT, m, indent=1)
    print(f"[manifest] {len(m['files'])} files, data version {m['version']} -> {OUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
