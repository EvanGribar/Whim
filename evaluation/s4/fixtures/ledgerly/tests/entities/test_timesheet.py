from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.timesheet import Timesheet, TimesheetInvalid, TimesheetRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Timesheet(**kw(i))


def kw(i):
    return dict(id='timesheet-0', project_id='ref-0', employee_id='ref-0', hours=Decimal('5.50'), worked_on=date(2024, 1, 1), billable=False) if i == 0 else dict(id='timesheet-1', project_id='ref-1', employee_id='ref-1', hours=Decimal('15.50'), worked_on=date(2024, 2, 2), billable=True) if i == 1 else dict(id='timesheet-2', project_id='ref-2', employee_id='ref-2', hours=Decimal('25.50'), worked_on=date(2024, 3, 3), billable=False)


def test_roundtrip(tmp_path):
    repo = TimesheetRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Timesheet.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    TimesheetRepository(Store(tmp_path)).add(make(2))
    assert TimesheetRepository(Store(tmp_path)).get('timesheet-2') == make(2)


def test_remove(tmp_path):
    repo = TimesheetRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('timesheet-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = TimesheetRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['timesheet-0', 'timesheet-1']
    assert [o.id for o in repo.page(2, 2)] == ['timesheet-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = TimesheetRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(TimesheetInvalid):
        obj.validate()
