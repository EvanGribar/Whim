import re
from pathlib import Path


def solve(wd: Path):
    for p in list((wd / "ledgerly").rglob("*.py")) + list((wd / "tests").rglob("*.py")):
        s = p.read_text()
        s2 = re.sub(r"\.issued_on\b", ".issue_date", s)
        s2 = s2.replace("    issued_on: date\n", "    issue_date: date\n").replace("issued_on=parse_date", "issue_date=parse_date")
        if s2 != s:
            p.write_text(s2)
