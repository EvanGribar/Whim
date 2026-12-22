"""RateCard records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'rate_cards'


class RateCardInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class RateCard:
    id: str
    carrier_id: str
    zone: int
    per_kg: Decimal
    minimum: Decimal
    valid_from: date

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.carrier_id:
            errors.append('carrier_id is required')
        if not (1 <= self.zone <= 9):
            errors.append('zone must be between 1 and 9')
        if self.per_kg < Decimal('0'):
            errors.append('per_kg must be at least 0')
        if self.minimum < Decimal('0'):
            errors.append('minimum must be at least 0')
        if errors:
            raise RateCardInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'carrier_id': self.carrier_id,
            'zone': self.zone,
            'per_kg': str(self.per_kg),
            'minimum': str(self.minimum),
            'valid_from': self.valid_from.isoformat(),
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'RateCard':
        obj = cls(
            id=str(d['id']),
            carrier_id=str(d['carrier_id']),
            zone=int(d['zone']),
            per_kg=Decimal(str(d['per_kg'])),
            minimum=Decimal(str(d['minimum'])),
            valid_from=date.fromisoformat(d['valid_from']),
        )
        obj.validate()
        return obj


class RateCardRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: RateCard) -> RateCard:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> RateCard:
        return RateCard.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[RateCard]:
        return [RateCard.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[RateCard]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'zone', reverse: bool = False) -> list[RateCard]:
        if key not in ('zone', 'per_kg', 'minimum', 'valid_from', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[RateCard]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def valid_from_between(self, start: date, end: date) -> list[RateCard]:
        return [o for o in self.all() if start <= o.valid_from <= end]

    def for_carrier(self, carrier_id: str) -> list[RateCard]:
        return [o for o in self.all() if o.carrier_id == carrier_id]


def bulk_load(repo: RateCardRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(RateCard.from_dict(row))
            loaded += 1
        except (RateCardInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_per_kg(items: Iterable[RateCard]) -> Decimal:
    return sum((o.per_kg for o in items), Decimal('0'))


def sum_minimum(items: Iterable[RateCard]) -> Decimal:
    return sum((o.minimum for o in items), Decimal('0'))
