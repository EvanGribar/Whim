from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.contact import Contact, ContactInvalid, ContactRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return Contact(**kw(i))


def kw(i):
    return dict(id='contact-0', customer_id='ref-0', name='Sample 0', phone='Sample 0', primary=False) if i == 0 else dict(id='contact-1', customer_id='ref-1', name='Sample 1', phone='Sample 1', primary=True) if i == 1 else dict(id='contact-2', customer_id='ref-2', name='Sample 2', phone='Sample 2', primary=False)


def test_roundtrip(tmp_path):
    repo = ContactRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Contact.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    ContactRepository(Store(tmp_path)).add(make(2))
    assert ContactRepository(Store(tmp_path)).get('contact-2') == make(2)


def test_remove(tmp_path):
    repo = ContactRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('contact-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = ContactRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['contact-0', 'contact-1']
    assert [o.id for o in repo.page(2, 2)] == ['contact-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = ContactRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(ContactInvalid):
        obj.validate()
