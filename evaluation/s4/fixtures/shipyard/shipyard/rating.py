"""Price quotes: billable weight, zone base rates and surcharges."""
from __future__ import annotations

import math
from dataclasses import dataclass, field
from decimal import ROUND_HALF_UP, Decimal

from .config import Config
from .parcels import Parcel, Shipment
from .zones import is_remote

# Base price per zone: (first kg, each additional kg).
ZONE_RATES = {
    1: (Decimal("5.20"), Decimal("0.60")),
    2: (Decimal("5.90"), Decimal("0.75")),
    3: (Decimal("6.80"), Decimal("0.95")),
    4: (Decimal("7.60"), Decimal("1.15")),
    5: (Decimal("8.90"), Decimal("1.40")),
    6: (Decimal("14.50"), Decimal("2.60")),
    7: (Decimal("16.00"), Decimal("3.10")),
}

CENT = Decimal("0.01")


@dataclass
class Quote:
    base: Decimal
    surcharges: dict[str, Decimal] = field(default_factory=dict)

    @property
    def total(self) -> Decimal:
        return (self.base + sum(self.surcharges.values(), Decimal("0"))).quantize(CENT, ROUND_HALF_UP)


def dimensional_weight(parcel: Parcel, divisor: int) -> Decimal:
    return parcel.volume / Decimal(divisor)


def billable_weight(parcel: Parcel, divisor: int) -> int:
    """Carriers bill the greater of actual and dimensional weight, in whole
    kilograms, rounding any fraction up."""
    w = max(parcel.weight, dimensional_weight(parcel, divisor))
    return max(1, math.ceil(w))


def base_price(zone: int, kg: int) -> Decimal:
    first, extra = ZONE_RATES[zone]
    return first + extra * (kg - 1)


def quote(shipment: Shipment, zone: int, cfg: Config, customer_tier: str = "standard") -> Quote:
    divisor = int(cfg["rating.dim_divisor"])
    base = sum((base_price(zone, billable_weight(p, divisor)) for p in shipment.parcels), Decimal("0"))
    base = max(base, Decimal(str(cfg["rating.min_charge"])))
    q = Quote(base.quantize(CENT, ROUND_HALF_UP))
    if shipment.residential and customer_tier not in cfg["rating.waive_residential_for_tiers"]:
        q.surcharges["residential"] = Decimal(str(cfg["rating.residential_surcharge"]))
    if is_remote(shipment.destination_country, shipment.destination_postcode):
        q.surcharges["remote"] = Decimal(str(cfg["rating.remote_surcharge"]))
    fuel_pct = Decimal(str(cfg["rating.fuel_surcharge_percent"]))
    q.surcharges["fuel"] = (q.base * fuel_pct / 100).quantize(CENT, ROUND_HALF_UP)
    return q
