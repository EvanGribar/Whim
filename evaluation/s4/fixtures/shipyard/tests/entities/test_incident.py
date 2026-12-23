from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.incident import Incident, IncidentInvalid, IncidentRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return Incident(**kw(i))


def kw(i):
    return dict(id='incident-0', shipment_id='Sample 0', kind='damage', reported_on=date(2024, 1, 1), claim_amount=Decimal('5.50')) if i == 0 else dict(id='incident-1', shipment_id='Sample 1', kind='loss', reported_on=date(2024, 2, 2), claim_amount=Decimal('15.50')) if i == 1 else dict(id='incident-2', shipment_id='Sample 2', kind='delay', reported_on=date(2024, 3, 3), claim_amount=Decimal('25.50'))


def test_roundtrip(tmp_path):
    repo = IncidentRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Incident.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    IncidentRepository(Store(tmp_path)).add(make(2))
    assert IncidentRepository(Store(tmp_path)).get('incident-2') == make(2)


def test_remove(tmp_path):
    repo = IncidentRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('incident-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = IncidentRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['incident-0', 'incident-1']
    assert [o.id for o in repo.page(2, 2)] == ['incident-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = IncidentRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(IncidentInvalid):
        obj.validate()
