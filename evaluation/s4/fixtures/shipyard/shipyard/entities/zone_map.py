"""ZoneMap records: model, validation and repository."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Any, Iterable

from ..storage import Collection, Store


COLLECTION = 'zone_maps'


class ZoneMapInvalid(ValueError):
    def __init__(self, errors: list[str]):
        super().__init__('; '.join(errors))
        self.errors = errors


@dataclass
class ZoneMap:
    id: str
    postcode_prefix: str
    zone: int
    remote: bool = False

    def validate(self) -> None:
        errors: list[str] = []
        if not self.id:
            errors.append('id is required')
        if not self.postcode_prefix or not self.postcode_prefix.replace('-', '').isalnum():
            errors.append('postcode_prefix must be alphanumeric')
        if len(self.postcode_prefix) > 4:
            errors.append('postcode_prefix is longer than 4')
        if not (1 <= self.zone <= 9):
            errors.append('zone must be between 1 and 9')
        if errors:
            raise ZoneMapInvalid(errors)

    def to_dict(self) -> dict[str, Any]:
        return {
            'id': self.id,
            'postcode_prefix': self.postcode_prefix,
            'zone': self.zone,
            'remote': self.remote,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> 'ZoneMap':
        obj = cls(
            id=str(d['id']),
            postcode_prefix=str(d['postcode_prefix']),
            zone=int(d['zone']),
            remote=bool(d.get('remote', False)),
        )
        obj.validate()
        return obj


class ZoneMapRepository:
    def __init__(self, store: Store):
        self.coll: Collection = store.collection(COLLECTION)

    def add(self, obj: ZoneMap) -> ZoneMap:
        obj.validate()
        self.coll.put(obj.to_dict())
        return obj

    def get(self, obj_id: str) -> ZoneMap:
        return ZoneMap.from_dict(self.coll.get(obj_id))

    def remove(self, obj_id: str) -> None:
        self.coll.delete(obj_id)

    def all(self) -> list[ZoneMap]:
        return [ZoneMap.from_dict(d) for d in self.coll.all()]

    def filter(self, **criteria: Any) -> list[ZoneMap]:
        out = []
        for obj in self.all():
            if all(getattr(obj, k) == v for k, v in criteria.items()):
                out.append(obj)
        return out

    def sorted_by(self, key: str = 'postcode_prefix', reverse: bool = False) -> list[ZoneMap]:
        if key not in ('postcode_prefix', 'zone', 'id'):
            raise ValueError(f'cannot sort by {key}')
        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)

    def page(self, number: int, size: int = 20) -> list[ZoneMap]:
        if number < 1 or size < 1:
            raise ValueError('page number and size start at 1')
        items = sorted(self.all(), key=lambda o: o.id)
        return items[(number - 1) * size : number * size]

    def where_remote(self, value: bool = True) -> list[ZoneMap]:
        return [o for o in self.all() if o.remote is value]


def bulk_load(repo: ZoneMapRepository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:
    loaded, errors = 0, []
    for row in rows:
        try:
            repo.add(ZoneMap.from_dict(row))
            loaded += 1
        except (ZoneMapInvalid, KeyError, ValueError) as exc:
            errors.append(f"{row.get('id', '?')}: {exc}")
    return loaded, errors
