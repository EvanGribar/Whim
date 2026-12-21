"""WarehouseSlot records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'warehouse_slots'


class WarehouseSlotInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class WarehouseSlot:
    id: str
    depot_id: str
    aisle: str
    level: int
    occupied: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.depot_id:
            errors.append('depot_id is required')
        if not self.aisle or not self.aisle.replace('-', '').isalnum():
            errors.append('aisle must be alphanumeric')
        if len(self.aisle) > 4:
            errors.append('aisle is longer than 4')
        if not (0 <= self.level <= 12):
            errors.append('level must be between 0 and 12')
        if errors:
            raise WarehouseSlotInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'depot_id': self.depot_id,
            'aisle': self.aisle,
            'level': self.level,
            'occupied': self.occupied,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'WarehouseSlot':
        obj = cls(
            id=str(d['id']),
            depot_id=str(d['depot_id']),
            aisle=str(d['aisle']),
            level=int(d['level']),
            occupied=bool(d.get('occupied', False)),
        )
        obj.validate()
        return obj


class WarehouseSlotRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: WarehouseSlot) -> WarehouseSlot:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> WarehouseSlot:
        return WarehouseSlot.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[WarehouseSlot]:
        return [WarehouseSlot.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[WarehouseSlot]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'aisle', reverse: bool = False) -> list[WarehouseSlot]:
        if key not in ('aisle', 'level', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[WarehouseSlot]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_occupied(self, value: bool = True) -> list[WarehouseSlot]:
        return [o for o in self.all() if o.occupied is value]

    def for_depot(self, depot_id: str) -> list[WarehouseSlot]:
        return [o for o in self.all() if o.depot_id == depot_id]


def bulk_load(repo: WarehouseSlotRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(WarehouseSlot.from_dict(row))
            loaded += 1
        except (WarehouseSlotInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors
