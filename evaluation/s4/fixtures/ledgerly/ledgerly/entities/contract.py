"""Contract records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'contracts'


class ContractInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Contract:
    id: str
    customer_id: str
    title: str
    value: Decimal
    signed_on: date
    auto_renew: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.customer_id:
            errors.append('customer_id is required')
        if not self.title.strip():
            errors.append('title is required')
        if len(self.title) > 200:
            errors.append('title is longer than 200')
        if self.value < Decimal('0'):
            errors.append('value must be at least 0')
        if errors:
            raise ContractInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'customer_id': self.customer_id,
            'title': self.title,
            'value': str(self.value),
            'signed_on': self.signed_on.isoformat(),
            'auto_renew': self.auto_renew,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Contract':
        obj = cls(
            id=str(d['id']),
            customer_id=str(d['customer_id']),
            title=str(d['title']),
            value=Decimal(str(d['value'])),
            signed_on=date.fromisoformat(d['signed_on']),
            auto_renew=bool(d.get('auto_renew', False)),
        )
        obj.validate()
        return obj


class ContractRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Contract) -> Contract:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Contract:
        return Contract.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Contract]:
        return [Contract.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Contract]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'title', reverse: bool = False) -> list[Contract]:
        if key not in ('title', 'value', 'signed_on', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Contract]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_auto_renew(self, value: bool = True) -> list[Contract]:
        return [o for o in self.all() if o.auto_renew is value]

    def signed_on_between(self, start: date, end: date) -> list[Contract]:
        return [o for o in self.all() if start <= o.signed_on <= end]

    def for_customer(self, customer_id: str) -> list[Contract]:
        return [o for o in self.all() if o.customer_id == customer_id]


def bulk_load(repo: ContractRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Contract.from_dict(row))
            loaded += 1
        except (ContractInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_value(items: Iterable[Contract]) -> Decimal:
    return sum((o.value for o in items), Decimal('0'))
