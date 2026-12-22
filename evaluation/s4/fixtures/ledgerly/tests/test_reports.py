from datetime import date
from decimal import Decimal

from ledgerly.invoices import Invoice, Line
from ledgerly.money import Money
from ledgerly.reports import aging, revenue_by_period


def inv(i, day, amount, status="issued", currency="USD"):
    x = Invoice(f"I{i}", "c1", currency, day, status=status)
    x.lines.append(Line("x", Decimal("1"), Money.of(amount, currency)))
    return x


def test_revenue_by_period_skips_drafts_and_void():
    invs = [inv(1, date(2024, 1, 5), "10.00"), inv(2, date(2024, 1, 9), "5.00", "draft"), inv(3, date(2024, 2, 1), "7.00", "void")]
    rows = revenue_by_period(invs, date(2024, 1, 1), date(2024, 2, 29), "USD")
    assert [(r.key, r.count, r.gross.amount) for r in rows] == [("2024-01", 1, Decimal("10.00")), ("2024-02", 0, Decimal("0.00"))]


def test_aging_buckets():
    invs = [inv(1, date(2024, 1, 1), "10.00"), inv(2, date(2024, 3, 1), "20.00")]
    b = aging(invs, date(2024, 3, 15), "USD")
    assert b["current"].amount == Decimal("20.00")
    assert b["31-60"].amount == Decimal("10.00")
