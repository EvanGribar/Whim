"""Budget records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'budgets'


class BudgetInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Budget:
    id: str
    account_id: str
    year: int
    limit: Decimal
    locked: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.account_id:
            errors.append('account_id is required')
        if not (2000 <= self.year <= 2100):
            errors.append('year must be between 2000 and 2100')
        if self.limit < Decimal('0'):
            errors.append('limit must be at least 0')
        if errors:
            raise BudgetInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'account_id': self.account_id,
            'year': self.year,
            'limit': str(self.limit),
            'locked': self.locked,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Budget':
        obj = cls(
            id=str(d['id']),
            account_id=str(d['account_id']),
            year=int(d['year']),
            limit=Decimal(str(d['limit'])),
            locked=bool(d.get('locked', False)),
        )
        obj.validate()
        return obj


class BudgetRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Budget) -> Budget:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Budget:
        return Budget.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Budget]:
        return [Budget.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Budget]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'year', reverse: bool = False) -> list[Budget]:
        if key not in ('year', 'limit', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Budget]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_locked(self, value: bool = True) -> list[Budget]:
        return [o for o in self.all() if o.locked is value]

    def for_account(self, account_id: str) -> list[Budget]:
        return [o for o in self.all() if o.account_id == account_id]


def bulk_load(repo: BudgetRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Budget.from_dict(row))
            loaded += 1
        except (BudgetInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_limit(items: Iterable[Budget]) -> Decimal:
    return sum((o.limit for o in items), Decimal('0'))
