from pipeline.outlook.fetch_current import published_days
from pipeline.power.fetch_weather import PARAM_MAP


def _payload(values_by_date: dict[str, float]) -> dict:
    return {"properties": {"parameter": {k: dict(values_by_date) for k in PARAM_MAP}}}


def test_published_days_stops_at_the_last_complete_day():
    p = _payload({"20260101": 1.0, "20260102": 2.0, "20260103": -999.0})
    assert published_days(p, 2026) == 2


def test_published_days_needs_every_parameter():
    p = _payload({"20260101": 1.0, "20260102": 2.0})
    p["properties"]["parameter"]["T2MDEW"]["20260102"] = -999.0
    assert published_days(p, 2026) == 1


def test_published_days_counts_from_first_january():
    p = _payload({"20260201": 1.0})
    assert published_days(p, 2026) == 32
