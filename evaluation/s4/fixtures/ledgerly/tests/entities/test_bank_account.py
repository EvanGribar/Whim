from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.bank_account import BankAccount, BankAccountInvalid, BankAccountRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return BankAccount(**kw(i))


def kw(i):
    return dict(id='bank_account-0', name='Sample 0', iban='Sample 0', currency='USD', opening_balance=Decimal('5.50')) if i == 0 else dict(id='bank_account-1', name='Sample 1', iban='Sample 1', currency='EUR', opening_balance=Decimal('15.50')) if i == 1 else dict(id='bank_account-2', name='Sample 2', iban='Sample 2', currency='GBP', opening_balance=Decimal('25.50'))


def test_roundtrip(tmp_path):
    repo = BankAccountRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert BankAccount.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    BankAccountRepository(Store(tmp_path)).add(make(2))
    assert BankAccountRepository(Store(tmp_path)).get('bank_account-2') == make(2)


def test_remove(tmp_path):
    repo = BankAccountRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('bank_account-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = BankAccountRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['bank_account-0', 'bank_account-1']
    assert [o.id for o in repo.page(2, 2)] == ['bank_account-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = BankAccountRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(BankAccountInvalid):
        obj.validate()
