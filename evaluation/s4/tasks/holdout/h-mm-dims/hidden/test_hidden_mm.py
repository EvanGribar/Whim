from datetime import date
from decimal import Decimal

from shipyard.config import load
from shipyard.parcels import Parcel, Shipment
from shipyard.rating import quote
from shipyard.units import parse_dims


def test_mm_dims():
    assert parse_dims("400x300x200mm") == (Decimal("40.0"), Decimal("30.0"), Decimal("20.0"))
    assert parse_dims("405 x 300 x 200 MM")[0] == Decimal("40.5")


def test_other_units_unchanged():
    assert parse_dims("40x30x20") == (Decimal(40), Decimal(30), Decimal(20))
    assert parse_dims("10x10x10in")[2] == Decimal("25.40")


def test_quote_same_for_mm_and_cm(tmp_path):
    cfg = load(tmp_path / "none.toml")
    def q(dims):
        p = Parcel("p", Decimal("2"), parse_dims(dims))
        return quote(Shipment("s", "c", "CHI", "10001", "US", date(2024, 5, 1), [p]), 5, cfg).total
    assert q("400x300x200mm") == q("40x30x20")
