"""Subscription records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'subscriptions'


class SubscriptionInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Subscription:
    id: str
    customer_id: str
    plan: str
    seats: int
    renews_on: date
    cancelled: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.customer_id:
            errors.append('customer_id is required')
        if self.plan not in ('basic', 'team', 'business', 'enterprise'):
            errors.append(f"plan must be one of ('basic', 'team', 'business', 'enterprise'), got {self.plan!r}")
        if not (1 <= self.seats <= 10000):
            errors.append('seats must be between 1 and 10000')
        if errors:
            raise SubscriptionInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'customer_id': self.customer_id,
            'plan': self.plan,
            'seats': self.seats,
            'renews_on': self.renews_on.isoformat(),
            'cancelled': self.cancelled,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Subscription':
        obj = cls(
            id=str(d['id']),
            customer_id=str(d['customer_id']),
            plan=str(d['plan']),
            seats=int(d['seats']),
            renews_on=date.fromisoformat(d['renews_on']),
            cancelled=bool(d.get('cancelled', False)),
        )
        obj.validate()
        return obj


class SubscriptionRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Subscription) -> Subscription:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Subscription:
        return Subscription.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Subscription]:
        return [Subscription.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Subscription]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'seats', reverse: bool = False) -> list[Subscription]:
        if key not in ('seats', 'renews_on', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Subscription]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_cancelled(self, value: bool = True) -> list[Subscription]:
        return [o for o in self.all() if o.cancelled is value]

    def renews_on_between(self, start: date, end: date) -> list[Subscription]:
        return [o for o in self.all() if start <= o.renews_on <= end]

    def for_customer(self, customer_id: str) -> list[Subscription]:
        return [o for o in self.all() if o.customer_id == customer_id]


def bulk_load(repo: SubscriptionRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Subscription.from_dict(row))
            loaded += 1
        except (SubscriptionInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors
