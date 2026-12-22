from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.maintenance import Maintenance, MaintenanceInvalid, MaintenanceRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return Maintenance(**kw(i))


def kw(i):
    return dict(id='maintenance-0', vehicle_id='ref-0', kind='service', due_on=date(2024, 1, 1), cost=Decimal('5.50'), completed=False) if i == 0 else dict(id='maintenance-1', vehicle_id='ref-1', kind='tyres', due_on=date(2024, 2, 2), cost=Decimal('15.50'), completed=True) if i == 1 else dict(id='maintenance-2', vehicle_id='ref-2', kind='brakes', due_on=date(2024, 3, 3), cost=Decimal('25.50'), completed=False)


def test_roundtrip(tmp_path):
    repo = MaintenanceRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Maintenance.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    MaintenanceRepository(Store(tmp_path)).add(make(2))
    assert MaintenanceRepository(Store(tmp_path)).get('maintenance-2') == make(2)


def test_remove(tmp_path):
    repo = MaintenanceRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('maintenance-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = MaintenanceRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['maintenance-0', 'maintenance-1']
    assert [o.id for o in repo.page(2, 2)] == ['maintenance-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = MaintenanceRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(MaintenanceInvalid):
        obj.validate()
