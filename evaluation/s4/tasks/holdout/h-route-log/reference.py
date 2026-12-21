def solve(wd):
    p = wd / "shipyard/routing.py"
    p.write_text(p.read_text().replace('if item.get("bidirectional"):', 'if item.get("bidirectional", True):'))
