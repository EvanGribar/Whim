"""Daily departure manifests per depot."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from decimal import Decimal

from .parcels import Shipment


@dataclass
class ManifestLine:
    shipment_id: str
    parcels: int
    weight_kg: Decimal
    destination: str


def build_manifest(shipments: list[Shipment], depot: str, day: date, include_cancelled: bool = False) -> list[ManifestLine]:
    lines = []
    for s in shipments:
        if s.origin != depot or s.ship_on != day:
            continue
        if s.status == "cancelled" and not include_cancelled:
            continue
        lines.append(ManifestLine(s.id, len(s.parcels), s.total_weight(), f"{s.destination_country}-{s.destination_postcode}"))
    lines.sort(key=lambda l: (l.destination, l.shipment_id))
    return lines


def paginate(lines: list[ManifestLine], page_size: int) -> list[list[ManifestLine]]:
    if page_size < 1:
        raise ValueError("page_size must be at least 1")
    return [lines[i : i + page_size] for i in range(0, len(lines), page_size)] or [[]]


def render_text(lines: list[ManifestLine], depot: str, day: date) -> str:
    out = [f"MANIFEST {depot} {day.isoformat()}", f"{'shipment':<14}{'pcs':>4}{'kg':>10}  destination"]
    for l in lines:
        out.append(f"{l.shipment_id:<14}{l.parcels:>4}{l.weight_kg:>10.2f}  {l.destination}")
    total = sum((l.weight_kg for l in lines), Decimal("0"))
    out.append(f"{len(lines)} shipments, {total:.2f} kg")
    return "\n".join(out)
