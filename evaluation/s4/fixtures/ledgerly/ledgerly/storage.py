"""A JSON-lines document store, one file per collection."""
from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any, Callable, Iterator


class NotFound(KeyError):
    pass


class Collection:
    def __init__(self, root: Path, name: str, fsync: bool = False):
        self.path = root / f"{name}.jsonl"
        self.name = name
        self.fsync = fsync
        self._cache: dict[str, dict[str, Any]] | None = None

    def _load(self) -> dict[str, dict[str, Any]]:
        if self._cache is None:
            self._cache = {}
            if self.path.exists():
                for lineno, line in enumerate(self.path.read_text(encoding="utf8").splitlines(), 1):
                    if not line.strip():
                        continue
                    try:
                        doc = json.loads(line)
                    except json.JSONDecodeError as exc:
                        raise ValueError(f"{self.path}:{lineno}: {exc}") from None
                    if doc.get("_deleted"):
                        self._cache.pop(doc["id"], None)
                    else:
                        self._cache[doc["id"]] = doc
        return self._cache

    def _append(self, doc: dict[str, Any]) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        with self.path.open("a", encoding="utf8") as f:
            f.write(json.dumps(doc, sort_keys=True) + "\n")
            if self.fsync:
                f.flush()
                os.fsync(f.fileno())

    def put(self, doc: dict[str, Any]) -> None:
        if "id" not in doc:
            raise ValueError("document needs an id")
        self._load()[doc["id"]] = dict(doc)
        self._append(doc)

    def get(self, doc_id: str) -> dict[str, Any]:
        try:
            return dict(self._load()[doc_id])
        except KeyError:
            raise NotFound(f"{self.name}/{doc_id}") from None

    def delete(self, doc_id: str) -> None:
        self.get(doc_id)
        self._load().pop(doc_id)
        self._append({"id": doc_id, "_deleted": True})

    def all(self) -> Iterator[dict[str, Any]]:
        for doc in self._load().values():
            yield dict(doc)

    def find(self, pred: Callable[[dict[str, Any]], bool]) -> list[dict[str, Any]]:
        return [d for d in self.all() if pred(d)]

    def compact(self) -> int:
        docs = list(self._load().values())
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text("".join(json.dumps(d, sort_keys=True) + "\n" for d in docs), encoding="utf8")
        tmp.replace(self.path)
        return len(docs)


class Store:
    def __init__(self, root: str | Path, fsync: bool = False):
        self.root = Path(root)
        self.fsync = fsync
        self._collections: dict[str, Collection] = {}

    def collection(self, name: str) -> Collection:
        if name not in self._collections:
            self._collections[name] = Collection(self.root, name, self.fsync)
        return self._collections[name]
