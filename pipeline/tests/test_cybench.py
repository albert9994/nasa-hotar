"""Tests for pipeline.cybench.import_cybench selection (offline, synthetic CSVs)."""

from __future__ import annotations

from pathlib import Path

from pipeline.cybench.import_cybench import MIN_YEARS, candidates, pack_id, select


def _write(root: Path, crop: str, cc: str, rows: list[tuple[str, float, float, int, float]]) -> None:
    d = root / crop / cc
    d.mkdir(parents=True, exist_ok=True)
    locs = {(a, la, lo) for a, la, lo, _, _ in rows}
    (d / f"location_{crop}_{cc}.csv").write_text(
        "crop_name,adm_id,latitude,longitude\n" + "".join(f"{crop},{a},{la},{lo}\n" for a, la, lo in sorted(locs))
    )
    (d / f"yield_{crop}_{cc}.csv").write_text(
        "crop_name,country_code,adm_id,harvest_year,yield,harvest_area,production\n"
        + "".join(f"{crop},{cc},{a},{y},{v},{100 if a.endswith('1') else 900},0\n" for a, _, _, y, v in rows)
    )


def test_selection_filters_latitude_and_record_length(tmp_path: Path) -> None:
    years = range(2001, 2001 + MIN_YEARS)
    rows = (
        [("XX1", 45.0, 10.0, y, 5.0) for y in years]  # kept, small area
        + [("XX2", 46.0, 11.0, y, 6.0) for y in years]  # kept, large area: ranked first
        + [("XX3", 20.0, 11.0, y, 6.0) for y in years]  # tropics: dropped
        + [("XX4", 46.0, 12.0, y, 6.0) for y in list(years)[:-1]]  # one year short: dropped
    )
    _write(tmp_path, "maize", "XX", rows)
    regs = candidates(tmp_path, None)
    assert sorted(regs) == ["XX1", "XX2"]
    assert select(regs, 1) == ["XX2"]
    assert len(regs["XX1"]["crops"]["maize"]) == MIN_YEARS


def test_pack_id_is_filesystem_safe() -> None:
    assert pack_id("US-19-169") == "cyb_us_19_169"
