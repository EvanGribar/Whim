from datetime import date
from decimal import Decimal
from pathlib import Path

import shipyard
from shipyard.config import load
from shipyard.manifest import build_manifest, render_text
from shipyard.parcels import Parcel, Shipment
from shipyard.rating import quote

D = (Decimal(10), Decimal(10), Decimal(10))


def test_field_roundtrip():
    p = Parcel("p", Decimal("2"), D, hazmat=True)
    assert Parcel.from_dict(p.to_dict()).hazmat is True
    d = Parcel("q", Decimal("2"), D).to_dict()
    d.pop("hazmat", None)
    assert Parcel.from_dict(d).hazmat is False


def test_surcharge_per_hazmat_parcel(tmp_path):
    cfg = load(tmp_path / "none.toml")
    parcels = [Parcel("a", Decimal("2"), D, hazmat=True), Parcel("b", Decimal("2"), D, hazmat=True), Parcel("c", Decimal("2"), D)]
    q = quote(Shipment("s", "c", "CHI", "60611", "US", date(2024, 5, 1), parcels), 1, cfg)
    assert q.surcharges["hazmat"] == Decimal("70.00")
    base = q.base
    assert q.surcharges["fuel"] == (base * Decimal("8.5") / 100).quantize(Decimal("0.01"))


def test_no_surcharge_without_hazmat(tmp_path):
    cfg = load(tmp_path / "none.toml")
    q = quote(Shipment("s", "c", "CHI", "60611", "US", date(2024, 5, 1), [Parcel("a", Decimal("2"), D)]), 1, cfg)
    assert "hazmat" not in q.surcharges or q.surcharges["hazmat"] == 0


def test_setting_override(tmp_path):
    t = tmp_path / "s.toml"
    t.write_text("[rating]\nhazmat_surcharge = 10.5\n", encoding="utf8")
    q = quote(Shipment("s", "c", "CHI", "60611", "US", date(2024, 5, 1), [Parcel("a", Decimal("2"), D, hazmat=True)]), 1, load(t))
    assert q.surcharges["hazmat"] == Decimal("10.50")


def test_manifest():
    s1 = Shipment("S1", "c", "CHI", "10001", "US", date(2024, 5, 1), [Parcel("a", Decimal("2"), D, hazmat=True), Parcel("b", Decimal("1"), D)])
    s2 = Shipment("S2", "c", "CHI", "20001", "US", date(2024, 5, 1), [Parcel("c", Decimal("2"), D)])
    lines = build_manifest([s1, s2], "CHI", date(2024, 5, 1))
    assert [l.hazmat for l in lines] == [1, 0]
    text = render_text(lines, "CHI", date(2024, 5, 1)).splitlines()
    s1_line = next(l for l in text if l.startswith("S1"))
    s2_line = next(l for l in text if l.startswith("S2"))
    assert s1_line.rstrip().endswith("HAZMAT")
    assert "HAZMAT" not in s2_line


def test_documented():
    root = Path(shipyard.__file__).resolve().parents[1]
    assert "hazmat_surcharge" in (root / "docs" / "settings.md").read_text(encoding="utf8")
