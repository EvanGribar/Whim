from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.reminder import Reminder, ReminderInvalid, ReminderRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Reminder(**kw(i))


def kw(i):
    return dict(id='reminder-0', invoice_id='Sample 0', level=1, sent_on=date(2024, 1, 1), channel='email') if i == 0 else dict(id='reminder-1', invoice_id='Sample 1', level=2, sent_on=date(2024, 2, 2), channel='letter') if i == 1 else dict(id='reminder-2', invoice_id='Sample 2', level=3, sent_on=date(2024, 3, 3), channel='phone')


def test_roundtrip(tmp_path):
    repo = ReminderRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Reminder.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    ReminderRepository(Store(tmp_path)).add(make(2))
    assert ReminderRepository(Store(tmp_path)).get('reminder-2') == make(2)


def test_remove(tmp_path):
    repo = ReminderRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('reminder-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = ReminderRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['reminder-0', 'reminder-1']
    assert [o.id for o in repo.page(2, 2)] == ['reminder-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = ReminderRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(ReminderInvalid):
        obj.validate()
