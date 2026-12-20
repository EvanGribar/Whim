"""Discount rules for order lines."""

# (minimum quantity, percent off), checked from the largest tier down.
BULK_TIERS = [(10, 5), (50, 10), (100, 15)]


def bulk_percent(quantity):
    """Return the bulk discount percent for a quantity."""
    for minimum, percent in BULK_TIERS:
        if quantity >= minimum:
            return percent
    return 0
