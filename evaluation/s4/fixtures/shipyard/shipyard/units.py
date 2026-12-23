"""Weights and dimensions. Internally everything is kilograms and centimetres."""
from __future__ import annotations

import re
from decimal import Decimal

KG_PER_LB = Decimal("0.45359237")
CM_PER_IN = Decimal("2.54")

_WEIGHT = re.compile(r"^\s*(\d+(?:\.\d+)?)\s*(kg|g|lb|lbs|oz)?\s*$", re.I)
_DIMS = re.compile(r"^\s*(\d+(?:\.\d+)?)\s*[x×]\s*(\d+(?:\.\d+)?)\s*[x×]\s*(\d+(?:\.\d+)?)\s*(cm|in|mm)?\s*$", re.I)


def parse_weight(text: str) -> Decimal:
    """'2.5kg', '800 g', '3 lb', '12oz', or a bare number of kilograms."""
    m = _WEIGHT.match(text)
    if not m:
        raise ValueError(f"bad weight: {text!r}")
    value, unit = Decimal(m.group(1)), (m.group(2) or "kg").lower()
    if unit == "kg":
        return value
    if unit == "g":
        return value / 1000
    if unit in ("lb", "lbs"):
        return value * KG_PER_LB
    return value * KG_PER_LB / 16


def parse_dims(text: str) -> tuple[Decimal, Decimal, Decimal]:
    """'40x30x20', '16x12x8 in', '400x300x200mm' -> centimetres (L, W, H)."""
    m = _DIMS.match(text)
    if not m:
        raise ValueError(f"bad dimensions: {text!r}")
    dims = [Decimal(g) for g in m.groups()[:3]]
    unit = (m.group(4) or "cm").lower()
    factor = {"cm": Decimal(1), "in": CM_PER_IN, "mm": Decimal("0.1")}[unit]
    l, w, h = (d * factor for d in dims)
    return l, w, h


def volume_cm3(dims: tuple[Decimal, Decimal, Decimal]) -> Decimal:
    l, w, h = dims
    return l * w * h


def girth(dims: tuple[Decimal, Decimal, Decimal]) -> Decimal:
    """Length plus girth: the longest side plus twice the other two."""
    a, b, c = sorted(dims, reverse=True)
    return a + 2 * (b + c)
