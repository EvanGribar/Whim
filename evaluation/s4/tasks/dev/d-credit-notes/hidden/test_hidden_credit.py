from datetime import date
from decimal import Decimal

from ledgerly.dates import month_of
from ledgerly.invoices import Invoice, Line
from ledgerly.money import Money
from ledgerly.payments import Payment, allocate
from ledgerly.reports import aging, revenue_by_customer, revenue_by_period


def make(i, amount, kind="invoice", day=date(2024, 3, 5), cust="c1", status="issued"):
    inv = Invoice(f"I{i}", cust, "USD", day, status=status, kind=kind)
    inv.lines.append(Line("x", Decimal("1"), Money.of(amount, "USD"), Decimal("0.10")))
    return inv


def test_default_kind_and_roundtrip():
    inv = Invoice("I1", "c1", "USD", date(2024, 1, 1))
    assert inv.kind == "invoice"
    cn = make(2, "5.00", "credit_note")
    assert Invoice.from_dict(cn.to_dict()).kind == "credit_note"
    d = inv.to_dict()
    d.pop("kind", None)
    assert Invoice.from_dict(d).kind == "invoice"


def test_lines_stay_positive():
    cn = make(2, "5.00", "credit_note")
    assert cn.lines[0].unit_price.amount == Decimal("5.00")


def test_revenue_by_period_nets_credit_notes():
    rows = revenue_by_period([make(1, "100.00"), make(2, "30.00", "credit_note")], date(2024, 3, 1), date(2024, 3, 31), "USD")
    r = rows[0]
    assert r.net.amount == Decimal("70.00")
    assert r.tax.amount == Decimal("7.00")
    assert r.gross.amount == Decimal("77.00")


def test_revenue_by_customer_nets_credit_notes():
    rows = revenue_by_customer([make(1, "100.00"), make(2, "30.00", "credit_note"), make(3, "10.00", cust="c2")], month_of(date(2024, 3, 1)), "USD")
    by = {r.key: r.gross.amount for r in rows}
    assert by == {"c1": Decimal("77.00"), "c2": Decimal("11.00")}


def test_aging_counts_credit_notes_negative():
    b = aging([make(1, "100.00"), make(2, "30.00", "credit_note")], date(2024, 3, 10), "USD")
    assert b["current"].amount == Decimal("77.00")


def test_allocation_skips_credit_notes():
    cn = make(1, "50.00", "credit_note", day=date(2024, 1, 1))
    inv = make(2, "100.00", day=date(2024, 2, 1))
    p = Payment("p1", "c1", Money.of("110.00", "USD"), date(2024, 3, 1))
    applied = allocate(p, [cn, inv])
    assert "I1" not in applied
    assert cn.status == "issued"
    assert applied["I2"].amount == Decimal("110.00")
    assert inv.status == "paid"
