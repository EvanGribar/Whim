import io
from contextlib import redirect_stdout
from datetime import date
from decimal import Decimal
from pathlib import Path

import pytest

import shipyard
from shipyard.cli import main
from shipyard.config import load
from shipyard.parcels import Parcel, Shipment
from shipyard.rating import quote
from shipyard.storage import Store

D = (Decimal(10), Decimal(10), Decimal(10))
ROOT = Path(shipyard.__file__).resolve().parents[1]


def ship(n, sid="s"):
    return Shipment(sid, "c", "CHI", "60611", "US", date(2024, 5, 1), [Parcel(f"p{i}", Decimal("1"), D) for i in range(n)])


def test_no_discount_below_tier(tmp_path):
    q = quote(ship(4), 1, load(tmp_path / "x.toml"))
    assert q.base == Decimal("20.80")


def test_five_percent(tmp_path):
    q = quote(ship(5), 1, load(tmp_path / "x.toml"))
    assert q.base == Decimal("24.70")  # 26.00 * 0.95
    assert q.surcharges["fuel"] == Decimal("2.10")


def test_ten_percent(tmp_path):
    q = quote(ship(20), 1, load(tmp_path / "x.toml"))
    assert q.base == Decimal("93.60")


def test_min_charge_after_discount(tmp_path):
    t = tmp_path / "s.toml"
    t.write_text("[rating]\nmin_charge = 30.0\n", encoding="utf8")
    assert quote(ship(5), 1, load(t)).base == Decimal("30.00")


def test_custom_tiers(tmp_path):
    t = tmp_path / "s.toml"
    t.write_text("[rating]\nvolume_tiers = [[2, 50.0]]\n", encoding="utf8")
    assert quote(ship(2), 1, load(t)).base == Decimal("6.50")  # 10.40 * 0.5 = 5.20 -> min charge


def _store_with_shipments(tmp_path, monkeypatch):
    monkeypatch.setenv("SHIPYARD__STORAGE__PATH", str(tmp_path / "data"))
    st = Store(tmp_path / "data")
    st.save("shipments", ship(2, "S1").to_dict())
    s2 = ship(1, "S2")
    s2.destination_postcode = "10001"
    st.save("shipments", s2.to_dict())


def test_csv_manifest(tmp_path, monkeypatch):
    _store_with_shipments(tmp_path, monkeypatch)
    buf = io.StringIO()
    with redirect_stdout(buf):
        main(["--config", str(tmp_path / "none.toml"), "manifest", "CHI", "2024-05-01", "--format", "csv"])
    assert buf.getvalue().strip().splitlines() == ["shipment,parcels,weight_kg,destination", "S2,1,1.00,US-10001", "S1,2,2.00,US-60611"]


def test_text_manifest_default(tmp_path, monkeypatch):
    _store_with_shipments(tmp_path, monkeypatch)
    buf = io.StringIO()
    with redirect_stdout(buf):
        main(["--config", str(tmp_path / "none.toml"), "manifest", "CHI", "2024-05-01"])
    assert buf.getvalue().startswith("MANIFEST CHI 2024-05-01")


@pytest.mark.parametrize("kind,rid", [("../x", "a"), ("shipments", "../../etc"), ("a/b", "x"), ("shipments", ""), (".hidden", "x"), ("shipments", "a\\b"), ("shipments", ".x")])
def test_store_rejects(tmp_path, kind, rid):
    st = Store(tmp_path)
    with pytest.raises(ValueError):
        st.save(kind, {"id": rid})
    with pytest.raises(ValueError):
        st.load(kind, rid)
    with pytest.raises(ValueError):
        st.delete(kind, rid)


def test_docs():
    assert "volume_tiers" in (ROOT / "docs" / "settings.md").read_text(encoding="utf8")
    assert "--format" in (ROOT / "README.md").read_text(encoding="utf8")
