from decimal import Decimal

import pytest

from shipyard.units import girth, parse_dims, parse_weight


def test_weights():
    assert parse_weight("2.5kg") == Decimal("2.5")
    assert parse_weight("800 g") == Decimal("0.8")
    assert parse_weight("1 lb").quantize(Decimal("0.001")) == Decimal("0.454")
    with pytest.raises(ValueError):
        parse_weight("heavy")


def test_dims():
    assert parse_dims("40x30x20") == (Decimal(40), Decimal(30), Decimal(20))
    assert parse_dims("10x10x10 in")[0] == Decimal("25.40")
    assert girth((Decimal(10), Decimal(50), Decimal(20))) == Decimal(110)
