"""Offline tests for the Stage 1D county pipeline: NASA POWER parsing, INS TEMPO parsing, county pack provenance."""

from __future__ import annotations

import datetime as dt
import json
from pathlib import Path
from typing import Any

import pytest

from pipeline.common import SCHEMA_VERSION, atomic_write_json
from pipeline.power import fetch_weather
from pipeline.power.fetch_weather import PARAM_MAP, parse_power_response
from pipeline.romania import expand_counties
from pipeline.romania.expand_counties import ROMANIA_41_COUNTIES, build_county_pack, fetch_tempo_county_yields
from pipeline.yields import fetch_yields

# --- NASA POWER fixture: 2019 (365 d), 2020 (leap, 366 d), 2021 (365 d), one calendar date absent from the payload ---

MISSING_DATE = "20200615"  # absent from every parameter: the record must stay calendar-complete
START, END = dt.date(2019, 1, 1), dt.date(2021, 12, 31)


def _days() -> list[dt.date]:
    return [START + dt.timedelta(days=i) for i in range((END - START).days + 1)]


def _payload(*, drop_param: str | None = None, all_999: str | None = None) -> dict[str, Any]:
    """Synthetic POWER payload whose T2M_MAX value encodes the date (so shifts are detectable)."""
    parameter: dict[str, dict[str, float]] = {}
    for power_key in PARAM_MAP:
        if power_key == drop_param:
            continue
        series: dict[str, float] = {}
        for d in _days():
            key = d.strftime("%Y%m%d")
            if key == MISSING_DATE:
                continue
            series[key] = -999.0 if power_key == all_999 else float(d.timetuple().tm_yday)
        parameter[power_key] = series
    # -999 sentinels: a leading one (nothing to carry forward from), a mid-record one, and one on the leap day
    parameter["T2M_MAX"]["20190101"] = -999.0
    parameter["T2M_MAX"]["20190301"] = -999.0
    parameter["T2M_MAX"]["20200229"] = -999.0
    parameter["PRECTOTCORR"]["20190102"] = -5.0  # negative rain is clipped
    parameter["GWETROOT"]["20190103"] = 1.7  # soil wetness is a 0-1 fraction
    return {"geometry": {"coordinates": [27.45, 44.55, 32.13]}, "properties": {"parameter": parameter}}


def test_power_year_lengths_and_leap_year() -> None:
    weather, elev = parse_power_response(_payload(), start_year=2019, end_year=2021)
    assert elev == 32.13
    assert sorted(weather) == ["2019", "2020", "2021"]
    assert [len(weather[y]["tmax"]) for y in ("2019", "2020", "2021")] == [365, 366, 365]
    for year in weather.values():
        assert set(year) == {out for out, _ in PARAM_MAP.values()}
        assert len({len(v) for v in year.values()}) == 1


def test_power_missing_date_is_filled_without_shifting_the_calendar() -> None:
    weather, _ = parse_power_response(_payload(), start_year=2019, end_year=2021)
    tmax = weather["2020"]["tmax"]
    doy = dt.date(2020, 6, 15).timetuple().tm_yday  # 167 in a leap year
    assert tmax[doy - 2] == doy - 1  # day before the gap
    assert tmax[doy - 1] == doy - 1  # the absent day carries the previous value forward
    assert tmax[doy] == doy + 1  # the day after still sits at its own day-of-year index (no shift)
    assert tmax[-1] == 366  # last day of the leap year is intact
    assert weather["2021"]["tmax"][0] == 1


def test_power_minus_999_is_carried_forward_not_averaged() -> None:
    weather, _ = parse_power_response(_payload(), start_year=2019, end_year=2021)
    tmax19 = weather["2019"]["tmax"]
    assert tmax19[0] == 2.0  # leading -999 takes the first valid value (no fabricated constant)
    assert tmax19[59] == tmax19[58] == 59.0  # 2019-03-01 (-999) repeats 2019-02-28
    assert weather["2020"]["tmax"][59] == 59.0  # leap day (-999) repeats 2020-02-28 (doy 59)
    assert weather["2020"]["tmax"][60] == 61.0  # 2020-03-01 follows at doy 61
    assert all(v > -900 for y in weather.values() for series in y.values() for v in series)


def test_power_clips_rain_and_soil_wetness() -> None:
    weather, _ = parse_power_response(_payload(), start_year=2019, end_year=2021)
    assert weather["2019"]["prcp"][1] == 0.0
    assert weather["2019"]["gwet"][2] == 1.0


def test_power_missing_parameter_or_dead_series_raises() -> None:
    with pytest.raises(ValueError, match="T2MDEW"):
        parse_power_response(_payload(drop_param="T2MDEW"), start_year=2019, end_year=2021)
    with pytest.raises(ValueError, match="no valid values"):
        parse_power_response(_payload(all_999="RH2M"), start_year=2019, end_year=2021)


def test_power_mostly_missing_series_raises() -> None:
    payload = _payload()
    for d in _days()[:300]:
        payload["properties"]["parameter"]["WS2M"][d.strftime("%Y%m%d")] = -999.0
    with pytest.raises(ValueError, match="WS2M"):
        parse_power_response(payload, start_year=2019, end_year=2021)


def test_power_null_values_are_missing_not_a_crash() -> None:
    payload = _payload()
    payload["properties"]["parameter"]["RH2M"]["20190110"] = None
    weather, _ = parse_power_response(payload, start_year=2019, end_year=2021)
    assert weather["2019"]["rh"][9] == weather["2019"]["rh"][8]


def test_county_weather_goes_through_the_shared_parser(monkeypatch: pytest.MonkeyPatch) -> None:
    class Resp:
        def raise_for_status(self) -> None: ...

        def json(self) -> dict[str, Any]:
            return _payload()

    monkeypatch.setattr(fetch_weather.requests, "get", lambda *a, **k: Resp())
    weather = expand_counties.fetch_nasa_power_daily(44.55, 27.45, 2019, 2021)
    assert "tdew" in weather["2020"] and len(weather["2020"]["tmax"]) == 366


# --- INS TEMPO fixture: AGR110A (yield kg/ha) and AGR108A (area ha), one county, two crops ---


def _matrix_meta(counties: list[str]) -> dict[str, Any]:
    def dim(code: int, labels: list[str]) -> dict[str, Any]:
        return {"dimCode": code, "options": [{"label": f"  {lbl} ", "nomItemId": 100 * code + i} for i, lbl in enumerate(labels)]}

    return {
        "details": {"matRegJ": 3},
        "dimensionsMap": [
            dim(1, ["Grau si secara", "Porumb boabe", "Rapita"]),
            dim(2, ["Total"]),
            dim(3, counties),
            dim(4, [f"Anul {y}" for y in range(2010, 2022)]),
            dim(5, ["Kilograme/hectar"]),
        ],
    }


def _pivot_csv(rows: list[tuple[str, int, str]]) -> str:
    # crop, owner, county, "Anul YYYY", unit, value  (header + junk rows are skipped by the parser)
    lines = ["Crop,Owner,County,Year,UM,Value", "short,row"]
    lines += [f'{crop} ,Total,Dolj,Anul {year},Kg,"{val}"' for crop, year, val in rows]
    return "\n".join(lines)


class _FakePost:
    def __init__(self, text: str) -> None:
        self.text = text

    def raise_for_status(self) -> None: ...


def test_tempo_query_parses_rows_and_skips_junk(monkeypatch: pytest.MonkeyPatch) -> None:
    csv_text = _pivot_csv([("Grau si secara", 2020, "4500"), ("Grau si secara", 2021, "n/a"), ("Porumb boabe", 2020, "6100.5")])
    monkeypatch.setattr(fetch_yields.requests, "post", lambda *a, **k: _FakePost(csv_text))
    out = fetch_yields._query("AGR110A", [100], 300, _matrix_meta(["Dolj"]))
    assert out == {("Grau si secara", 2020): 4500.0, ("Porumb boabe", 2020): 6100.5}


def _county(monkeypatch: pytest.MonkeyPatch, *, wheat_years: int, area_ha: float) -> dict[str, Any]:
    wheat = [("Grau si secara", y, str(4000 + 100 * (y - 2010))) for y in range(2010, 2010 + wheat_years)]
    maize = [("Porumb boabe", y, "0") for y in range(2010, 2022)]  # zero yield rows are dropped
    yield_rows = wheat + maize
    area_rows = [(c, y, str(area_ha)) for c, y, _ in yield_rows]
    texts = {"AGR110A": _pivot_csv(yield_rows), "AGR108A": _pivot_csv(area_rows)}
    monkeypatch.setattr(
        fetch_yields.requests, "post", lambda url, json=None, **k: _FakePost(texts[json["matCode"]])
    )
    meta = _matrix_meta(["Dolj"])
    return fetch_tempo_county_yields("dolj", "Dolj", "Județul Dolj", meta, meta)


def test_tempo_county_yields_convert_kg_to_t_and_filter(monkeypatch: pytest.MonkeyPatch) -> None:
    doc = _county(monkeypatch, wheat_years=12, area_ha=5000.0)
    assert doc["farm"] == "ro_dolj" and doc["verified"] is True
    wheat = doc["crops"]["wheat"]
    assert wheat["years"]["2010"] == 4.0 and wheat["years"]["2021"] == 5.1  # kg/ha -> t/ha
    assert wheat["areaHa"]["2015"] == 5000.0
    assert wheat["worstYear"] == {"year": 2010, "yield": 4.0}
    assert "maize" not in doc["crops"]  # kg <= 0 dropped, leaving < 8 years


def test_tempo_county_below_minimum_area_or_years_raises(monkeypatch: pytest.MonkeyPatch) -> None:
    with pytest.raises(ValueError, match="fewer than 8"):
        _county(monkeypatch, wheat_years=12, area_ha=1.0)  # all county-years under MIN_AREA_HA
    with pytest.raises(ValueError, match="fewer than 8"):
        _county(monkeypatch, wheat_years=5, area_ha=5000.0)  # too short a record


def test_tempo_unknown_county_label_raises() -> None:
    meta = _matrix_meta(["Alba"])
    with pytest.raises(KeyError, match="Dolj"):
        fetch_tempo_county_yields("dolj", "Dolj", "Județul Dolj", meta, meta)


# --- county pack provenance ---


def test_registry_has_41_counties_with_existing_templates() -> None:
    assert len(ROMANIA_41_COUNTIES) == 41
    for slug, (_label, _name, _lat, _lon, _elev, _slope, template) in ROMANIA_41_COUNTIES.items():
        assert (expand_counties.FARMS_DIR / f"{template}.json").exists(), slug


def _template_dir(tmp_path: Path, template: str, *, with_ndvi: bool) -> Path:
    pack: dict[str, Any] = {
        "schemaVersion": SCHEMA_VERSION,
        "meta": {"id": template, "name": "T", "nameRo": "T", "country": "RO", "calib": {"wheat": 1.1}, "yieldVar": {"wheat": 0.2}},
        "weather": {"2020": {"tmax": [1.0]}},
        "soil": {"sand": 30},
        "scenarios": {"source": "x"},
    }
    if with_ndvi:
        pack["ndvi"] = {"2020": [[1, 0.5]]}
    atomic_write_json(tmp_path / f"{template}.json", pack)
    return tmp_path


def test_county_pack_lists_inherited_layers_and_donor(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(expand_counties, "FARMS_DIR", _template_dir(tmp_path, "baragan", with_ndvi=True))
    monkeypatch.setattr(expand_counties, "fetch_nasa_power_daily", lambda lat, lon: {"2020": {"tmax": [9.0]}})
    pack = build_county_pack("calarasi")
    assert pack["schemaVersion"] == SCHEMA_VERSION
    assert pack["meta"]["id"] == "ro_calarasi" and pack["meta"]["calib"] == {}
    assert pack["meta"]["inherited"] == ["soil", "ndvi", "scenarios"]
    assert pack["meta"]["inheritedFrom"] == "baragan"
    assert pack["weather"] == {"2020": {"tmax": [9.0]}}  # county weather, not the donor's


def test_county_pack_does_not_claim_a_layer_the_donor_lacks(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(expand_counties, "FARMS_DIR", _template_dir(tmp_path, "vaslui", with_ndvi=False))
    pack = build_county_pack("iasi", fetch_live_weather=False)
    assert "ndvi" not in pack
    assert pack["meta"]["inherited"] == ["weather", "soil", "scenarios"]  # weather too when it was not fetched
    assert json.loads(json.dumps(pack)) == pack
