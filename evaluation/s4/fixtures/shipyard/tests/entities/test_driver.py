from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.driver import Driver, DriverInvalid, DriverRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return Driver(**kw(i))


def kw(i):
    return dict(id='driver-0', name='Sample 0', license_no='C000', depot_id='ref-0', hours_this_week=Decimal('5.50'), active=False) if i == 0 else dict(id='driver-1', name='Sample 1', license_no='C001', depot_id='ref-1', hours_this_week=Decimal('15.50'), active=True) if i == 1 else dict(id='driver-2', name='Sample 2', license_no='C002', depot_id='ref-2', hours_this_week=Decimal('25.50'), active=False)


def test_roundtrip(tmp_path):
    repo = DriverRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Driver.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    DriverRepository(Store(tmp_path)).add(make(2))
    assert DriverRepository(Store(tmp_path)).get('driver-2') == make(2)


def test_remove(tmp_path):
    repo = DriverRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('driver-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = DriverRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['driver-0', 'driver-1']
    assert [o.id for o in repo.page(2, 2)] == ['driver-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = DriverRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(DriverInvalid):
        obj.validate()
