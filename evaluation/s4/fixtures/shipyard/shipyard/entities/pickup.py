"""Pickup records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'pickups'


class PickupInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Pickup:
    id: str
    address_id: str
    window_start: str
    window_end: str
    scheduled_on: date
    done: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.address_id:
            errors.append('address_id is required')
        if not self.window_start.strip():
            errors.append('window_start is required')
        if len(self.window_start) > 8:
            errors.append('window_start is longer than 8')
        if not self.window_end.strip():
            errors.append('window_end is required')
        if len(self.window_end) > 8:
            errors.append('window_end is longer than 8')
        if errors:
            raise PickupInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'address_id': self.address_id,
            'window_start': self.window_start,
            'window_end': self.window_end,
            'scheduled_on': self.scheduled_on.isoformat(),
            'done': self.done,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Pickup':
        obj = cls(
            id=str(d['id']),
            address_id=str(d['address_id']),
            window_start=str(d['window_start']),
            window_end=str(d['window_end']),
            scheduled_on=date.fromisoformat(d['scheduled_on']),
            done=bool(d.get('done', False)),
        )
        obj.validate()
        return obj


class PickupRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Pickup) -> Pickup:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Pickup:
        return Pickup.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Pickup]:
        return [Pickup.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Pickup]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'window_start', reverse: bool = False) -> list[Pickup]:
        if key not in ('window_start', 'window_end', 'scheduled_on', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Pickup]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_done(self, value: bool = True) -> list[Pickup]:
        return [o for o in self.all() if o.done is value]

    def scheduled_on_between(self, start: date, end: date) -> list[Pickup]:
        return [o for o in self.all() if start <= o.scheduled_on <= end]

    def for_address(self, address_id: str) -> list[Pickup]:
        return [o for o in self.all() if o.address_id == address_id]


def bulk_load(repo: PickupRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Pickup.from_dict(row))
            loaded += 1
        except (PickupInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors
