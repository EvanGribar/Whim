from pathlib import Path


def rep(p, old, new):
    s = p.read_text()
    assert old in s, old
    p.write_text(s.replace(old, new))


def solve(wd: Path):
    inv = wd / "ledgerly/invoices.py"
    rep(inv, "    business_days: bool = False\n\n    @property\n    def net", "    business_days: bool = False\n    kind: str = \"invoice\"\n\n    @property\n    def sign(self) -> int:\n        return -1 if self.kind == \"credit_note\" else 1\n\n    @property\n    def net")
    rep(inv, '            "business_days": self.business_days,\n        }', '            "business_days": self.business_days,\n            "kind": self.kind,\n        }')
    rep(inv, '            business_days=bool(d.get("business_days", False)),\n        )', '            business_days=bool(d.get("business_days", False)),\n            kind=d.get("kind", "invoice"),\n        )')
    r = wd / "ledgerly/reports.py"
    rep(r, "convert(i.net, currency, rates)", "convert(i.net if i.sign > 0 else -i.net, currency, rates)")
    rep(r, "convert(i.tax, currency, rates)", "convert(i.tax if i.sign > 0 else -i.tax, currency, rates)")
    rep(r, "convert(i.gross, currency, rates) for i in invoices", "convert(i.gross if i.sign > 0 else -i.gross, currency, rates) for i in invoices")
    rep(r, "buckets[key].append(convert(inv.gross, currency, rates))", "buckets[key].append(convert(inv.gross if inv.sign > 0 else -inv.gross, currency, rates))")
    pay = wd / "ledgerly/payments.py"
    rep(pay, 'i.status == "issued" and', 'i.status == "issued" and i.kind != "credit_note" and')
