from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.pickup import Pickup, PickupInvalid, PickupRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return Pickup(**kw(i))


def kw(i):
    return dict(id='pickup-0', address_id='ref-0', window_start='Sample 0', window_end='Sample 0', scheduled_on=date(2024, 1, 1), done=False) if i == 0 else dict(id='pickup-1', address_id='ref-1', window_start='Sample 1', window_end='Sample 1', scheduled_on=date(2024, 2, 2), done=True) if i == 1 else dict(id='pickup-2', address_id='ref-2', window_start='Sample 2', window_end='Sample 2', scheduled_on=date(2024, 3, 3), done=False)


def test_roundtrip(tmp_path):
    repo = PickupRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Pickup.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    PickupRepository(Store(tmp_path)).add(make(2))
    assert PickupRepository(Store(tmp_path)).get('pickup-2') == make(2)


def test_remove(tmp_path):
    repo = PickupRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('pickup-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = PickupRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['pickup-0', 'pickup-1']
    assert [o.id for o in repo.page(2, 2)] == ['pickup-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = PickupRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(PickupInvalid):
        obj.validate()
