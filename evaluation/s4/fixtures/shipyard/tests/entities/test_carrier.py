from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.carrier import Carrier, CarrierInvalid, CarrierRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return Carrier(**kw(i))


def kw(i):
    return dict(id='carrier-0', name='Sample 0', scac='C000', mode='road', insured=False) if i == 0 else dict(id='carrier-1', name='Sample 1', scac='C001', mode='rail', insured=True) if i == 1 else dict(id='carrier-2', name='Sample 2', scac='C002', mode='air', insured=False)


def test_roundtrip(tmp_path):
    repo = CarrierRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Carrier.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    CarrierRepository(Store(tmp_path)).add(make(2))
    assert CarrierRepository(Store(tmp_path)).get('carrier-2') == make(2)


def test_remove(tmp_path):
    repo = CarrierRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('carrier-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = CarrierRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['carrier-0', 'carrier-1']
    assert [o.id for o in repo.page(2, 2)] == ['carrier-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = CarrierRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(CarrierInvalid):
        obj.validate()
