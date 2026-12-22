"""Timesheet records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'timesheets'


class TimesheetInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class Timesheet:
    id: str
    project_id: str
    employee_id: str
    hours: Decimal
    worked_on: date
    billable: bool = True

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.project_id:
            errors.append('project_id is required')
        if not self.employee_id:
            errors.append('employee_id is required')
        if self.hours < Decimal('0'):
            errors.append('hours must be at least 0')
        if errors:
            raise TimesheetInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'project_id': self.project_id,
            'employee_id': self.employee_id,
            'hours': str(self.hours),
            'worked_on': self.worked_on.isoformat(),
            'billable': self.billable,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'Timesheet':
        obj = cls(
            id=str(d['id']),
            project_id=str(d['project_id']),
            employee_id=str(d['employee_id']),
            hours=Decimal(str(d['hours'])),
            worked_on=date.fromisoformat(d['worked_on']),
            billable=bool(d.get('billable', True)),
        )
        obj.validate()
        return obj


class TimesheetRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: Timesheet) -> Timesheet:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> Timesheet:
        return Timesheet.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[Timesheet]:
        return [Timesheet.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[Timesheet]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'hours', reverse: bool = False) -> list[Timesheet]:
        if key not in ('hours', 'worked_on', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[Timesheet]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_billable(self, value: bool = True) -> list[Timesheet]:
        return [o for o in self.all() if o.billable is value]

    def worked_on_between(self, start: date, end: date) -> list[Timesheet]:
        return [o for o in self.all() if start <= o.worked_on <= end]

    def for_project(self, project_id: str) -> list[Timesheet]:
        return [o for o in self.all() if o.project_id == project_id]

    def for_employee(self, employee_id: str) -> list[Timesheet]:
        return [o for o in self.all() if o.employee_id == employee_id]


def bulk_load(repo: TimesheetRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(Timesheet.from_dict(row))
            loaded += 1
        except (TimesheetInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors


def sum_hours(items: Iterable[Timesheet]) -> Decimal:
    return sum((o.hours for o in items), Decimal('0'))
