from datetime import date
from decimal import Decimal

from shipyard.manifest import build_manifest, paginate
from shipyard.parcels import Parcel, Shipment


def ship(i, status="booked", origin="CHI", day=date(2024, 5, 1)):
    p = Parcel(f"p{i}", Decimal("1.5"), (Decimal(10), Decimal(10), Decimal(10)))
    return Shipment(f"S{i}", "c", origin, f"6{i}000", "US", day, [p], status=status)


def test_manifest_filters():
    lines = build_manifest([ship(1), ship(2, "cancelled"), ship(3, origin="NYC"), ship(4, day=date(2024, 5, 2))], "CHI", date(2024, 5, 1))
    assert [l.shipment_id for l in lines] == ["S1"]


def test_paginate():
    assert paginate([], 10) == [[]]
