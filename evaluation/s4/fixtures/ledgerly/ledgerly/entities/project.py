"""Project records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'projects'


class ProjectInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Project:
    id: str
    code: str
    title: str
    customer_id: str
    hourly_rate: Decimal
    starts_on: date

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.code or not self.code.replace('-', '').isalnum():
            errors.append('code must be alphanumeric')
        if len(self.code) > 12:
            errors.append('code is longer than 12')
        if not self.title.strip():
            errors.append('title is required')
        if len(self.title) > 120:
            errors.append('title is longer than 120')
        if not self.customer_id:
            errors.append('customer_id is required')
        if self.hourly_rate < Decimal('0'):
            errors.append('hourly_rate must be at least 0')
        if errors:
            raise ProjectInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'code': self.code,
            'title': self.title,
            'customer_id': self.customer_id,
            'hourly_rate': str(self.hourly_rate),
            'starts_on': self.starts_on.isoformat(),
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Project':
        obj = cls(
            id=str(d['id']),
            code=str(d['code']),
            title=str(d['title']),
            customer_id=str(d['customer_id']),
            hourly_rate=Decimal(str(d['hourly_rate'])),
            starts_on=date.fromisoformat(d['starts_on']),
        )
        obj.validate()
        return obj


class ProjectRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Project) -> Project:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Project:
        return Project.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Project]:
        return [Project.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Project]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'code', reverse: bool = False) -> list[Project]:
        if key not in ('code', 'title', 'hourly_rate', 'starts_on', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Project]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def starts_on_between(self, start: date, end: date) -> list[Project]:
        return [o for o in self.all() if start <= o.starts_on <= end]

    def for_customer(self, customer_id: str) -> list[Project]:
        return [o for o in self.all() if o.customer_id == customer_id]


def bulk_load(repo: ProjectRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Project.from_dict(row))
            loaded += 1
        except (ProjectInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_hourly_rate(items: Iterable[Project]) -> Decimal:
    return sum((o.hourly_rate for o in items), Decimal('0'))
