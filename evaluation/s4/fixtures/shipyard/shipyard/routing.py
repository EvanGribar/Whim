"""Line-haul routing between depots."""
from __future__ import annotations

import heapq
import tomllib
from dataclasses import dataclass
from pathlib import Path


class NoRoute(LookupError):
    pass


@dataclass(frozen=True)
class Lane:
    origin: str
    destination: str
    hours: float
    modes: tuple[str, ...] = ("road",)


class Network:
    def __init__(self, lanes: list[Lane]):
        self.adj: dict[str, list[Lane]] = {}
        for lane in lanes:
            self.adj.setdefault(lane.origin, []).append(lane)
            self.adj.setdefault(lane.destination, [])

    @classmethod
    def from_toml(cls, path: str | Path) -> "Network":
        with open(path, "rb") as f:
            data = tomllib.load(f)
        lanes = []
        for item in data.get("lane", []):
            modes = tuple(item.get("modes", ["road"]))
            lanes.append(Lane(item["from"], item["to"], float(item["hours"]), modes))
            if item.get("bidirectional", True):
                lanes.append(Lane(item["to"], item["from"], float(item["hours"]), modes))
        return cls(lanes)

    def depots(self) -> list[str]:
        return sorted(self.adj)

    def route(self, origin: str, destination: str, max_hops: int = 4, allowed_modes: set[str] | None = None) -> tuple[float, list[str]]:
        """Fastest path by total hours with at most `max_hops` lanes."""
        if origin not in self.adj or destination not in self.adj:
            raise NoRoute(f"unknown depot {origin if origin not in self.adj else destination}")
        best: dict[tuple[str, int], float] = {(origin, 0): 0.0}
        heap = [(0.0, 0, origin, [origin])]
        while heap:
            hours, hops, node, path = heapq.heappop(heap)
            if node == destination:
                return hours, path
            if hops == max_hops:
                continue
            for lane in self.adj[node]:
                if allowed_modes is not None and not (set(lane.modes) & allowed_modes):
                    continue
                nh = hours + lane.hours
                key = (lane.destination, hops + 1)
                if nh < best.get(key, float("inf")):
                    best[key] = nh
                    heapq.heappush(heap, (nh, hops + 1, lane.destination, path + [lane.destination]))
        raise NoRoute(f"no route {origin}->{destination} within {max_hops} hops")
