from datetime import date
from decimal import Decimal

import pytest

from ledgerly.invoices import InvalidTransition, Invoice, Line
from ledgerly.money import Money


def make():
    inv = Invoice("INV-1", "c1", "USD", date(2024, 1, 31))
    inv.lines.append(Line("Consulting", Decimal("3"), Money.of("100.00", "USD"), Decimal("0.19")))
    inv.lines.append(Line("Travel", Decimal("1"), Money.of("45.50", "USD")))
    return inv


def test_totals():
    inv = make()
    assert inv.net == Money.of("345.50", "USD")
    assert inv.tax == Money.of("57.00", "USD")
    assert inv.gross == Money.of("402.50", "USD")


def test_transitions():
    inv = make()
    inv.transition("issued")
    inv.transition("paid")
    with pytest.raises(InvalidTransition):
        inv.transition("void")


def test_roundtrip():
    inv = make()
    assert Invoice.from_dict(inv.to_dict()) == inv


def test_due_date():
    assert make().due_on == date(2024, 3, 1)
