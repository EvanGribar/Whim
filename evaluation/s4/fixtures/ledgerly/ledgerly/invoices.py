"""Invoices, their lines, and status transitions."""
from __future__ import annotations

from dataclasses import dataclass, field
from datetime import date
from decimal import Decimal
from typing import Any

from .dates import add_days, parse_date
from .money import Money, total

STATUSES = ("draft", "issued", "paid", "void")
_TRANSITIONS = {"draft": {"issued", "void"}, "issued": {"paid", "void"}, "paid": set(), "void": set()}


class InvalidTransition(ValueError):
    pass


@dataclass
class Line:
    description: str
    quantity: Decimal
    unit_price: Money
    tax_rate: Decimal = Decimal("0")

    @property
    def net(self) -> Money:
        return self.unit_price.times(self.quantity)

    @property
    def tax(self) -> Money:
        return self.net.times(self.tax_rate)

    @property
    def gross(self) -> Money:
        return self.net + self.tax

    def to_dict(self) -> dict[str, Any]:
        return {
            "description": self.description,
            "quantity": str(self.quantity),
            "unit_price": str(self.unit_price.amount),
            "tax_rate": str(self.tax_rate),
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any], currency: str) -> "Line":
        return cls(
            d["description"],
            Decimal(d["quantity"]),
            Money.of(d["unit_price"], currency),
            Decimal(d.get("tax_rate", "0")),
        )


@dataclass
class Invoice:
    id: str
    customer_id: str
    currency: str
    issued_on: date
    lines: list[Line] = field(default_factory=list)
    status: str = "draft"
    due_days: int = 30
    business_days: bool = False

    @property
    def net(self) -> Money:
        return total([l.net for l in self.lines], self.currency)

    @property
    def tax(self) -> Money:
        return total([l.tax for l in self.lines], self.currency)

    @property
    def gross(self) -> Money:
        return total([l.gross for l in self.lines], self.currency)

    @property
    def due_on(self) -> date:
        return add_days(self.issued_on, self.due_days, business=self.business_days)

    def is_overdue(self, today: date) -> bool:
        return self.status == "issued" and today > self.due_on

    def transition(self, new_status: str) -> None:
        if new_status not in STATUSES:
            raise ValueError(f"unknown status {new_status!r}")
        if new_status not in _TRANSITIONS[self.status]:
            raise InvalidTransition(f"{self.status} -> {new_status}")
        self.status = new_status

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "customer_id": self.customer_id,
            "currency": self.currency,
            "issued_on": self.issued_on.isoformat(),
            "lines": [l.to_dict() for l in self.lines],
            "status": self.status,
            "due_days": self.due_days,
            "business_days": self.business_days,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> "Invoice":
        cur = d["currency"]
        return cls(
            id=d["id"],
            customer_id=d["customer_id"],
            currency=cur,
            issued_on=parse_date(d["issued_on"]),
            lines=[Line.from_dict(x, cur) for x in d.get("lines", [])],
            status=d.get("status", "draft"),
            due_days=int(d.get("due_days", 30)),
            business_days=bool(d.get("business_days", False)),
        )
