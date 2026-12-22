from datetime import date
from decimal import Decimal

from shipyard.config import load
from shipyard.parcels import Parcel, Shipment
from shipyard.rating import billable_weight, quote


def parcel(w, dims=(Decimal(10), Decimal(10), Decimal(10))):
    return Parcel("p", Decimal(str(w)), dims)


def test_billable_weight_rounds_up_and_uses_dim_weight():
    assert billable_weight(parcel("2.3"), 5000) == 3
    big = parcel("1", (Decimal(50), Decimal(40), Decimal(30)))  # 60000 cm3 / 5000 = 12 kg
    assert billable_weight(big, 5000) == 12


def test_quote_domestic(tmp_path):
    cfg = load(tmp_path / "none.toml")
    s = Shipment("s1", "c1", "CHI", "60611", "US", date(2024, 5, 1), [parcel("2.3")])
    q = quote(s, 1, cfg)
    assert q.base == Decimal("6.50")  # 5.20 + 2 * 0.60 = 6.40, raised to min charge
    assert q.surcharges["fuel"] == Decimal("0.55")
    assert q.total == Decimal("7.05")


def test_residential_waived_for_gold(tmp_path):
    cfg = load(tmp_path / "none.toml")
    s = Shipment("s1", "c1", "CHI", "60611", "US", date(2024, 5, 1), [parcel("2")], residential=True)
    assert "residential" in quote(s, 2, cfg).surcharges
    assert "residential" not in quote(s, 2, cfg, "gold").surcharges
