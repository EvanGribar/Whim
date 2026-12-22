from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.expense import Expense, ExpenseInvalid, ExpenseRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Expense(**kw(i))


def kw(i):
    return dict(id='expense-0', vendor_id='ref-0', amount=Decimal('5.50'), category='travel', incurred_on=date(2024, 1, 1), reimbursable=False) if i == 0 else dict(id='expense-1', vendor_id='ref-1', amount=Decimal('15.50'), category='software', incurred_on=date(2024, 2, 2), reimbursable=True) if i == 1 else dict(id='expense-2', vendor_id='ref-2', amount=Decimal('25.50'), category='office', incurred_on=date(2024, 3, 3), reimbursable=False)


def test_roundtrip(tmp_path):
    repo = ExpenseRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Expense.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    ExpenseRepository(Store(tmp_path)).add(make(2))
    assert ExpenseRepository(Store(tmp_path)).get('expense-2') == make(2)


def test_remove(tmp_path):
    repo = ExpenseRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('expense-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = ExpenseRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['expense-0', 'expense-1']
    assert [o.id for o in repo.page(2, 2)] == ['expense-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = ExpenseRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(ExpenseInvalid):
        obj.validate()
