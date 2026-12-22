NEW = r'''
_TOKEN = re.compile(r"^(\d{1,2})(?::(\d{2}))?\s*(am|pm)?$")


def _parse_point(text: str) -> time:
    s = text.strip().lower()
    if s == "noon":
        return time(12)
    if s == "midnight":
        return time(0)
    m = _TOKEN.match(s)
    if not m:
        raise ValueError(f"bad time: {text!r}")
    h, mi, ampm = int(m.group(1)), int(m.group(2) or 0), m.group(3)
    if ampm:
        if not 1 <= h <= 12:
            raise ValueError(f"bad time: {text!r}")
        h = h % 12 + (12 if ampm == "pm" else 0)
    return time(h, mi)


def parse_window(text: str) -> Window:
    parts = re.split(r"\s*[-\u2013\u2014]\s*", text.strip())
    if len(parts) != 2 or not all(parts):
        raise ValueError(f"bad window: {text!r}")
    return Window(_parse_point(parts[0]), _parse_point(parts[1]))
'''


def solve(wd):
    p = wd / "shipyard/schedule.py"
    s = p.read_text()
    start = s.index("def parse_window")
    end = s.index("def business_days_after")
    p.write_text(s[:start] + NEW.lstrip() + "\n\n" + s[end:])
