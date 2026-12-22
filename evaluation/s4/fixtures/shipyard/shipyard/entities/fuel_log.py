"""FuelLog records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'fuel_logs'


class FuelLogInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class FuelLog:
    id: str
    vehicle_id: str
    litres: Decimal
    cost: Decimal
    filled_on: date

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.vehicle_id:
            errors.append('vehicle_id is required')
        if self.litres < Decimal('0'):
            errors.append('litres must be at least 0')
        if self.cost < Decimal('0'):
            errors.append('cost must be at least 0')
        if errors:
            raise FuelLogInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'vehicle_id': self.vehicle_id,
            'litres': str(self.litres),
            'cost': str(self.cost),
            'filled_on': self.filled_on.isoformat(),
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'FuelLog':
        obj = cls(
            id=str(d['id']),
            vehicle_id=str(d['vehicle_id']),
            litres=Decimal(str(d['litres'])),
            cost=Decimal(str(d['cost'])),
            filled_on=date.fromisoformat(d['filled_on']),
        )
        obj.validate()
        return obj


class FuelLogRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: FuelLog) -> FuelLog:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> FuelLog:
        return FuelLog.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[FuelLog]:
        return [FuelLog.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[FuelLog]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'litres', reverse: bool = False) -> list[FuelLog]:
        if key not in ('litres', 'cost', 'filled_on', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[FuelLog]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def filled_on_between(self, start: date, end: date) -> list[FuelLog]:
        return [o for o in self.all() if start <= o.filled_on <= end]

    def for_vehicle(self, vehicle_id: str) -> list[FuelLog]:
        return [o for o in self.all() if o.vehicle_id == vehicle_id]


def bulk_load(repo: FuelLogRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(FuelLog.from_dict(row))
            loaded += 1
        except (FuelLogInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_litres(items: Iterable[FuelLog]) -> Decimal:
    return sum((o.litres for o in items), Decimal('0'))


def sum_cost(items: Iterable[FuelLog]) -> Decimal:
    return sum((o.cost for o in items), Decimal('0'))
