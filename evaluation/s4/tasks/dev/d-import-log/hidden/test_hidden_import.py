from pathlib import Path

from ledgerly import importer
from ledgerly.config import Config, load
from ledgerly.storage import Store

CSV = "invoice_id,customer_id,currency,issued_on,description,quantity,unit_price,tax_rate\nI1,c1,USD,2024-06-01,x,1,10.00,0\nI2,c1,USD,2024-06-01,y,2,5.00,0\n"


def _flaky_store(tmp_path, failures):
    store = Store(tmp_path / "data")
    coll = store.collection("invoices")
    real_put = coll.put
    state = {"left": failures}

    def put(doc):
        if state["left"]:
            state["left"] -= 1
            raise importer.TransientStoreError("locked")
        return real_put(doc)

    coll.put = put
    return store


def _cfg(tmp_path, backoff):
    ini = tmp_path / "l.ini"
    ini.write_text(f"[import]\nretry_backoff = {backoff}\nretry_limit = 3\n", encoding="utf8")
    return load(ini)


def test_retries_with_duration_units(tmp_path):
    csv_path = tmp_path / "in.csv"
    csv_path.write_text(CSV, encoding="utf8")
    sleeps = []
    res = importer.run_import(csv_path, _flaky_store(tmp_path, 2), _cfg(tmp_path, "1.5s"), sleep=sleeps.append)
    assert res.imported == 2
    assert sleeps == [1.5, 3.0]


def test_milliseconds(tmp_path):
    csv_path = tmp_path / "in.csv"
    csv_path.write_text(CSV, encoding="utf8")
    sleeps = []
    importer.run_import(csv_path, _flaky_store(tmp_path, 1), _cfg(tmp_path, "250ms"), sleep=sleeps.append)
    assert sleeps == [0.25]


def test_gives_up_after_limit(tmp_path):
    import pytest

    csv_path = tmp_path / "in.csv"
    csv_path.write_text(CSV, encoding="utf8")
    with pytest.raises(importer.TransientStoreError):
        importer.run_import(csv_path, _flaky_store(tmp_path, 10), _cfg(tmp_path, "1s"), sleep=lambda s: None)
