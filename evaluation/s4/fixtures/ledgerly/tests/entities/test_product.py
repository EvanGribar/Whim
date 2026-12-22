from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.product import Product, ProductInvalid, ProductRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Product(**kw(i))


def kw(i):
    return dict(id='product-0', sku='C000', title='Sample 0', unit_price=Decimal('5.50'), stock=0, discontinued=False) if i == 0 else dict(id='product-1', sku='C001', title='Sample 1', unit_price=Decimal('15.50'), stock=1, discontinued=True) if i == 1 else dict(id='product-2', sku='C002', title='Sample 2', unit_price=Decimal('25.50'), stock=2, discontinued=False)


def test_roundtrip(tmp_path):
    repo = ProductRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Product.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    ProductRepository(Store(tmp_path)).add(make(2))
    assert ProductRepository(Store(tmp_path)).get('product-2') == make(2)


def test_remove(tmp_path):
    repo = ProductRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('product-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = ProductRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['product-0', 'product-1']
    assert [o.id for o in repo.page(2, 2)] == ['product-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = ProductRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(ProductInvalid):
        obj.validate()
