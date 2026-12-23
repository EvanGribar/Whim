"""JournalEntry records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'journal_entrys'


class JournalEntryInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class JournalEntry:
    id: str
    account_id: str
    amount: Decimal
    memo: str
    posted_on: date
    reversed: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.account_id:
            errors.append('account_id is required')
        if not self.memo.strip():
            errors.append('memo is required')
        if len(self.memo) > 300:
            errors.append('memo is longer than 300')
        if errors:
            raise JournalEntryInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'account_id': self.account_id,
            'amount': str(self.amount),
            'memo': self.memo,
            'posted_on': self.posted_on.isoformat(),
            'reversed': self.reversed,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'JournalEntry':
        obj = cls(
            id=str(d['id']),
            account_id=str(d['account_id']),
            amount=Decimal(str(d['amount'])),
            memo=str(d['memo']),
            posted_on=date.fromisoformat(d['posted_on']),
            reversed=bool(d.get('reversed', False)),
        )
        obj.validate()
        return obj


class JournalEntryRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: JournalEntry) -> JournalEntry:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> JournalEntry:
        return JournalEntry.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[JournalEntry]:
        return [JournalEntry.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[JournalEntry]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'amount', reverse: bool = False) -> list[JournalEntry]:
        if key not in ('amount', 'memo', 'posted_on', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[JournalEntry]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_reversed(self, value: bool = True) -> list[JournalEntry]:
        return [o for o in self.all() if o.reversed is value]

    def posted_on_between(self, start: date, end: date) -> list[JournalEntry]:
        return [o for o in self.all() if start <= o.posted_on <= end]

    def for_account(self, account_id: str) -> list[JournalEntry]:
        return [o for o in self.all() if o.account_id == account_id]


def bulk_load(repo: JournalEntryRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(JournalEntry.from_dict(row))
            loaded += 1
        except (JournalEntryInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_amount(items: Iterable[JournalEntry]) -> Decimal:
    return sum((o.amount for o in items), Decimal('0'))
