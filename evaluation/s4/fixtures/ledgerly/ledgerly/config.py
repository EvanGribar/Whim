"""Configuration: an INI file plus LEDGERLY_* environment overrides."""
from __future__ import annotations

import configparser
import os
from dataclasses import dataclass, field
from pathlib import Path

DEFAULTS = {
    "storage": {"path": "data", "fsync": "false"},
    "billing": {"currency": "USD", "due_days": "30", "business_days": "false", "late_fee_percent": "1.5"},
    "import": {"batch_size": "500", "retry_limit": "3", "retry_backoff": "2s", "strict": "true"},
    "reports": {"default_period": "month", "include_drafts": "false"},
}

_DURATION_UNITS = {"ms": 0.001, "s": 1.0, "m": 60.0, "h": 3600.0}


def parse_duration(text: str) -> float:
    """'250ms' -> 0.25, '2s' -> 2.0, '5m' -> 300.0. A bare number means seconds."""
    s = text.strip().lower()
    for suffix in sorted(_DURATION_UNITS, key=len, reverse=True):
        if s.endswith(suffix):
            return float(s[: -len(suffix)]) * _DURATION_UNITS[suffix]
    return float(s)


def parse_bool(text: str) -> bool:
    s = text.strip().lower()
    if s in ("1", "true", "yes", "on"):
        return True
    if s in ("0", "false", "no", "off"):
        return False
    raise ValueError(f"not a boolean: {text!r}")


@dataclass
class Config:
    values: dict[str, dict[str, str]] = field(default_factory=dict)
    source: str = "<defaults>"

    def get(self, section: str, key: str) -> str:
        env = os.environ.get(f"LEDGERLY_{section.upper()}_{key.upper()}")
        if env is not None:
            return env
        try:
            return self.values[section][key]
        except KeyError:
            raise KeyError(f"missing config {section}.{key}") from None

    def get_int(self, section: str, key: str) -> int:
        return int(self.get(section, key))

    def get_float(self, section: str, key: str) -> float:
        return float(self.get(section, key))

    def get_bool(self, section: str, key: str) -> bool:
        return parse_bool(self.get(section, key))

    def get_duration(self, section: str, key: str) -> float:
        return parse_duration(self.get(section, key))


def load(path: str | Path | None = None) -> Config:
    values = {s: dict(kv) for s, kv in DEFAULTS.items()}
    source = "<defaults>"
    if path is not None and Path(path).exists():
        cp = configparser.ConfigParser()
        cp.read(path, encoding="utf8")
        for section in cp.sections():
            values.setdefault(section, {}).update(cp[section])
        source = str(path)
    return Config(values, source)
