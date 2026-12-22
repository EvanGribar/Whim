from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.warehouse_slot import WarehouseSlot, WarehouseSlotInvalid, WarehouseSlotRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return WarehouseSlot(**kw(i))


def kw(i):
    return dict(id='warehouse_slot-0', depot_id='ref-0', aisle='C000', level=0, occupied=False) if i == 0 else dict(id='warehouse_slot-1', depot_id='ref-1', aisle='C001', level=1, occupied=True) if i == 1 else dict(id='warehouse_slot-2', depot_id='ref-2', aisle='C002', level=2, occupied=False)


def test_roundtrip(tmp_path):
    repo = WarehouseSlotRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert WarehouseSlot.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    WarehouseSlotRepository(Store(tmp_path)).add(make(2))
    assert WarehouseSlotRepository(Store(tmp_path)).get('warehouse_slot-2') == make(2)


def test_remove(tmp_path):
    repo = WarehouseSlotRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('warehouse_slot-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = WarehouseSlotRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['warehouse_slot-0', 'warehouse_slot-1']
    assert [o.id for o in repo.page(2, 2)] == ['warehouse_slot-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = WarehouseSlotRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(WarehouseSlotInvalid):
        obj.validate()
