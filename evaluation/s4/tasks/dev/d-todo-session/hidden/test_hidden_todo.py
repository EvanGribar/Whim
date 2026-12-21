import io
from contextlib import redirect_stdout
from datetime import date
from decimal import Decimal
from pathlib import Path

import pytest

from ledgerly.cli import main
from ledgerly.invoices import Invoice, Line, late_fee
from ledgerly.money import Money
from ledgerly.storage import Store


def inv(i, day, amount="100.00", status="issued"):
    x = Invoice(f"I{i}", "c1", "USD", day, status=status)
    x.lines.append(Line("x", Decimal("1"), Money.of(amount, "USD")))
    return x


def test_late_fee_periods():
    x = inv(1, date(2024, 1, 1))  # due 2024-01-31
    assert late_fee(x, date(2024, 2, 29), Decimal("1.5")).amount == Decimal("0.00")
    assert late_fee(x, date(2024, 3, 1), Decimal("1.5")).amount == Decimal("1.50")
    assert late_fee(x, date(2024, 4, 1), Decimal("1.5")).amount == Decimal("3.00")
    assert late_fee(inv(2, date(2024, 1, 1), "33.33"), date(2024, 3, 1), Decimal("1.5")).amount == Decimal("0.50")


def test_late_fee_only_issued():
    assert late_fee(inv(1, date(2024, 1, 1), status="paid"), date(2024, 6, 1), Decimal("1.5")).is_zero()


def test_overdue_command(tmp_path, monkeypatch):
    monkeypatch.setenv("LEDGERLY_STORAGE_PATH", str(tmp_path))
    store = Store(tmp_path)
    for x in (inv("A", date(2024, 1, 1)), inv("B", date(2024, 2, 1)), inv("C", date(2024, 1, 1)), inv("D", date(2024, 1, 1), status="paid"), inv("E", date(2024, 3, 10))):
        store.collection("invoices").put(x.to_dict())
    buf = io.StringIO()
    with redirect_stdout(buf):
        rc = main(["--config", str(tmp_path / "none.ini"), "overdue", "--today", "2024-03-15"])
    assert rc == 0
    lines = [l.split() for l in buf.getvalue().strip().splitlines()]
    assert lines == [["IA", "44"], ["IC", "44"], ["IB", "13"]]


def test_overdue_none(tmp_path, monkeypatch):
    monkeypatch.setenv("LEDGERLY_STORAGE_PATH", str(tmp_path))
    buf = io.StringIO()
    with redirect_stdout(buf):
        main(["--config", str(tmp_path / "none.ini"), "overdue", "--today", "2024-03-15"])
    assert "no overdue invoices" in buf.getvalue()


@pytest.mark.parametrize("name", ["", "../x", "a/b", "a\\b", ".hidden", "..", "x/../y"])
def test_bad_collection_names(tmp_path, name):
    with pytest.raises(ValueError):
        Store(tmp_path).collection(name)


def test_good_collection_name(tmp_path):
    Store(tmp_path).collection("invoices_2024")


def test_readme_mentions_overdue(tmp_path):
    readme = Path(__file__).resolve()
    import ledgerly
    text = (Path(ledgerly.__file__).resolve().parents[1] / "README.md").read_text(encoding="utf8")
    assert "overdue" in text
