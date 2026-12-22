"""Product records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'products'


class ProductInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Product:
    id: str
    sku: str
    title: str
    unit_price: Decimal
    stock: int
    discontinued: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.sku or not self.sku.replace('-', '').isalnum():
            errors.append('sku must be alphanumeric')
        if len(self.sku) > 16:
            errors.append('sku is longer than 16')
        if not self.title.strip():
            errors.append('title is required')
        if len(self.title) > 200:
            errors.append('title is longer than 200')
        if self.unit_price < Decimal('0'):
            errors.append('unit_price must be at least 0')
        if not (0 <= self.stock <= 1000000):
            errors.append('stock must be between 0 and 1000000')
        if errors:
            raise ProductInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'sku': self.sku,
            'title': self.title,
            'unit_price': str(self.unit_price),
            'stock': self.stock,
            'discontinued': self.discontinued,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Product':
        obj = cls(
            id=str(d['id']),
            sku=str(d['sku']),
            title=str(d['title']),
            unit_price=Decimal(str(d['unit_price'])),
            stock=int(d['stock']),
            discontinued=bool(d.get('discontinued', False)),
        )
        obj.validate()
        return obj


class ProductRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Product) -> Product:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Product:
        return Product.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Product]:
        return [Product.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Product]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'sku', reverse: bool = False) -> list[Product]:
        if key not in ('sku', 'title', 'unit_price', 'stock', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Product]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_discontinued(self, value: bool = True) -> list[Product]:
        return [o for o in self.all() if o.discontinued is value]


def bulk_load(repo: ProductRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Product.from_dict(row))
            loaded += 1
        except (ProductInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_unit_price(items: Iterable[Product]) -> Decimal:
    return sum((o.unit_price for o in items), Decimal('0'))
