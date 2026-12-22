"""Address records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'addresss'


class AddressInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Address:
    id: str
    customer_id: str
    line1: str
    postcode: str
    country: str
    residential: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.customer_id:
            errors.append('customer_id is required')
        if not self.line1.strip():
            errors.append('line1 is required')
        if len(self.line1) > 200:
            errors.append('line1 is longer than 200')
        if not self.postcode or not self.postcode.replace('-', '').isalnum():
            errors.append('postcode must be alphanumeric')
        if len(self.postcode) > 10:
            errors.append('postcode is longer than 10')
        if self.country not in ('US', 'CA', 'MX', 'DE', 'NL', 'PL'):
            errors.append(f"country must be one of ('US', 'CA', 'MX', 'DE', 'NL', 'PL'), got {self.country!r}")
        if errors:
            raise AddressInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'customer_id': self.customer_id,
            'line1': self.line1,
            'postcode': self.postcode,
            'country': self.country,
            'residential': self.residential,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Address':
        obj = cls(
            id=str(d['id']),
            customer_id=str(d['customer_id']),
            line1=str(d['line1']),
            postcode=str(d['postcode']),
            country=str(d['country']),
            residential=bool(d.get('residential', False)),
        )
        obj.validate()
        return obj


class AddressRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Address) -> Address:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Address:
        return Address.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Address]:
        return [Address.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Address]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'line1', reverse: bool = False) -> list[Address]:
        if key not in ('line1', 'postcode', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Address]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_residential(self, value: bool = True) -> list[Address]:
        return [o for o in self.all() if o.residential is value]

    def for_customer(self, customer_id: str) -> list[Address]:
        return [o for o in self.all() if o.customer_id == customer_id]


def bulk_load(repo: AddressRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Address.from_dict(row))
            loaded += 1
        except (AddressInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors
