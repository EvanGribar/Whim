"""Parcels and shipments."""
from __future__ import annotations

from dataclasses import dataclass, field
from datetime import date
from decimal import Decimal
from typing import Any

from .units import girth, parse_dims, parse_weight, volume_cm3

MAX_WEIGHT_KG = Decimal("70")
MAX_LENGTH_GIRTH_CM = Decimal("330")


class ParcelRejected(ValueError):
    pass


@dataclass
class Parcel:
    id: str
    weight: Decimal  # kg
    dims: tuple[Decimal, Decimal, Decimal]  # cm
    declared_value: Decimal = Decimal("0")

    def validate(self) -> None:
        if self.weight <= 0:
            raise ParcelRejected(f"{self.id}: weight must be positive")
        if self.weight > MAX_WEIGHT_KG:
            raise ParcelRejected(f"{self.id}: {self.weight} kg exceeds {MAX_WEIGHT_KG} kg")
        if girth(self.dims) > MAX_LENGTH_GIRTH_CM:
            raise ParcelRejected(f"{self.id}: length plus girth exceeds {MAX_LENGTH_GIRTH_CM} cm")

    @property
    def volume(self) -> Decimal:
        return volume_cm3(self.dims)

    def to_dict(self) -> dict[str, Any]:
        return {"id": self.id, "weight": str(self.weight), "dims": [str(d) for d in self.dims], "declared_value": str(self.declared_value)}

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> "Parcel":
        dims = d["dims"]
        if isinstance(dims, str):
            parsed = parse_dims(dims)
        else:
            parsed = tuple(Decimal(str(x)) for x in dims)
        weight = d["weight"]
        w = parse_weight(weight) if isinstance(weight, str) and not weight.replace(".", "", 1).isdigit() else Decimal(str(weight))
        p = cls(d["id"], w, parsed, Decimal(str(d.get("declared_value", "0"))))
        p.validate()
        return p


@dataclass
class Shipment:
    id: str
    customer_id: str
    origin: str  # depot code
    destination_postcode: str
    destination_country: str
    ship_on: date
    parcels: list[Parcel] = field(default_factory=list)
    residential: bool = False
    status: str = "booked"  # booked, in_transit, delivered, cancelled

    def total_weight(self) -> Decimal:
        return sum((p.weight for p in self.parcels), Decimal("0"))

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "customer_id": self.customer_id,
            "origin": self.origin,
            "destination_postcode": self.destination_postcode,
            "destination_country": self.destination_country,
            "ship_on": self.ship_on.isoformat(),
            "parcels": [p.to_dict() for p in self.parcels],
            "residential": self.residential,
            "status": self.status,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> "Shipment":
        return cls(
            d["id"], d["customer_id"], d["origin"], d["destination_postcode"], d["destination_country"],
            date.fromisoformat(d["ship_on"]), [Parcel.from_dict(p) for p in d.get("parcels", [])],
            bool(d.get("residential", False)), d.get("status", "booked"),
        )
