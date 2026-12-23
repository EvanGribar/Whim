from datetime import date
from decimal import Decimal

import pytest

from shipyard.entities.rate_card import RateCard, RateCardInvalid, RateCardRepository, bulk_load
from shipyard.storage import Store


def make(i):
    return RateCard(**kw(i))


def kw(i):
    return dict(id='rate_card-0', carrier_id='ref-0', zone=1, per_kg=Decimal('5.50'), minimum=Decimal('5.50'), valid_from=date(2024, 1, 1)) if i == 0 else dict(id='rate_card-1', carrier_id='ref-1', zone=2, per_kg=Decimal('15.50'), minimum=Decimal('15.50'), valid_from=date(2024, 2, 2)) if i == 1 else dict(id='rate_card-2', carrier_id='ref-2', zone=3, per_kg=Decimal('25.50'), minimum=Decimal('25.50'), valid_from=date(2024, 3, 3))


def test_roundtrip(tmp_path):
    repo = RateCardRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert RateCard.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    RateCardRepository(Store(tmp_path)).add(make(2))
    assert RateCardRepository(Store(tmp_path)).get('rate_card-2') == make(2)


def test_remove(tmp_path):
    repo = RateCardRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('rate_card-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = RateCardRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['rate_card-0', 'rate_card-1']
    assert [o.id for o in repo.page(2, 2)] == ['rate_card-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = RateCardRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(RateCardInvalid):
        obj.validate()
