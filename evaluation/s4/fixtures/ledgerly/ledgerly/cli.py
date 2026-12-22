"""Command-line interface: `python -m ledgerly <command>`."""
from __future__ import annotations

import argparse
import sys
from datetime import date
from pathlib import Path

from . import config as config_mod
from .dates import month_of, parse_date
from .importer import run_import
from .invoices import Invoice
from .reports import aging, format_table, revenue_by_customer, revenue_by_period
from .storage import Store


def _load_invoices(store: Store) -> list[Invoice]:
    return [Invoice.from_dict(d) for d in store.collection("invoices").all()]


def cmd_revenue(args, cfg, store) -> int:
    currency = args.currency or cfg.get("billing", "currency")
    start = parse_date(args.start)
    end = parse_date(args.end)
    rows = revenue_by_period(_load_invoices(store), start, end, currency, include_drafts=cfg.get_bool("reports", "include_drafts"))
    print(format_table(rows))
    return 0


def cmd_customers(args, cfg, store) -> int:
    currency = args.currency or cfg.get("billing", "currency")
    period = month_of(parse_date(args.month + "-01")) if args.month else month_of(date.today())
    rows = revenue_by_customer(_load_invoices(store), period, currency)
    print(format_table(rows))
    return 0


def cmd_aging(args, cfg, store) -> int:
    currency = args.currency or cfg.get("billing", "currency")
    today = parse_date(args.today) if args.today else date.today()
    for bucket, amount in aging(_load_invoices(store), today, currency).items():
        print(f"{bucket:<8}{amount.amount:>14}")
    return 0


def cmd_import(args, cfg, store) -> int:
    result = run_import(Path(args.csv), store, cfg)
    print(f"imported {result.imported}, skipped {result.skipped}, errors {len(result.errors)}")
    for e in result.errors:
        print("  " + e, file=sys.stderr)
    return 1 if result.errors else 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="ledgerly")
    p.add_argument("--config", default="ledgerly.ini")
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("revenue", help="revenue per month")
    r.add_argument("start")
    r.add_argument("end")
    r.add_argument("--currency")
    r.set_defaults(func=cmd_revenue)
    c = sub.add_parser("customers", help="revenue per customer for one month")
    c.add_argument("--month", help="YYYY-MM")
    c.add_argument("--currency")
    c.set_defaults(func=cmd_customers)
    a = sub.add_parser("aging", help="open receivables by age")
    a.add_argument("--today")
    a.add_argument("--currency")
    a.set_defaults(func=cmd_aging)
    i = sub.add_parser("import", help="import invoices from CSV")
    i.add_argument("csv")
    i.set_defaults(func=cmd_import)
    return p


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    cfg = config_mod.load(args.config)
    store = Store(cfg.get("storage", "path"), fsync=cfg.get_bool("storage", "fsync"))
    return args.func(args, cfg, store)


if __name__ == "__main__":
    raise SystemExit(main())
