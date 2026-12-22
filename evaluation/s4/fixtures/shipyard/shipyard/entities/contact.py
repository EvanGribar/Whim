"""Contact records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'contacts'


class ContactInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Contact:
    id: str
    customer_id: str
    name: str
    phone: str
    primary: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.customer_id:
            errors.append('customer_id is required')
        if not self.name.strip():
            errors.append('name is required')
        if len(self.name) > 120:
            errors.append('name is longer than 120')
        if not self.phone.strip():
            errors.append('phone is required')
        if len(self.phone) > 20:
            errors.append('phone is longer than 20')
        if errors:
            raise ContactInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'customer_id': self.customer_id,
            'name': self.name,
            'phone': self.phone,
            'primary': self.primary,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Contact':
        obj = cls(
            id=str(d['id']),
            customer_id=str(d['customer_id']),
            name=str(d['name']),
            phone=str(d['phone']),
            primary=bool(d.get('primary', False)),
        )
        obj.validate()
        return obj


class ContactRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Contact) -> Contact:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Contact:
        return Contact.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Contact]:
        return [Contact.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Contact]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'name', reverse: bool = False) -> list[Contact]:
        if key not in ('name', 'phone', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Contact]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_primary(self, value: bool = True) -> list[Contact]:
        return [o for o in self.all() if o.primary is value]

    def for_customer(self, customer_id: str) -> list[Contact]:
        return [o for o in self.all() if o.customer_id == customer_id]


def bulk_load(repo: ContactRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Contact.from_dict(row))
            loaded += 1
        except (ContactInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors
