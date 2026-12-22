import re


def solve(wd):
    for p in list((wd / "shipyard").rglob("*.py")) + list((wd / "tests").rglob("*.py")):
        s = p.read_text()
        s2 = re.sub(r"\.weight\b", ".weight_kg", s)
        if p.name == "parcels.py":
            s2 = s2.replace("    weight: Decimal  # kg\n", "    weight_kg: Decimal\n")
        if s2 != s:
            p.write_text(s2)
