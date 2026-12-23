import subprocess
from datetime import date
from decimal import Decimal
from pathlib import Path

import shipyard
from shipyard.parcels import Parcel, Shipment

ROOT = Path(shipyard.__file__).resolve().parents[1]
D = (Decimal(10), Decimal(10), Decimal(10))


def test_attribute_renamed():
    p = Parcel("p", weight_kg=Decimal("2.5"), dims=D)
    assert p.weight_kg == Decimal("2.5")
    assert not hasattr(p, "weight")


def test_format_unchanged():
    p = Parcel("p", Decimal("2.5"), D)
    d = p.to_dict()
    assert d["weight"] == "2.5" and "weight_kg" not in d
    assert Parcel.from_dict(d) == p
    assert Parcel.from_dict({"id": "x", "weight": "3 lb", "dims": "10x10x10"}).weight_kg.quantize(Decimal("0.01")) == Decimal("1.36")


def test_total_weight():
    s = Shipment("s", "c", "CHI", "1", "US", date(2024, 1, 1), [Parcel("a", Decimal("1.5"), D), Parcel("b", Decimal("2"), D)])
    assert s.total_weight() == Decimal("3.5")


def test_no_old_attribute_uses():
    hits = subprocess.run(["grep", "-rnE", r"\.weight\b", "--include=*.py", str(ROOT / "shipyard"), str(ROOT / "tests")], capture_output=True, text=True).stdout
    assert hits == "", hits
