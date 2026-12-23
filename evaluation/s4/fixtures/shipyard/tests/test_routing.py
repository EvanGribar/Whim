from pathlib import Path

import pytest

from shipyard.routing import Network, NoRoute

NET = Path(__file__).resolve().parents[1] / "network.toml"


def test_fastest_route():
    hours, path = Network.from_toml(NET).route("NYC", "LAX")
    assert path == ["NYC", "CHI", "LAX"]
    assert hours == 44.5


def test_modes_filter():
    hours, path = Network.from_toml(NET).route("NYC", "LAX", allowed_modes={"road"})
    assert path == ["NYC", "CHI", "DAL", "LAX"]


def test_hop_limit():
    with pytest.raises(NoRoute):
        Network.from_toml(NET).route("TOR", "MEX", max_hops=2)
