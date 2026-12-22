"""Configuration from shipyard.toml, with SHIPYARD__SECTION__KEY overrides."""
from __future__ import annotations

import os
import tomllib
from copy import deepcopy
from pathlib import Path
from typing import Any

DEFAULTS: dict[str, dict[str, Any]] = {
    "rating": {
        "currency": "USD",
        "dim_divisor": 5000,
        "fuel_surcharge_percent": 8.5,
        "residential_surcharge": 4.25,
        "remote_surcharge": 12.0,
        "min_charge": 6.50,
        "waive_residential_for_tiers": ["gold"],
    },
    "network": {"hub": "CHI", "max_hops": 4, "depots_file": "network.toml"},
    "manifest": {"page_size": 50, "include_cancelled": False},
    "storage": {"path": "data"},
}


def _coerce(raw: str, like: Any) -> Any:
    if isinstance(like, bool):
        return raw.strip().lower() in ("1", "true", "yes", "on")
    if isinstance(like, int):
        return int(raw)
    if isinstance(like, float):
        return float(raw)
    if isinstance(like, list):
        return [x.strip() for x in raw.split(",") if x.strip()]
    return raw


class Config:
    def __init__(self, data: dict[str, dict[str, Any]], source: str):
        self.data = data
        self.source = source

    def __getitem__(self, dotted: str) -> Any:
        section, key = dotted.split(".", 1)
        env = os.environ.get(f"SHIPYARD__{section.upper()}__{key.upper()}")
        value = self.data.get(section, {}).get(key)
        if env is not None:
            return _coerce(env, value if value is not None else "")
        if value is None:
            raise KeyError(dotted)
        return value


def load(path: str | Path | None = None) -> Config:
    data = deepcopy(DEFAULTS)
    source = "<defaults>"
    if path is not None and Path(path).exists():
        with open(path, "rb") as f:
            loaded = tomllib.load(f)
        for section, values in loaded.items():
            data.setdefault(section, {}).update(values)
        source = str(path)
    return Config(data, source)
