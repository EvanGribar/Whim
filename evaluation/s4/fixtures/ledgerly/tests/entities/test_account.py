from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.account import Account, AccountInvalid, AccountRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Account(**kw(i))


def kw(i):
    return dict(id='account-0', number='C000', title='Sample 0', kind='asset', balance=Decimal('5.50')) if i == 0 else dict(id='account-1', number='C001', title='Sample 1', kind='liability', balance=Decimal('15.50')) if i == 1 else dict(id='account-2', number='C002', title='Sample 2', kind='equity', balance=Decimal('25.50'))


def test_roundtrip(tmp_path):
    repo = AccountRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Account.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    AccountRepository(Store(tmp_path)).add(make(2))
    assert AccountRepository(Store(tmp_path)).get('account-2') == make(2)


def test_remove(tmp_path):
    repo = AccountRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('account-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = AccountRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['account-0', 'account-1']
    assert [o.id for o in repo.page(2, 2)] == ['account-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = AccountRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(AccountInvalid):
        obj.validate()
