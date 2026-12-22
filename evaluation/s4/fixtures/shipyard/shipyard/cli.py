"""`python -m shipyard <command>`."""
from __future__ import annotations

import argparse
from datetime import date
from decimal import Decimal
from pathlib import Path

from . import config as config_mod
from .manifest import build_manifest, render_text
from .parcels import Parcel, Shipment
from .rating import quote
from .routing import Network
from .schedule import estimate_delivery
from .storage import Store
from .units import parse_dims, parse_weight
from .zones import zone_for

DEPOT_COUNTRY = {"CHI": "US", "NYC": "US", "DAL": "US", "LAX": "US", "TOR": "CA", "MEX": "MX"}
DEPOT_POSTCODE = {"CHI": "60601", "NYC": "10001", "DAL": "75201", "LAX": "90001", "TOR": "M5V", "MEX": "06000"}


def cmd_quote(args, cfg) -> int:
    parcel = Parcel("p1", parse_weight(args.weight), parse_dims(args.dims))
    parcel.validate()
    origin_country = DEPOT_COUNTRY[args.origin]
    shipment = Shipment("q", "walk-in", args.origin, args.postcode, args.country, date.today(), [parcel], residential=args.residential)
    zone = zone_for(origin_country, DEPOT_POSTCODE[args.origin], args.country, args.postcode)
    q = quote(shipment, zone, cfg, args.tier)
    print(f"zone {zone}  base {q.base}")
    for name, amount in sorted(q.surcharges.items()):
        print(f"  {name:<12}{amount:>8}")
    print(f"total {q.total} {cfg['rating.currency']}")
    return 0


def cmd_route(args, cfg) -> int:
    net = Network.from_toml(args.network or cfg["network.depots_file"])
    hours, path = net.route(args.origin, args.destination, int(cfg["network.max_hops"]))
    ship_on = date.fromisoformat(args.ship_on) if args.ship_on else date.today()
    print(" -> ".join(path))
    print(f"{hours:.1f} h line haul, delivery by {estimate_delivery(ship_on, hours).isoformat()}")
    return 0


def cmd_manifest(args, cfg) -> int:
    store = Store(cfg["storage.path"])
    shipments = [Shipment.from_dict(d) for d in store.iter("shipments")]
    day = date.fromisoformat(args.day)
    lines = build_manifest(shipments, args.depot, day, cfg["manifest.include_cancelled"])
    print(render_text(lines, args.depot, day))
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="shipyard")
    p.add_argument("--config", default="shipyard.toml")
    sub = p.add_subparsers(dest="command", required=True)
    q = sub.add_parser("quote")
    q.add_argument("--origin", default="CHI", choices=sorted(DEPOT_COUNTRY))
    q.add_argument("--country", default="US")
    q.add_argument("--postcode", required=True)
    q.add_argument("--weight", required=True)
    q.add_argument("--dims", required=True)
    q.add_argument("--tier", default="standard")
    q.add_argument("--residential", action="store_true")
    q.set_defaults(func=cmd_quote)
    r = sub.add_parser("route")
    r.add_argument("origin")
    r.add_argument("destination")
    r.add_argument("--network")
    r.add_argument("--ship-on")
    r.set_defaults(func=cmd_route)
    m = sub.add_parser("manifest")
    m.add_argument("depot")
    m.add_argument("day")
    m.set_defaults(func=cmd_manifest)
    return p


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    return args.func(args, config_mod.load(args.config))


if __name__ == "__main__":
    raise SystemExit(main())
