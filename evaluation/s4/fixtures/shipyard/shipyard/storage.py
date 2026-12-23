"""One JSON file per record under <root>/<kind>/<id>.json."""
from __future__ import annotations

import json
import os
import tempfile
from pathlib import Path
from typing import Any, Iterator


class Missing(KeyError):
    pass


class Store:
    def __init__(self, root: str | Path):
        self.root = Path(root)

    def _path(self, kind: str, record_id: str) -> Path:
        return self.root / kind / f"{record_id}.json"

    def save(self, kind: str, record: dict[str, Any]) -> None:
        path = self._path(kind, record["id"])
        path.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=".tmp-")
        with os.fdopen(fd, "w", encoding="utf8") as f:
            json.dump(record, f, sort_keys=True, indent=1)
        os.replace(tmp, path)

    def load(self, kind: str, record_id: str) -> dict[str, Any]:
        path = self._path(kind, record_id)
        try:
            return json.loads(path.read_text(encoding="utf8"))
        except FileNotFoundError:
            raise Missing(f"{kind}/{record_id}") from None

    def delete(self, kind: str, record_id: str) -> None:
        try:
            self._path(kind, record_id).unlink()
        except FileNotFoundError:
            raise Missing(f"{kind}/{record_id}") from None

    def iter(self, kind: str) -> Iterator[dict[str, Any]]:
        d = self.root / kind
        if not d.is_dir():
            return
        for p in sorted(d.glob("*.json")):
            yield json.loads(p.read_text(encoding="utf8"))

    def collection(self, kind: str) -> "Collection":
        return Collection(self, kind)


class Collection:
    """Record-type view over a Store, used by the entity repositories."""

    def __init__(self, store: Store, kind: str):
        self.store = store
        self.kind = kind

    def put(self, record: dict[str, Any]) -> None:
        self.store.save(self.kind, record)

    def get(self, record_id: str) -> dict[str, Any]:
        return self.store.load(self.kind, record_id)

    def delete(self, record_id: str) -> None:
        self.store.delete(self.kind, record_id)

    def all(self) -> Iterator[dict[str, Any]]:
        return self.store.iter(self.kind)
