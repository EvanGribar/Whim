"""Destination zones from origin country and postcode."""
from __future__ import annotations

# Zone by (origin country, destination country) for cross-border lanes.
CROSS_BORDER = {
    ("US", "CA"): 6, ("US", "MX"): 7, ("CA", "US"): 6, ("MX", "US"): 7,
    ("DE", "NL"): 3, ("DE", "PL"): 4, ("NL", "DE"): 3, ("PL", "DE"): 4, ("NL", "PL"): 5, ("PL", "NL"): 5,
}

# Postcode prefixes served only by partner carriers.
REMOTE_PREFIXES = {"US": ("995", "996", "997", "998", "999", "967", "968"), "CA": ("X", "Y"), "MX": ("23",)}


def domestic_zone(origin_postcode: str, dest_postcode: str) -> int:
    """Zones 1-5 by distance between the first postcode digits."""
    try:
        a, b = int(origin_postcode[0]), int(dest_postcode[0])
    except (ValueError, IndexError):
        return 5
    return min(5, 1 + abs(a - b))


def zone_for(origin_country: str, origin_postcode: str, dest_country: str, dest_postcode: str) -> int:
    if origin_country == dest_country:
        return domestic_zone(origin_postcode, dest_postcode)
    try:
        return CROSS_BORDER[(origin_country, dest_country)]
    except KeyError:
        raise ValueError(f"no lane {origin_country}->{dest_country}") from None


def is_remote(country: str, postcode: str) -> bool:
    return postcode.upper().startswith(REMOTE_PREFIXES.get(country, ()))
