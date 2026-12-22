"""Date parsing and accounting periods."""
from __future__ import annotations

import calendar
import re
from dataclasses import dataclass
from datetime import date, timedelta

_ISO = re.compile(r"^(\d{4})-(\d{2})-(\d{2})$")
_US = re.compile(r"^(\d{1,2})/(\d{1,2})/(\d{4})$")


def parse_date(text: str) -> date:
    """Parse an ISO date (2024-03-01) or a US date (3/1/2024)."""
    s = text.strip()
    m = _ISO.match(s)
    if m:
        y, mo, d = (int(g) for g in m.groups())
        return date(y, mo, d)
    m = _US.match(s)
    if m:
        mo, d, y = (int(g) for g in m.groups())
        return date(y, mo, d)
    raise ValueError(f"unrecognized date: {text!r}")


@dataclass(frozen=True)
class Period:
    start: date  # inclusive
    end: date  # inclusive

    def __post_init__(self) -> None:
        if self.end < self.start:
            raise ValueError("period ends before it starts")

    def contains(self, d: date) -> bool:
        return self.start <= d <= self.end

    def days(self) -> int:
        return (self.end - self.start).days + 1

    @property
    def label(self) -> str:
        if self.start.day == 1 and self.end == month_end(self.start):
            return self.start.strftime("%Y-%m")
        return f"{self.start.isoformat()}..{self.end.isoformat()}"


def month_end(d: date) -> date:
    return d.replace(day=calendar.monthrange(d.year, d.month)[1])


def month_of(d: date) -> Period:
    return Period(d.replace(day=1), month_end(d))


def quarter_of(d: date) -> Period:
    first_month = 3 * ((d.month - 1) // 3) + 1
    start = date(d.year, first_month, 1)
    return Period(start, month_end(date(d.year, first_month + 2, 1)))


def months_between(start: date, end: date) -> list[Period]:
    out = []
    cur = start.replace(day=1)
    while cur <= end:
        out.append(month_of(cur))
        cur = month_end(cur) + timedelta(days=1)
    return out


def add_days(d: date, n: int, business: bool = False) -> date:
    if not business:
        return d + timedelta(days=n)
    step = 1 if n >= 0 else -1
    remaining = abs(n)
    cur = d
    while remaining:
        cur += timedelta(days=step)
        if cur.weekday() < 5:
            remaining -= 1
    return cur
