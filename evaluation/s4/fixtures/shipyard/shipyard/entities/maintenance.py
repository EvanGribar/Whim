"""Maintenance records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'maintenances'


class MaintenanceInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Maintenance:
    id: str
    vehicle_id: str
    kind: str
    due_on: date
    cost: Decimal
    completed: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.vehicle_id:
            errors.append('vehicle_id is required')
        if self.kind not in ('service', 'tyres', 'brakes', 'inspection'):
            errors.append(f"kind must be one of ('service', 'tyres', 'brakes', 'inspection'), got {self.kind!r}")
        if self.cost < Decimal('0'):
            errors.append('cost must be at least 0')
        if errors:
            raise MaintenanceInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'vehicle_id': self.vehicle_id,
            'kind': self.kind,
            'due_on': self.due_on.isoformat(),
            'cost': str(self.cost),
            'completed': self.completed,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Maintenance':
        obj = cls(
            id=str(d['id']),
            vehicle_id=str(d['vehicle_id']),
            kind=str(d['kind']),
            due_on=date.fromisoformat(d['due_on']),
            cost=Decimal(str(d['cost'])),
            completed=bool(d.get('completed', False)),
        )
        obj.validate()
        return obj


class MaintenanceRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Maintenance) -> Maintenance:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Maintenance:
        return Maintenance.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Maintenance]:
        return [Maintenance.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Maintenance]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'due_on', reverse: bool = False) -> list[Maintenance]:
        if key not in ('due_on', 'cost', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Maintenance]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_completed(self, value: bool = True) -> list[Maintenance]:
        return [o for o in self.all() if o.completed is value]

    def due_on_between(self, start: date, end: date) -> list[Maintenance]:
        return [o for o in self.all() if start <= o.due_on <= end]

    def for_vehicle(self, vehicle_id: str) -> list[Maintenance]:
        return [o for o in self.all() if o.vehicle_id == vehicle_id]


def bulk_load(repo: MaintenanceRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Maintenance.from_dict(row))
            loaded += 1
        except (MaintenanceInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_cost(items: Iterable[Maintenance]) -> Decimal:
    return sum((o.cost for o in items), Decimal('0'))
