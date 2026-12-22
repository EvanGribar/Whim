from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.contract import Contract, ContractInvalid, ContractRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Contract(**kw(i))


def kw(i):
    return dict(id='contract-0', customer_id='ref-0', title='Sample 0', value=Decimal('5.50'), signed_on=date(2024, 1, 1), auto_renew=False) if i == 0 else dict(id='contract-1', customer_id='ref-1', title='Sample 1', value=Decimal('15.50'), signed_on=date(2024, 2, 2), auto_renew=True) if i == 1 else dict(id='contract-2', customer_id='ref-2', title='Sample 2', value=Decimal('25.50'), signed_on=date(2024, 3, 3), auto_renew=False)


def test_roundtrip(tmp_path):
    repo = ContractRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Contract.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    ContractRepository(Store(tmp_path)).add(make(2))
    assert ContractRepository(Store(tmp_path)).get('contract-2') == make(2)


def test_remove(tmp_path):
    repo = ContractRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('contract-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = ContractRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['contract-0', 'contract-1']
    assert [o.id for o in repo.page(2, 2)] == ['contract-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = ContractRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(ContractInvalid):
        obj.validate()
