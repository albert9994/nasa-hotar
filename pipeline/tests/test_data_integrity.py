"""Integrity of committed data and of the pipeline's write path (no network access needed)."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import pytest

from pipeline import common, manifest
from pipeline.common import (
    FARMS_DIR,
    LAYERS_DIR,
    PUBLIC_DATA_DIR,
    REPO_ROOT,
    SCHEMA_VERSION,
    VALIDATION_DIR,
    atomic_write_json,
    atomic_write_text,
)
from pipeline.quant import pinksheet

PACK_IDS = ("iowa", "kansas", "baragan", "vaslui", "dolj", "teleorman")


def _compact(data: object) -> str:
    return json.dumps(data, ensure_ascii=False, separators=(",", ":"))


def _pretty(data: object, indent: int) -> str:
    return json.dumps(data, ensure_ascii=False, indent=indent) + "\n"


# --- committed files are exactly what the pipeline writes ------------------------------------------------------


def test_committed_packs_equal_their_compact_reserialisation() -> None:
    """Packs are written by atomic_write_json (compact); a pretty-printed pack is 3x larger and un-reproducible."""
    packs = sorted(p for p in FARMS_DIR.glob("*.json") if p.name != "index.json")
    assert {p.stem for p in packs} >= set(PACK_IDS)
    for path in packs:
        text = path.read_text(encoding="utf-8")
        data = json.loads(text)
        assert text == _compact(data), f"{path.name} is not compact; run it through pipeline.common.atomic_write_json"
        # re-serialising must not change any value
        assert json.loads(_compact(data)) == data


def test_committed_compact_layers_equal_their_reserialisation() -> None:
    for name in ("weather.json", "ndvi.json"):
        for path in sorted(LAYERS_DIR.glob(f"*/{name}")):
            text = path.read_text(encoding="utf-8")
            assert text == _compact(json.loads(text)), f"{path} is not compact"


def test_pipeline_written_json_is_in_a_pipeline_format() -> None:
    """Every committed data file is the canonical output of one of the pipeline's writers (compact, indent 1 or 2)."""
    for path in sorted(PUBLIC_DATA_DIR.rglob("*.json")):
        if "mock" in path.parts or path.name in ("cropmap_meta.json", "catalog.satellite.json"):
            continue  # hand-curated / written by pipeline.prithvi with default separators
        text = path.read_text(encoding="utf-8")
        data = json.loads(text)
        assert text in (_compact(data), _pretty(data, 1), _pretty(data, 2)), f"{path} is not canonical pipeline output"


def test_committed_packs_and_validation_carry_schema_version() -> None:
    for fid in PACK_IDS:
        assert json.loads((FARMS_DIR / f"{fid}.json").read_text(encoding="utf-8"))["schemaVersion"] == SCHEMA_VERSION
        doc = json.loads((VALIDATION_DIR / f"{fid}.json").read_text(encoding="utf-8"))
        assert doc["schemaVersion"] == SCHEMA_VERSION
    summary = json.loads((VALIDATION_DIR / "summary.json").read_text(encoding="utf-8"))
    assert summary["schemaVersion"] == SCHEMA_VERSION


def test_build_single_pack_writes_schema_version(tmp_path: Path) -> None:
    from pipeline.build_packs import build_single_pack

    atomic_write_json(tmp_path / "layers" / "f" / "meta.json", {"id": "f", "name": "F"})
    pack = build_single_pack("f", layers_dir=tmp_path / "layers", farms_dir=tmp_path / "farms")
    assert pack is not None and list(pack)[0] == "schemaVersion" and pack["schemaVersion"] == SCHEMA_VERSION
    on_disk = json.loads((tmp_path / "farms" / "f.json").read_text(encoding="utf-8"))
    assert on_disk["schemaVersion"] == SCHEMA_VERSION


# --- manifest ---------------------------------------------------------------------------------------------------


def test_manifest_check_passes_on_committed_data() -> None:
    """`python -m pipeline.manifest --check` must exit 0: every committed data file matches manifest.json."""
    proc = subprocess.run(
        [sys.executable, "-m", "pipeline.manifest", "--check"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    assert proc.returncode == 0, proc.stderr + proc.stdout


def test_manifest_diff_detects_changed_added_and_removed_files() -> None:
    fresh = {"version": "v2", "files": {"a": {"sha256": "1", "bytes": 1}, "c": {"sha256": "3", "bytes": 3}}}
    committed = {"version": "v1", "files": {"a": {"sha256": "x", "bytes": 1}, "b": {"sha256": "2", "bytes": 2}}}
    problems = manifest.diff(committed, fresh)
    assert any("stale hash: a" in p for p in problems)
    assert any("removed from disk but still listed: b" in p for p in problems)
    assert any("not in manifest: c" in p for p in problems)
    assert manifest.diff(fresh, fresh) == []


def test_manifest_check_fails_on_one_modified_byte(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    data = tmp_path / "data"
    atomic_write_json(data / "x.json", {"v": 1})
    monkeypatch.setattr(manifest, "ROOT", tmp_path)
    monkeypatch.setattr(manifest, "DATA", data)
    monkeypatch.setattr(manifest, "EXTRA", [])
    monkeypatch.setattr(manifest, "OUT", data / "manifest.json")
    assert manifest.main([]) == 0
    assert manifest.main(["--check"]) == 0
    before = (data / "manifest.json").read_bytes()
    (data / "x.json").write_text('{"v":2}', encoding="utf-8")
    assert manifest.main(["--check"]) == 1
    assert (data / "manifest.json").read_bytes() == before  # --check never writes


# --- atomic writes ------------------------------------------------------------------------------------------------


def test_atomic_write_fsyncs_file_and_directory(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    import os

    synced: list[int] = []
    real = os.fsync
    monkeypatch.setattr(common.os, "fsync", lambda fd: (synced.append(fd), real(fd))[1])
    atomic_write_json(tmp_path / "a.json", {"k": [1, 2]})
    assert len(synced) == 2  # temp file, then the containing directory after the rename
    assert json.loads((tmp_path / "a.json").read_text(encoding="utf-8")) == {"k": [1, 2]}
    assert not [p for p in tmp_path.iterdir() if p.name.endswith(".tmp")]


def test_atomic_write_leaves_target_untouched_when_serialisation_fails(tmp_path: Path) -> None:
    target = tmp_path / "a.json"
    atomic_write_json(target, {"ok": True})
    with pytest.raises(TypeError):
        atomic_write_json(target, {"bad": object()})
    assert json.loads(target.read_text(encoding="utf-8")) == {"ok": True}
    assert [p.name for p in tmp_path.iterdir()] == ["a.json"]


def test_atomic_write_cleans_up_when_replace_fails(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    target = tmp_path / "a.json"
    atomic_write_json(target, {"ok": True})

    def boom(*_a: object, **_k: object) -> None:
        raise OSError("disk gone")

    monkeypatch.setattr(common.os, "replace", boom)
    with pytest.raises(OSError):
        atomic_write_text(target, "{}")
    assert json.loads(target.read_text(encoding="utf-8")) == {"ok": True}
    assert [p.name for p in tmp_path.iterdir()] == ["a.json"]


def test_atomic_write_json_formats(tmp_path: Path) -> None:
    atomic_write_json(tmp_path / "c.json", {"a": [1, "é"]})
    atomic_write_json(tmp_path / "p.json", {"a": [1]}, indent=1)
    assert (tmp_path / "c.json").read_text(encoding="utf-8") == '{"a":[1,"é"]}'
    assert (tmp_path / "p.json").read_text(encoding="utf-8") == '{\n "a": [\n  1\n ]\n}\n'


def test_fetch_caches_are_written_atomically_and_truncated_cache_is_refetched(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from pipeline.cmip6 import nex_gddp
    from pipeline.ndvi import fetch_ndvi

    monkeypatch.setattr(fetch_ndvi, "CACHE_DIR", tmp_path)
    (tmp_path / "f").mkdir()
    (tmp_path / "f" / "2020_1_16.json").write_text('[[1, 0.', encoding="utf-8")  # truncated by a killed run
    calls: list[str] = []

    def fake_request(lat: float, lon: float, band: str, year: int, d0: int, d1: int) -> list[dict]:
        calls.append(band)
        return [{"modis_date": "A2020001", "data": [5000]}]

    monkeypatch.setattr(fetch_ndvi, "_request", fake_request)
    out = fetch_ndvi.fetch_window("f", 45.0, 25.0, 2020, 1, 16)
    assert calls and out == [[1, None]]  # refetched instead of raising JSONDecodeError
    assert json.loads((tmp_path / "f" / "2020_1_16.json").read_text(encoding="utf-8")) == out

    monkeypatch.setattr(nex_gddp, "CACHE_DIR", tmp_path / "cmip")
    cat = tmp_path / "cmip" / "catalog"
    cat.mkdir(parents=True)
    (cat / "m_s_v.json").write_text('{"2020": "p', encoding="utf-8")
    monkeypatch.setattr(
        nex_gddp, "_get", lambda *a, **k: (_ for _ in ()).throw(RuntimeError("refetch attempted"))
    )
    with pytest.raises(RuntimeError, match="refetch attempted"):
        nex_gddp.list_files("m", "s", "v")
    assert not (cat / "m_s_v.json").exists()  # the truncated cache was discarded


# --- Pink Sheet extractor ----------------------------------------------------------------------------------------


def _pink_rows(drop: str | None = None, short: str | None = None) -> list[list]:
    names = [n for n in pinksheet.SERIES if n != drop]
    header: list = ["", *names, "Crude oil, average"]
    units: list = ["", *["$/mt"] * len(names), "$/bbl"]
    rows: list[list] = [["Updated on January 06, 2026"], [], header, units]
    for year in (2018.0, 2019.0, 2020.0, 2021.0):
        row: list = [year]
        for n in names:
            row.append(None if (n == short and year > 2020.0) else 100.0 + year - 2000)
        row.append(50.0)
        rows.append(row)
    return rows


def test_pinksheet_raises_on_missing_series() -> None:
    with pytest.raises(ValueError, match="Barley"):
        pinksheet._table(_pink_rows(drop="Barley"))


def test_pinksheet_raises_on_series_without_values() -> None:
    rows = _pink_rows()
    j = rows[2].index("Sorghum")
    for r in rows[4:]:
        r[j] = None
    with pytest.raises(ValueError, match="Sorghum"):
        pinksheet._table(rows)


def test_pinksheet_coverage_records_first_last_n() -> None:
    table, updated, _units = pinksheet._table(_pink_rows(short="Barley"))
    cov = pinksheet.coverage(table)
    assert cov["Barley"] == {"first": 2018, "last": 2020, "n": 3}
    assert cov["Maize"] == {"first": 2018, "last": 2021, "n": 4}
    assert updated.startswith("Updated")


def test_pinksheet_main_records_source_sha_and_coverage(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    src = tmp_path / "CMO.xlsx"
    src.write_bytes(b"not really an xlsx")
    rows = _pink_rows(short="Barley")
    monkeypatch.setattr(pinksheet, "read_sheet", lambda _p, _name: rows)
    monkeypatch.setattr(pinksheet, "OUT", tmp_path / "out" / "pinksheet_annual.json")
    assert pinksheet.main([str(src)]) == 0
    doc = json.loads(pinksheet.OUT.read_text(encoding="utf-8"))
    assert doc["sourceSha256"] == pinksheet.sha256_file(src) and len(doc["sourceSha256"]) == 64
    assert doc["coverage"]["nominal"]["Barley"]["last"] == 2020
    assert doc["coverage"]["real"]["Maize"]["n"] == 4
