from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.vehicle import Vehicle, VehicleInvalid, VehicleRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return Vehicle(**kw(i))


def kw(i):
    return dict(id='vehicle-0', plate='C000', depot_id='ref-0', payload_kg=Decimal('5.50'), kind='van', in_service=False) if i == 0 else dict(id='vehicle-1', plate='C001', depot_id='ref-1', payload_kg=Decimal('15.50'), kind='truck', in_service=True) if i == 1 else dict(id='vehicle-2', plate='C002', depot_id='ref-2', payload_kg=Decimal('25.50'), kind='trailer', in_service=False)


def test_roundtrip(tmp_path):
    repo = VehicleRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Vehicle.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    VehicleRepository(Store(tmp_path)).add(make(2))
    assert VehicleRepository(Store(tmp_path)).get('vehicle-2') == make(2)


def test_remove(tmp_path):
    repo = VehicleRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('vehicle-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = VehicleRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['vehicle-0', 'vehicle-1']
    assert [o.id for o in repo.page(2, 2)] == ['vehicle-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = VehicleRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(VehicleInvalid):
        obj.validate()
