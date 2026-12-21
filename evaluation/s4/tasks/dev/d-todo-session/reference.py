from pathlib import Path


def rep(p, old, new):
    s = p.read_text()
    assert old in s, old
    p.write_text(s.replace(old, new, 1))


def solve(wd: Path):
    inv = wd / "ledgerly/invoices.py"
    inv.write_text(inv.read_text() + '''

def late_fee(invoice: "Invoice", today: date, percent) -> Money:
    if invoice.status != "issued":
        return Money.zero(invoice.currency)
    late = (today - invoice.due_on).days
    periods = max(0, late // 30)
    return invoice.gross.times(Decimal(str(percent)) * periods / 100)
''')
    st = wd / "ledgerly/storage.py"
    rep(st, "        if name not in self._collections:", "        if not name or name.startswith('.') or '/' in name or '\\\\' in name or '..' in name:\n            raise ValueError(f'bad collection name {name!r}')\n        if name not in self._collections:")
    cli = wd / "ledgerly/cli.py"
    rep(cli, "def build_parser()", '''def cmd_overdue(args, cfg, store) -> int:
    today = parse_date(args.today) if args.today else date.today()
    rows = [(i.id, (today - i.due_on).days) for i in _load_invoices(store) if i.is_overdue(today)]
    rows.sort(key=lambda r: (-r[1], r[0]))
    if not rows:
        print("no overdue invoices")
    for iid, days in rows:
        print(f"{iid} {days}")
    return 0


def build_parser()''')
    rep(cli, "    return p\n", '    o = sub.add_parser("overdue", help="list overdue invoices")\n    o.add_argument("--today")\n    o.set_defaults(func=cmd_overdue)\n    return p\n')
    rd = wd / "README.md"
    rd.write_text(rd.read_text() + "\n`python -m ledgerly overdue --today 2024-04-01` lists overdue invoices.\n")
