from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.budget import Budget, BudgetInvalid, BudgetRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Budget(**kw(i))


def kw(i):
    return dict(id='budget-0', account_id='ref-0', year=2000, limit=Decimal('5.50'), locked=False) if i == 0 else dict(id='budget-1', account_id='ref-1', year=2001, limit=Decimal('15.50'), locked=True) if i == 1 else dict(id='budget-2', account_id='ref-2', year=2002, limit=Decimal('25.50'), locked=False)


def test_roundtrip(tmp_path):
    repo = BudgetRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Budget.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    BudgetRepository(Store(tmp_path)).add(make(2))
    assert BudgetRepository(Store(tmp_path)).get('budget-2') == make(2)


def test_remove(tmp_path):
    repo = BudgetRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('budget-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = BudgetRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['budget-0', 'budget-1']
    assert [o.id for o in repo.page(2, 2)] == ['budget-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = BudgetRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(BudgetInvalid):
        obj.validate()
