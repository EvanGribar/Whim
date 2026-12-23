from decimal import Decimal

import pytest

from ledgerly.money import CurrencyMismatch, Money, convert, total


def test_of_rounds_to_minor_units():
    assert Money.of("10.005", "USD").amount == Decimal("10.01")
    assert Money.of("1234.5", "JPY").amount == Decimal("1235")


def test_add_requires_same_currency():
    with pytest.raises(CurrencyMismatch):
        Money.of(1, "USD") + Money.of(1, "EUR")


def test_allocate_spreads_remainder():
    parts = Money.of("10.00", "USD").allocate(3)
    assert [p.amount for p in parts] == [Decimal("3.34"), Decimal("3.33"), Decimal("3.33")]
    assert total(parts, "USD") == Money.of("10.00", "USD")


def test_convert_same_currency_is_identity():
    m = Money.of("5.00", "EUR")
    assert convert(m, "EUR") is m


def test_convert_through_usd():
    assert convert(Money.of("100.00", "EUR"), "USD").amount == Decimal("108.42")
