from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.subscription import Subscription, SubscriptionInvalid, SubscriptionRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Subscription(**kw(i))


def kw(i):
    return dict(id='subscription-0', customer_id='ref-0', plan='basic', seats=1, renews_on=date(2024, 1, 1), cancelled=False) if i == 0 else dict(id='subscription-1', customer_id='ref-1', plan='team', seats=2, renews_on=date(2024, 2, 2), cancelled=True) if i == 1 else dict(id='subscription-2', customer_id='ref-2', plan='business', seats=3, renews_on=date(2024, 3, 3), cancelled=False)


def test_roundtrip(tmp_path):
    repo = SubscriptionRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Subscription.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    SubscriptionRepository(Store(tmp_path)).add(make(2))
    assert SubscriptionRepository(Store(tmp_path)).get('subscription-2') == make(2)


def test_remove(tmp_path):
    repo = SubscriptionRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('subscription-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = SubscriptionRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['subscription-0', 'subscription-1']
    assert [o.id for o in repo.page(2, 2)] == ['subscription-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = SubscriptionRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(SubscriptionInvalid):
        obj.validate()
