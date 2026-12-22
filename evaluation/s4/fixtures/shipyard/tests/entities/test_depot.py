from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.depot import Depot, DepotInvalid, DepotRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return Depot(**kw(i))


def kw(i):
    return dict(id='depot-0', code='C000', city='Sample 0', country='US', capacity=0, open=False) if i == 0 else dict(id='depot-1', code='C001', city='Sample 1', country='CA', capacity=1, open=True) if i == 1 else dict(id='depot-2', code='C002', city='Sample 2', country='MX', capacity=2, open=False)


def test_roundtrip(tmp_path):
    repo = DepotRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Depot.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    DepotRepository(Store(tmp_path)).add(make(2))
    assert DepotRepository(Store(tmp_path)).get('depot-2') == make(2)


def test_remove(tmp_path):
    repo = DepotRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('depot-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = DepotRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['depot-0', 'depot-1']
    assert [o.id for o in repo.page(2, 2)] == ['depot-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = DepotRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(DepotInvalid):
        obj.validate()
