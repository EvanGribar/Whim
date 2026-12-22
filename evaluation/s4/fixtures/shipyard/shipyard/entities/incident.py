"""Incident records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'incidents'


class IncidentInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Incident:
    id: str
    shipment_id: str
    kind: str
    reported_on: date
    claim_amount: Decimal

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.shipment_id.strip():
            errors.append('shipment_id is required')
        if len(self.shipment_id) > 40:
            errors.append('shipment_id is longer than 40')
        if self.kind not in ('damage', 'loss', 'delay', 'refused'):
            errors.append(f"kind must be one of ('damage', 'loss', 'delay', 'refused'), got {self.kind!r}")
        if self.claim_amount < Decimal('0'):
            errors.append('claim_amount must be at least 0')
        if errors:
            raise IncidentInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'shipment_id': self.shipment_id,
            'kind': self.kind,
            'reported_on': self.reported_on.isoformat(),
            'claim_amount': str(self.claim_amount),
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Incident':
        obj = cls(
            id=str(d['id']),
            shipment_id=str(d['shipment_id']),
            kind=str(d['kind']),
            reported_on=date.fromisoformat(d['reported_on']),
            claim_amount=Decimal(str(d['claim_amount'])),
        )
        obj.validate()
        return obj


class IncidentRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Incident) -> Incident:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Incident:
        return Incident.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Incident]:
        return [Incident.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Incident]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'shipment_id', reverse: bool = False) -> list[Incident]:
        if key not in ('shipment_id', 'reported_on', 'claim_amount', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Incident]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def reported_on_between(self, start: date, end: date) -> list[Incident]:
        return [o for o in self.all() if start <= o.reported_on <= end]


def bulk_load(repo: IncidentRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Incident.from_dict(row))
            loaded += 1
        except (IncidentInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_claim_amount(items: Iterable[Incident]) -> Decimal:
    return sum((o.claim_amount for o in items), Decimal('0'))
