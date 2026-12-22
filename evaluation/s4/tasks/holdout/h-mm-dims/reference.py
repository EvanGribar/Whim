def solve(wd):
    p = wd / "shipyard/units.py"
    p.write_text(p.read_text().replace('"mm": Decimal("10")', '"mm": Decimal("0.1")'))
