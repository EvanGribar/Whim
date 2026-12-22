"""Customer records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'customers'


class CustomerInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Customer:
    id: str
    name: str
    email: str
    country: str
    credit_limit: Decimal
    active: bool = True

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.name.strip():
            errors.append('name is required')
        if len(self.name) > 120:
            errors.append('name is longer than 120')
        if '@' not in self.email or self.email.startswith('@') or self.email.endswith('@'):
            errors.append('email is not an email address')
        if self.country not in ('US', 'DE', 'GB', 'JP', 'CH', 'FR'):
            errors.append(f"country must be one of ('US', 'DE', 'GB', 'JP', 'CH', 'FR'), got {self.country!r}")
        if self.credit_limit < Decimal('0'):
            errors.append('credit_limit must be at least 0')
        if errors:
            raise CustomerInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'name': self.name,
            'email': self.email,
            'country': self.country,
            'credit_limit': str(self.credit_limit),
            'active': self.active,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Customer':
        obj = cls(
            id=str(d['id']),
            name=str(d['name']),
            email=str(d['email']),
            country=str(d['country']),
            credit_limit=Decimal(str(d['credit_limit'])),
            active=bool(d.get('active', True)),
        )
        obj.validate()
        return obj


class CustomerRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Customer) -> Customer:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Customer:
        return Customer.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Customer]:
        return [Customer.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Customer]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'name', reverse: bool = False) -> list[Customer]:
        if key not in ('name', 'credit_limit', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Customer]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_active(self, value: bool = True) -> list[Customer]:
        return [o for o in self.all() if o.active is value]


def bulk_load(repo: CustomerRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Customer.from_dict(row))
            loaded += 1
        except (CustomerInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_credit_limit(items: Iterable[Customer]) -> Decimal:
    return sum((o.credit_limit for o in items), Decimal('0'))
