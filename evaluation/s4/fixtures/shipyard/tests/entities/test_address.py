from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.address import Address, AddressInvalid, AddressRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return Address(**kw(i))


def kw(i):
    return dict(id='address-0', customer_id='ref-0', line1='Sample 0', postcode='C000', country='US', residential=False) if i == 0 else dict(id='address-1', customer_id='ref-1', line1='Sample 1', postcode='C001', country='CA', residential=True) if i == 1 else dict(id='address-2', customer_id='ref-2', line1='Sample 2', postcode='C002', country='MX', residential=False)


def test_roundtrip(tmp_path):
    repo = AddressRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Address.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    AddressRepository(Store(tmp_path)).add(make(2))
    assert AddressRepository(Store(tmp_path)).get('address-2') == make(2)


def test_remove(tmp_path):
    repo = AddressRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('address-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = AddressRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['address-0', 'address-1']
    assert [o.id for o in repo.page(2, 2)] == ['address-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = AddressRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(AddressInvalid):
        obj.validate()
