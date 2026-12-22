from datetime import date, time

import pytest

from shipyard.schedule import Window, estimate_delivery, parse_window, transit_days


def test_parse_window():
    assert parse_window("09:00-11:30") == Window(time(9), time(11, 30))
    with pytest.raises(ValueError):
        parse_window("11:00-09:00")


def test_transit_days():
    assert transit_days(8.5) == 2
    assert transit_days(20.0) == 3


def test_estimate_skips_weekend():
    assert estimate_delivery(date(2024, 5, 3), 8.5) == date(2024, 5, 7)
