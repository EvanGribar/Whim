"""Driver records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'drivers'


class DriverInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Driver:
    id: str
    name: str
    license_no: str
    depot_id: str
    hours_this_week: Decimal
    active: bool = True

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.name.strip():
            errors.append('name is required')
        if len(self.name) > 120:
            errors.append('name is longer than 120')
        if not self.license_no or not self.license_no.replace('-', '').isalnum():
            errors.append('license_no must be alphanumeric')
        if len(self.license_no) > 16:
            errors.append('license_no is longer than 16')
        if not self.depot_id:
            errors.append('depot_id is required')
        if self.hours_this_week < Decimal('0'):
            errors.append('hours_this_week must be at least 0')
        if errors:
            raise DriverInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'name': self.name,
            'license_no': self.license_no,
            'depot_id': self.depot_id,
            'hours_this_week': str(self.hours_this_week),
            'active': self.active,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Driver':
        obj = cls(
            id=str(d['id']),
            name=str(d['name']),
            license_no=str(d['license_no']),
            depot_id=str(d['depot_id']),
            hours_this_week=Decimal(str(d['hours_this_week'])),
            active=bool(d.get('active', True)),
        )
        obj.validate()
        return obj


class DriverRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Driver) -> Driver:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Driver:
        return Driver.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Driver]:
        return [Driver.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Driver]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'name', reverse: bool = False) -> list[Driver]:
        if key not in ('name', 'license_no', 'hours_this_week', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Driver]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_active(self, value: bool = True) -> list[Driver]:
        return [o for o in self.all() if o.active is value]

    def for_depot(self, depot_id: str) -> list[Driver]:
        return [o for o in self.all() if o.depot_id == depot_id]


def bulk_load(repo: DriverRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Driver.from_dict(row))
            loaded += 1
        except (DriverInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_hours_this_week(items: Iterable[Driver]) -> Decimal:
    return sum((o.hours_this_week for o in items), Decimal('0'))
