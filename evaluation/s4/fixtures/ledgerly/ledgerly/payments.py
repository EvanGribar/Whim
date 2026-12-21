"""Payments and allocation of payments to open invoices."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from typing import Any

from .dates import parse_date
from .invoices import Invoice
from .money import Money


@dataclass
class Payment:
    id: str
    customer_id: str
    amount: Money
    received_on: date
    reference: str = ""

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "customer_id": self.customer_id,
            "amount": str(self.amount.amount),
            "currency": self.amount.currency,
            "received_on": self.received_on.isoformat(),
            "reference": self.reference,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> "Payment":
        return cls(d["id"], d["customer_id"], Money.of(d["amount"], d["currency"]), parse_date(d["received_on"]), d.get("reference", ""))


def allocate(payment: Payment, invoices: list[Invoice]) -> dict[str, Money]:
    """Apply a payment to the customer's issued invoices, oldest first.

    Returns invoice id -> amount applied. Invoices fully covered are marked paid.
    Any remainder stays unapplied (credit on account).
    """
    remaining = payment.amount
    applied: dict[str, Money] = {}
    open_invoices = sorted(
        (i for i in invoices if i.customer_id == payment.customer_id and i.status == "issued" and i.currency == payment.amount.currency),
        key=lambda i: (i.issued_on, i.id),
    )
    for inv in open_invoices:
        if remaining.is_zero():
            break
        due = inv.gross
        if remaining.amount >= due.amount:
            applied[inv.id] = due
            remaining = remaining - due
            inv.transition("paid")
        else:
            applied[inv.id] = remaining
            remaining = Money.zero(remaining.currency)
    return applied
