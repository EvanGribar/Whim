"""Expense records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'expenses'


class ExpenseInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Expense:
    id: str
    vendor_id: str
    amount: Decimal
    category: str
    incurred_on: date
    reimbursable: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.vendor_id:
            errors.append('vendor_id is required')
        if self.amount < Decimal('0'):
            errors.append('amount must be at least 0')
        if self.category not in ('travel', 'software', 'office', 'meals', 'other'):
            errors.append(f"category must be one of ('travel', 'software', 'office', 'meals', 'other'), got {self.category!r}")
        if errors:
            raise ExpenseInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'vendor_id': self.vendor_id,
            'amount': str(self.amount),
            'category': self.category,
            'incurred_on': self.incurred_on.isoformat(),
            'reimbursable': self.reimbursable,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Expense':
        obj = cls(
            id=str(d['id']),
            vendor_id=str(d['vendor_id']),
            amount=Decimal(str(d['amount'])),
            category=str(d['category']),
            incurred_on=date.fromisoformat(d['incurred_on']),
            reimbursable=bool(d.get('reimbursable', False)),
        )
        obj.validate()
        return obj


class ExpenseRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Expense) -> Expense:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Expense:
        return Expense.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Expense]:
        return [Expense.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Expense]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'amount', reverse: bool = False) -> list[Expense]:
        if key not in ('amount', 'incurred_on', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Expense]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_reimbursable(self, value: bool = True) -> list[Expense]:
        return [o for o in self.all() if o.reimbursable is value]

    def incurred_on_between(self, start: date, end: date) -> list[Expense]:
        return [o for o in self.all() if start <= o.incurred_on <= end]

    def for_vendor(self, vendor_id: str) -> list[Expense]:
        return [o for o in self.all() if o.vendor_id == vendor_id]


def bulk_load(repo: ExpenseRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Expense.from_dict(row))
            loaded += 1
        except (ExpenseInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_amount(items: Iterable[Expense]) -> Decimal:
    return sum((o.amount for o in items), Decimal('0'))
