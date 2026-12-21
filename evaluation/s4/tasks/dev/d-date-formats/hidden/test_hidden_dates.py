import io
from contextlib import redirect_stdout
from datetime import date

import pytest

from ledgerly.cli import main
from ledgerly.dates import parse_date


@pytest.mark.parametrize("text", ["March 1, 2024", "Mar 1 2024", "1 March 2024", "2024/03/01", "MARCH 1, 2024", "mar 1, 2024", "2024-03-01", "3/1/2024"])
def test_formats(text):
    assert parse_date(text) == date(2024, 3, 1)


def test_today():
    assert parse_date("today") == date.today()


@pytest.mark.parametrize("bad", ["Smarch 1, 2024", "2024/13/01", "February 30, 2024", "", "next week"])
def test_rejects(bad):
    with pytest.raises(ValueError):
        parse_date(bad)


def test_cli_accepts_new_formats(tmp_path, monkeypatch):
    monkeypatch.setenv("LEDGERLY_STORAGE_PATH", str(tmp_path))
    buf = io.StringIO()
    with redirect_stdout(buf):
        rc = main(["--config", str(tmp_path / "none.ini"), "revenue", "January 15, 2024", "Mar 2 2024"])
    assert rc == 0
    out = buf.getvalue()
    assert "2024-01" in out and "2024-03" in out
