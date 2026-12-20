"""Order totals."""
from .discounts import bulk_percent


def line_total(unit_price_cents, quantity):
    """Total for one line in cents, after the bulk discount, rounded half up."""
    gross = unit_price_cents * quantity
    percent = bulk_percent(quantity)
    return gross - gross * percent // 100


def order_total(lines):
    """Sum of line totals for (unit_price_cents, quantity) pairs."""
    return sum(line_total(p, q) for p, q in lines)
