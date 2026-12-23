"""Vehicle records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'vehicles'


class VehicleInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Vehicle:
    id: str
    plate: str
    depot_id: str
    payload_kg: Decimal
    kind: str
    in_service: bool = True

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.plate or not self.plate.replace('-', '').isalnum():
            errors.append('plate must be alphanumeric')
        if len(self.plate) > 10:
            errors.append('plate is longer than 10')
        if not self.depot_id:
            errors.append('depot_id is required')
        if self.payload_kg < Decimal('0'):
            errors.append('payload_kg must be at least 0')
        if self.kind not in ('van', 'truck', 'trailer', 'bike'):
            errors.append(f"kind must be one of ('van', 'truck', 'trailer', 'bike'), got {self.kind!r}")
        if errors:
            raise VehicleInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'plate': self.plate,
            'depot_id': self.depot_id,
            'payload_kg': str(self.payload_kg),
            'kind': self.kind,
            'in_service': self.in_service,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Vehicle':
        obj = cls(
            id=str(d['id']),
            plate=str(d['plate']),
            depot_id=str(d['depot_id']),
            payload_kg=Decimal(str(d['payload_kg'])),
            kind=str(d['kind']),
            in_service=bool(d.get('in_service', True)),
        )
        obj.validate()
        return obj


class VehicleRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Vehicle) -> Vehicle:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Vehicle:
        return Vehicle.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Vehicle]:
        return [Vehicle.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Vehicle]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'plate', reverse: bool = False) -> list[Vehicle]:
        if key not in ('plate', 'payload_kg', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Vehicle]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_in_service(self, value: bool = True) -> list[Vehicle]:
        return [o for o in self.all() if o.in_service is value]

    def for_depot(self, depot_id: str) -> list[Vehicle]:
        return [o for o in self.all() if o.depot_id == depot_id]


def bulk_load(repo: VehicleRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Vehicle.from_dict(row))
            loaded += 1
        except (VehicleInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_payload_kg(items: Iterable[Vehicle]) -> Decimal:
    return sum((o.payload_kg for o in items), Decimal('0'))
