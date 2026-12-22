from datetime import date

import pytest

from ledgerly.dates import Period, add_days, month_of, months_between, parse_date, quarter_of


def test_parse_formats():
    assert parse_date("2024-03-01") == date(2024, 3, 1)
    assert parse_date("3/1/2024") == date(2024, 3, 1)
    with pytest.raises(ValueError):
        parse_date("March 1")


def test_month_and_quarter():
    assert month_of(date(2024, 2, 10)) == Period(date(2024, 2, 1), date(2024, 2, 29))
    assert quarter_of(date(2024, 5, 3)) == Period(date(2024, 4, 1), date(2024, 6, 30))


def test_months_between():
    labels = [p.label for p in months_between(date(2024, 11, 15), date(2025, 1, 2))]
    assert labels == ["2024-11", "2024-12", "2025-01"]


def test_business_days_skip_weekends():
    assert add_days(date(2024, 3, 1), 1, business=True) == date(2024, 3, 4)
