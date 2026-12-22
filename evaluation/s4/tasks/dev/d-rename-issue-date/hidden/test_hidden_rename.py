import subprocess
from datetime import date
from decimal import Decimal
from pathlib import Path

import ledgerly
from ledgerly.invoices import Invoice, Line
from ledgerly.money import Money

ROOT = Path(ledgerly.__file__).resolve().parents[1]


def test_new_attribute():
    inv = Invoice("I1", "c1", "USD", issue_date=date(2024, 1, 31))
    assert inv.issue_date == date(2024, 1, 31)
    assert not hasattr(inv, "issued_on")
    assert inv.due_on == date(2024, 3, 1)


def test_serialized_key_unchanged():
    inv = Invoice("I1", "c1", "USD", date(2024, 1, 31))
    d = inv.to_dict()
    assert d["issued_on"] == "2024-01-31"
    assert "issue_date" not in d
    assert Invoice.from_dict(d) == inv


def test_no_attribute_uses_left():
    hits = subprocess.run(["grep", "-rn", r"\.issued_on\b", "--include=*.py", str(ROOT / "ledgerly"), str(ROOT / "tests")], capture_output=True, text=True).stdout
    assert hits == "", hits


def test_reports_still_work():
    from ledgerly.reports import revenue_by_period
    x = Invoice("I1", "c1", "USD", date(2024, 2, 3), status="issued")
    x.lines.append(Line("x", Decimal("1"), Money.of("10.00", "USD")))
    rows = revenue_by_period([x], date(2024, 2, 1), date(2024, 2, 29), "USD")
    assert rows[0].gross.amount == Decimal("10.00")
