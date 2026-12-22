from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.holiday import Holiday, HolidayInvalid, HolidayRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return Holiday(**kw(i))


def kw(i):
    return dict(id='holiday-0', country='US', on=date(2024, 1, 1), name='Sample 0') if i == 0 else dict(id='holiday-1', country='CA', on=date(2024, 2, 2), name='Sample 1') if i == 1 else dict(id='holiday-2', country='MX', on=date(2024, 3, 3), name='Sample 2')


def test_roundtrip(tmp_path):
    repo = HolidayRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Holiday.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    HolidayRepository(Store(tmp_path)).add(make(2))
    assert HolidayRepository(Store(tmp_path)).get('holiday-2') == make(2)


def test_remove(tmp_path):
    repo = HolidayRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('holiday-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = HolidayRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['holiday-0', 'holiday-1']
    assert [o.id for o in repo.page(2, 2)] == ['holiday-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = HolidayRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(HolidayInvalid):
        obj.validate()
