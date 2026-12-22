"""Revenue and receivables reports."""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass
from datetime import date
from decimal import Decimal

from .dates import Period, months_between
from .invoices import Invoice
from .money import Money, convert, total


@dataclass
class ReportRow:
    key: str
    count: int
    net: Money
    tax: Money
    gross: Money


def _included(inv: Invoice, include_drafts: bool) -> bool:
    if inv.status == "void":
        return False
    return include_drafts or inv.status != "draft"


def revenue_by_period(
    invoices: list[Invoice],
    start: date,
    end: date,
    currency: str,
    rates: dict[str, Decimal] | None = None,
    include_drafts: bool = False,
) -> list[ReportRow]:
    """One row per calendar month between start and end, amounts in `currency`."""
    rows = []
    for period in months_between(start, end):
        inside = [i for i in invoices if period.contains(i.issued_on) and _included(i, include_drafts)]
        rows.append(_row(period.label, inside, currency, rates))
    return rows


def revenue_by_customer(
    invoices: list[Invoice],
    period: Period,
    currency: str,
    rates: dict[str, Decimal] | None = None,
    include_drafts: bool = False,
) -> list[ReportRow]:
    groups: dict[str, list[Invoice]] = defaultdict(list)
    for inv in invoices:
        if period.contains(inv.issued_on) and _included(inv, include_drafts):
            groups[inv.customer_id].append(inv)
    rows = [_row(cid, invs, currency, rates) for cid, invs in groups.items()]
    rows.sort(key=lambda r: (-r.gross.amount, r.key))
    return rows


def _row(key: str, invoices: list[Invoice], currency: str, rates: dict[str, Decimal] | None) -> ReportRow:
    net = total([convert(i.net, currency, rates) for i in invoices], currency)
    tax = total([convert(i.tax, currency, rates) for i in invoices], currency)
    gross = total([convert(i.gross, currency, rates) for i in invoices], currency)
    return ReportRow(key, len(invoices), net, tax, gross)


def aging(invoices: list[Invoice], today: date, currency: str, rates: dict[str, Decimal] | None = None) -> dict[str, Money]:
    """Open receivables bucketed by days past due."""
    buckets = {"current": [], "1-30": [], "31-60": [], "61-90": [], "90+": []}
    for inv in invoices:
        if inv.status != "issued":
            continue
        late = (today - inv.due_on).days
        if late <= 0:
            key = "current"
        elif late <= 30:
            key = "1-30"
        elif late <= 60:
            key = "31-60"
        elif late <= 90:
            key = "61-90"
        else:
            key = "90+"
        buckets[key].append(convert(inv.gross, currency, rates))
    return {k: total(v, currency) for k, v in buckets.items()}


def format_table(rows: list[ReportRow]) -> str:
    out = [f"{'key':<14}{'count':>6}{'net':>16}{'tax':>14}{'gross':>16}"]
    for r in rows:
        out.append(f"{r.key:<14}{r.count:>6}{str(r.net.amount):>16}{str(r.tax.amount):>14}{str(r.gross.amount):>16}")
    return "\n".join(out)
