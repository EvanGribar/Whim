from datetime import time

import pytest

from shipyard.schedule import Window, parse_window


@pytest.mark.parametrize("text,start,end", [
    ("9-11", time(9), time(11)),
    ("9am-11am", time(9), time(11)),
    ("09:00\u201311:00", time(9), time(11)),
    ("14:30-16", time(14, 30), time(16)),
    ("noon-2pm", time(12), time(14)),
    ("9:30 am - 11 am", time(9, 30), time(11)),
    ("09:00-11:30", time(9), time(11, 30)),
    ("9AM-11AM", time(9), time(11)),
])
def test_accepts(text, start, end):
    assert parse_window(text) == Window(start, end)


@pytest.mark.parametrize("bad", ["11-9", "25:00-26:00", "9:75-11", "morning", "", "9-", "3pm-1pm"])
def test_rejects(bad):
    with pytest.raises(ValueError):
        parse_window(bad)
