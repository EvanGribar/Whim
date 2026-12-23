"""Pickup windows and delivery date estimates."""
from __future__ import annotations

import math
import re
from dataclasses import dataclass
from datetime import date, time, timedelta

_HHMM = re.compile(r"^(\d{1,2}):(\d{2})$")


@dataclass(frozen=True)
class Window:
    start: time
    end: time

    def __post_init__(self) -> None:
        if self.end <= self.start:
            raise ValueError("window must end after it starts")

    def minutes(self) -> int:
        return (self.end.hour * 60 + self.end.minute) - (self.start.hour * 60 + self.start.minute)

    def overlaps(self, other: "Window") -> bool:
        return self.start < other.end and other.start < self.end

    def __str__(self) -> str:
        return f"{self.start:%H:%M}-{self.end:%H:%M}"


def parse_time(text: str) -> time:
    m = _HHMM.match(text.strip())
    if not m:
        raise ValueError(f"bad time: {text!r}")
    h, mi = int(m.group(1)), int(m.group(2))
    return time(h, mi)


def parse_window(text: str) -> Window:
    """'09:00-11:00' -> Window(09:00, 11:00)."""
    try:
        a, b = text.split("-")
    except ValueError:
        raise ValueError(f"bad window: {text!r}") from None
    return Window(parse_time(a), parse_time(b))


def business_days_after(start: date, days: int, holidays: set[date] = frozenset()) -> date:
    cur = start
    left = days
    while left > 0:
        cur += timedelta(days=1)
        if cur.weekday() < 5 and cur not in holidays:
            left -= 1
    return cur


def transit_days(line_haul_hours: float) -> int:
    """A day of transit per started 10 hours of line haul, plus one for delivery."""
    return math.ceil(line_haul_hours / 10) + 1


def estimate_delivery(ship_on: date, line_haul_hours: float, holidays: set[date] = frozenset()) -> date:
    return business_days_after(ship_on, transit_days(line_haul_hours), holidays)
