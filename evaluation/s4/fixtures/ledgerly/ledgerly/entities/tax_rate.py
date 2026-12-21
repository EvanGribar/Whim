"""TaxRate records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'tax_rates'


class TaxRateInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class TaxRate:
    id: str
    code: str
    percent: Decimal
    region: str
    effective_from: date

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.code or not self.code.replace('-', '').isalnum():
            errors.append('code must be alphanumeric')
        if len(self.code) > 8:
            errors.append('code is longer than 8')
        if self.percent < Decimal('0'):
            errors.append('percent must be at least 0')
        if self.region not in ('EU', 'US', 'UK', 'APAC'):
            errors.append(f"region must be one of ('EU', 'US', 'UK', 'APAC'), got {self.region!r}")
        if errors:
            raise TaxRateInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'code': self.code,
            'percent': str(self.percent),
            'region': self.region,
            'effective_from': self.effective_from.isoformat(),
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'TaxRate':
        obj = cls(
            id=str(d['id']),
            code=str(d['code']),
            percent=Decimal(str(d['percent'])),
            region=str(d['region']),
            effective_from=date.fromisoformat(d['effective_from']),
        )
        obj.validate()
        return obj


class TaxRateRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: TaxRate) -> TaxRate:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> TaxRate:
        return TaxRate.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[TaxRate]:
        return [TaxRate.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[TaxRate]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'code', reverse: bool = False) -> list[TaxRate]:
        if key not in ('code', 'percent', 'effective_from', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[TaxRate]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def effective_from_between(self, start: date, end: date) -> list[TaxRate]:
        return [o for o in self.all() if start <= o.effective_from <= end]


def bulk_load(repo: TaxRateRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(TaxRate.from_dict(row))
            loaded += 1
        except (TaxRateInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_percent(items: Iterable[TaxRate]) -> Decimal:
    return sum((o.percent for o in items), Decimal('0'))
