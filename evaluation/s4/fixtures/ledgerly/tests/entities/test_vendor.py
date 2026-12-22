from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.vendor import Vendor, VendorInvalid, VendorRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Vendor(**kw(i))


def kw(i):
    return dict(id='vendor-0', name='Sample 0', iban='Sample 0', payment_terms=0, preferred=False) if i == 0 else dict(id='vendor-1', name='Sample 1', iban='Sample 1', payment_terms=1, preferred=True) if i == 1 else dict(id='vendor-2', name='Sample 2', iban='Sample 2', payment_terms=2, preferred=False)


def test_roundtrip(tmp_path):
    repo = VendorRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Vendor.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    VendorRepository(Store(tmp_path)).add(make(2))
    assert VendorRepository(Store(tmp_path)).get('vendor-2') == make(2)


def test_remove(tmp_path):
    repo = VendorRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('vendor-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = VendorRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['vendor-0', 'vendor-1']
    assert [o.id for o in repo.page(2, 2)] == ['vendor-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = VendorRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(VendorInvalid):
        obj.validate()
