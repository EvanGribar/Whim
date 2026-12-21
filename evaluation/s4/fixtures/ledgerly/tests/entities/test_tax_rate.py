from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.tax_rate import TaxRate, TaxRateInvalid, TaxRateRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return TaxRate(**kw(i))


def kw(i):
    return dict(id='tax_rate-0', code='C000', percent=Decimal('5.50'), region='EU', effective_from=date(2024, 1, 1)) if i == 0 else dict(id='tax_rate-1', code='C001', percent=Decimal('15.50'), region='US', effective_from=date(2024, 2, 2)) if i == 1 else dict(id='tax_rate-2', code='C002', percent=Decimal('25.50'), region='UK', effective_from=date(2024, 3, 3))


def test_roundtrip(tmp_path):
    repo = TaxRateRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert TaxRate.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    TaxRateRepository(Store(tmp_path)).add(make(2))
    assert TaxRateRepository(Store(tmp_path)).get('tax_rate-2') == make(2)


def test_remove(tmp_path):
    repo = TaxRateRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('tax_rate-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = TaxRateRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['tax_rate-0', 'tax_rate-1']
    assert [o.id for o in repo.page(2, 2)] == ['tax_rate-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = TaxRateRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(TaxRateInvalid):
        obj.validate()
