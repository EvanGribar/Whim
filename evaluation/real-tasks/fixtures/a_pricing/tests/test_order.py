from pricing.order import line_total, order_total
from pricing.discounts import bulk_percent


def test_no_discount_below_ten():
    assert line_total(250, 9) == 2250


def test_tiers():
    assert bulk_percent(10) == 5
    assert bulk_percent(49) == 5
    assert bulk_percent(50) == 10
    assert bulk_percent(100) == 15
    assert bulk_percent(500) == 15


def test_order_total():
    assert order_total([(100, 1), (100, 100)]) == 100 + 8500
