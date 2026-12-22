from pathlib import Path

NEW = '''
_MONTHS = {m.lower(): i for i, m in enumerate(calendar.month_name) if m}
_MONTHS.update({m.lower(): i for i, m in enumerate(calendar.month_abbr) if m})
_SLASH_ISO = re.compile(r"^(\\d{4})/(\\d{1,2})/(\\d{1,2})$")
_MDY = re.compile(r"^([A-Za-z]+)\\.?\\s+(\\d{1,2}),?\\s+(\\d{4})$")
_DMY = re.compile(r"^(\\d{1,2})\\s+([A-Za-z]+)\\.?,?\\s+(\\d{4})$")


def parse_date(text: str) -> date:
    s = text.strip()
    if s.lower() == "today":
        return date.today()
    for rx, order in ((_ISO, "ymd"), (_SLASH_ISO, "ymd"), (_US, "mdy")):
        m = rx.match(s)
        if m:
            parts = dict(zip(order, (int(g) for g in m.groups())))
            return date(parts["y"], parts["m"], parts["d"])
    m = _MDY.match(s)
    if m and m.group(1).lower() in _MONTHS:
        return date(int(m.group(3)), _MONTHS[m.group(1).lower()], int(m.group(2)))
    m = _DMY.match(s)
    if m and m.group(2).lower() in _MONTHS:
        return date(int(m.group(3)), _MONTHS[m.group(2).lower()], int(m.group(1)))
    raise ValueError(f"unrecognized date: {text!r}")
'''


def solve(wd: Path):
    p = wd / "ledgerly/dates.py"
    s = p.read_text()
    start = s.index("def parse_date")
    end = s.index("@dataclass")
    p.write_text(s[:start] + NEW.lstrip() + "\n\n" + s[end:])
