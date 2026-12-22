from pathlib import Path


def solve(wd: Path):
    p = wd / "ledgerly/dates.py"
    p.write_text(p.read_text().replace("        cur = cur + timedelta(days=31)\n", "        cur = month_end(cur) + timedelta(days=1)\n"))
