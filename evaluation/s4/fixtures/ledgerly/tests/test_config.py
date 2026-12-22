import pytest

from ledgerly.config import load, parse_bool, parse_duration


def test_durations():
    assert parse_duration("250ms") == 0.25
    assert parse_duration("2s") == 2.0
    assert parse_duration("5m") == 300.0
    assert parse_duration("3") == 3.0


def test_bools():
    assert parse_bool("yes") is True
    with pytest.raises(ValueError):
        parse_bool("maybe")


def test_env_override(monkeypatch, tmp_path):
    monkeypatch.setenv("LEDGERLY_BILLING_CURRENCY", "EUR")
    assert load(tmp_path / "missing.ini").get("billing", "currency") == "EUR"
