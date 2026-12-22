"""Holiday records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'holidays'


class HolidayInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Holiday:
    id: str
    country: str
    on: date
    name: str

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if self.country not in ('US', 'CA', 'MX', 'DE', 'NL', 'PL'):
            errors.append(f"country must be one of ('US', 'CA', 'MX', 'DE', 'NL', 'PL'), got {self.country!r}")
        if not self.name.strip():
            errors.append('name is required')
        if len(self.name) > 80:
            errors.append('name is longer than 80')
        if errors:
            raise HolidayInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'country': self.country,
            'on': self.on.isoformat(),
            'name': self.name,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Holiday':
        obj = cls(
            id=str(d['id']),
            country=str(d['country']),
            on=date.fromisoformat(d['on']),
            name=str(d['name']),
        )
        obj.validate()
        return obj


class HolidayRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Holiday) -> Holiday:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Holiday:
        return Holiday.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Holiday]:
        return [Holiday.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Holiday]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'on', reverse: bool = False) -> list[Holiday]:
        if key not in ('on', 'name', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Holiday]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def on_between(self, start: date, end: date) -> list[Holiday]:
        return [o for o in self.all() if start <= o.on <= end]


def bulk_load(repo: HolidayRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Holiday.from_dict(row))
            loaded += 1
        except (HolidayInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors
