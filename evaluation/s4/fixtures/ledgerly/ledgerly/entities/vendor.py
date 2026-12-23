"""Vendor records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'vendors'


class VendorInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Vendor:
    id: str
    name: str
    iban: str
    payment_terms: int
    preferred: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.name.strip():
            errors.append('name is required')
        if len(self.name) > 120:
            errors.append('name is longer than 120')
        if not self.iban.strip():
            errors.append('iban is required')
        if len(self.iban) > 34:
            errors.append('iban is longer than 34')
        if not (0 <= self.payment_terms <= 120):
            errors.append('payment_terms must be between 0 and 120')
        if errors:
            raise VendorInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'name': self.name,
            'iban': self.iban,
            'payment_terms': self.payment_terms,
            'preferred': self.preferred,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Vendor':
        obj = cls(
            id=str(d['id']),
            name=str(d['name']),
            iban=str(d['iban']),
            payment_terms=int(d['payment_terms']),
            preferred=bool(d.get('preferred', False)),
        )
        obj.validate()
        return obj


class VendorRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Vendor) -> Vendor:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Vendor:
        return Vendor.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Vendor]:
        return [Vendor.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Vendor]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'name', reverse: bool = False) -> list[Vendor]:
        if key not in ('name', 'iban', 'payment_terms', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Vendor]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_preferred(self, value: bool = True) -> list[Vendor]:
        return [o for o in self.all() if o.preferred is value]


def bulk_load(repo: VendorRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Vendor.from_dict(row))
            loaded += 1
        except (VendorInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors
