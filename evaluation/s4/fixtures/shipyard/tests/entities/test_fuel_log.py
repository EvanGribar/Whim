from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.fuel_log import FuelLog, FuelLogInvalid, FuelLogRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return FuelLog(**kw(i))


def kw(i):
    return dict(id='fuel_log-0', vehicle_id='ref-0', litres=Decimal('5.50'), cost=Decimal('5.50'), filled_on=date(2024, 1, 1)) if i == 0 else dict(id='fuel_log-1', vehicle_id='ref-1', litres=Decimal('15.50'), cost=Decimal('15.50'), filled_on=date(2024, 2, 2)) if i == 1 else dict(id='fuel_log-2', vehicle_id='ref-2', litres=Decimal('25.50'), cost=Decimal('25.50'), filled_on=date(2024, 3, 3))


def test_roundtrip(tmp_path):
    repo = FuelLogRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert FuelLog.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    FuelLogRepository(Store(tmp_path)).add(make(2))
    assert FuelLogRepository(Store(tmp_path)).get('fuel_log-2') == make(2)


def test_remove(tmp_path):
    repo = FuelLogRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('fuel_log-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = FuelLogRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['fuel_log-0', 'fuel_log-1']
    assert [o.id for o in repo.page(2, 2)] == ['fuel_log-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = FuelLogRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(FuelLogInvalid):
        obj.validate()
