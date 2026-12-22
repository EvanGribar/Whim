"""Depot records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'depots'


class DepotInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Depot:
    id: str
    code: str
    city: str
    country: str
    capacity: int
    open: bool = True

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.code or not self.code.replace('-', '').isalnum():
            errors.append('code must be alphanumeric')
        if len(self.code) > 6:
            errors.append('code is longer than 6')
        if not self.city.strip():
            errors.append('city is required')
        if len(self.city) > 80:
            errors.append('city is longer than 80')
        if self.country not in ('US', 'CA', 'MX', 'DE', 'NL', 'PL'):
            errors.append(f"country must be one of ('US', 'CA', 'MX', 'DE', 'NL', 'PL'), got {self.country!r}")
        if not (0 <= self.capacity <= 1000000):
            errors.append('capacity must be between 0 and 1000000')
        if errors:
            raise DepotInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'code': self.code,
            'city': self.city,
            'country': self.country,
            'capacity': self.capacity,
            'open': self.open,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Depot':
        obj = cls(
            id=str(d['id']),
            code=str(d['code']),
            city=str(d['city']),
            country=str(d['country']),
            capacity=int(d['capacity']),
            open=bool(d.get('open', True)),
        )
        obj.validate()
        return obj


class DepotRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Depot) -> Depot:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Depot:
        return Depot.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Depot]:
        return [Depot.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Depot]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'code', reverse: bool = False) -> list[Depot]:
        if key not in ('code', 'city', 'capacity', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Depot]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_open(self, value: bool = True) -> list[Depot]:
        return [o for o in self.all() if o.open is value]


def bulk_load(repo: DepotRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Depot.from_dict(row))
            loaded += 1
        except (DepotInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors
