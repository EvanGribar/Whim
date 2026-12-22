from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.customer import Customer, CustomerInvalid, CustomerRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Customer(**kw(i))


def kw(i):
    return dict(id='customer-0', name='Sample 0', email='user0@example.com', country='US', credit_limit=Decimal('5.50'), active=False) if i == 0 else dict(id='customer-1', name='Sample 1', email='user1@example.com', country='DE', credit_limit=Decimal('15.50'), active=True) if i == 1 else dict(id='customer-2', name='Sample 2', email='user2@example.com', country='GB', credit_limit=Decimal('25.50'), active=False)


def test_roundtrip(tmp_path):
    repo = CustomerRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Customer.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    CustomerRepository(Store(tmp_path)).add(make(2))
    assert CustomerRepository(Store(tmp_path)).get('customer-2') == make(2)


def test_remove(tmp_path):
    repo = CustomerRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('customer-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = CustomerRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['customer-0', 'customer-1']
    assert [o.id for o in repo.page(2, 2)] == ['customer-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = CustomerRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(CustomerInvalid):
        obj.validate()
