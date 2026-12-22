from pathlib import Path

import pytest

import shipyard
from shipyard.routing import Network, NoRoute

NET = Path(shipyard.__file__).resolve().parents[1] / "network.toml"


@pytest.mark.parametrize("a,b", [("TOR", "LAX"), ("MEX", "CHI"), ("LAX", "NYC"), ("TOR", "CHI"), ("NYC", "LAX")])
def test_routes_both_directions(a, b):
    hours, path = Network.from_toml(NET).route(a, b)
    assert path[0] == a and path[-1] == b


def test_one_way_lanes_still_one_way(tmp_path):
    t = tmp_path / "n.toml"
    t.write_text('[[lane]]\nfrom = "A"\nto = "B"\nhours = 1\nbidirectional = false\n\n[[lane]]\nfrom = "B"\nto = "C"\nhours = 2\n', encoding="utf8")
    net = Network.from_toml(t)
    assert net.route("A", "C")[1] == ["A", "B", "C"]
    assert net.route("C", "B")[1] == ["C", "B"]
    with pytest.raises(NoRoute):
        net.route("B", "A")
