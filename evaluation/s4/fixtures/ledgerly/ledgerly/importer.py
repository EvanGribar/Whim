"""Batch import of invoices from CSV exports, with retries for the store."""
from __future__ import annotations

import csv
import logging
import time
from dataclasses import dataclass, field
from decimal import Decimal
from pathlib import Path

from .config import Config
from .invoices import Invoice, Line
from .money import Money
from .dates import parse_date
from .storage import Store

log = logging.getLogger("ledgerly.importer")


@dataclass
class ImportResult:
    imported: int = 0
    skipped: int = 0
    errors: list[str] = field(default_factory=list)


class TransientStoreError(OSError):
    pass


def _rows_to_invoices(rows: list[dict[str, str]]) -> list[Invoice]:
    by_id: dict[str, Invoice] = {}
    for r in rows:
        inv = by_id.get(r["invoice_id"])
        if inv is None:
            inv = Invoice(r["invoice_id"], r["customer_id"], r["currency"], parse_date(r["issued_on"]), status="issued")
            by_id[inv.id] = inv
        inv.lines.append(Line(r["description"], Decimal(r["quantity"]), Money.of(r["unit_price"], r["currency"]), Decimal(r.get("tax_rate") or "0")))
    return list(by_id.values())


def _with_retries(fn, limit: int, backoff: float, sleep=time.sleep):
    attempt = 0
    while True:
        try:
            return fn()
        except TransientStoreError as exc:
            attempt += 1
            if attempt > limit:
                raise
            log.warning("store busy (%s), retry %d/%d in %.2fs", exc, attempt, limit, backoff * attempt)
            sleep(backoff * attempt)


def run_import(path: Path, store: Store, config: Config, sleep=time.sleep) -> ImportResult:
    batch_size = config.get_int("import", "batch_size")
    limit = config.get_int("import", "retry_limit")
    backoff = config.get_duration("import", "retry_backoff")
    strict = config.get_bool("import", "strict")
    result = ImportResult()
    with path.open(newline="", encoding="utf8") as f:
        rows = list(csv.DictReader(f))
    invoices = _rows_to_invoices(rows)
    coll = store.collection("invoices")
    for start in range(0, len(invoices), batch_size):
        batch = invoices[start : start + batch_size]
        for inv in batch:
            try:
                coll.get(inv.id)
                result.skipped += 1
                continue
            except KeyError:
                pass
            try:
                _with_retries(lambda: coll.put(inv.to_dict()), limit, backoff, sleep)
                result.imported += 1
            except (TransientStoreError, ValueError) as exc:
                if strict:
                    raise
                result.errors.append(f"{inv.id}: {exc}")
        log.info("batch %d done: %d imported so far", start // batch_size + 1, result.imported)
    return result
