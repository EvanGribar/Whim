from datetime import date, timedelta
from decimal import Decimal

from ledgerly.dates import months_between
from ledgerly.invoices import Invoice, Line
from ledgerly.money import Money
from ledgerly.reports import revenue_by_period


def test_every_month_present_for_many_ranges():
    start = date(2023, 1, 1)
    for s in range(0, 700, 13):
        a = start + timedelta(days=s)
        for length in (0, 1, 27, 30, 31, 59, 200, 340, 365, 400):
            b = a + timedelta(days=length)
            labels = [p.label for p in months_between(a, b)]
            expected = []
            y, m = a.year, a.month
            while (y, m) <= (b.year, b.month):
                expected.append(f"{y:04d}-{m:02d}")
                y, m = (y + 1, 1) if m == 12 else (y, m + 1)
            assert labels == expected, (a, b)


def test_december_row_in_yearly_report():
    inv = Invoice("I1", "c1", "USD", date(2024, 12, 2), status="issued")
    inv.lines.append(Line("x", Decimal("1"), Money.of("10.00", "USD")))
    rows = revenue_by_period([inv], date(2024, 1, 1), date(2024, 12, 5), "USD")
    assert rows[-1].key == "2024-12"
    assert rows[-1].gross.amount == Decimal("10.00")
    assert len(rows) == 12
