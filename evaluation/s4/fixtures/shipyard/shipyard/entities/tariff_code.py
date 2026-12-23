"""TariffCode records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'tariff_codes'


class TariffCodeInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class TariffCode:
    id: str
    code: str
    description: str
    duty_percent: Decimal

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.code or not self.code.replace('-', '').isalnum():
            errors.append('code must be alphanumeric')
        if len(self.code) > 10:
            errors.append('code is longer than 10')
        if not self.description.strip():
            errors.append('description is required')
        if len(self.description) > 200:
            errors.append('description is longer than 200')
        if self.duty_percent < Decimal('0'):
            errors.append('duty_percent must be at least 0')
        if errors:
            raise TariffCodeInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'code': self.code,
            'description': self.description,
            'duty_percent': str(self.duty_percent),
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'TariffCode':
        obj = cls(
            id=str(d['id']),
            code=str(d['code']),
            description=str(d['description']),
            duty_percent=Decimal(str(d['duty_percent'])),
        )
        obj.validate()
        return obj


class TariffCodeRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: TariffCode) -> TariffCode:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> TariffCode:
        return TariffCode.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[TariffCode]:
        return [TariffCode.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[TariffCode]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'code', reverse: bool = False) -> list[TariffCode]:
        if key not in ('code', 'description', 'duty_percent', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[TariffCode]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]


def bulk_load(repo: TariffCodeRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(TariffCode.from_dict(row))
            loaded += 1
        except (TariffCodeInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_duty_percent(items: Iterable[TariffCode]) -> Decimal:
    return sum((o.duty_percent for o in items), Decimal('0'))
