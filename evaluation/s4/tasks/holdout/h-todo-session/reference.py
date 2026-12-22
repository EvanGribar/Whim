def rep(p, old, new):
    s = p.read_text()
    assert old in s, old
    p.write_text(s.replace(old, new, 1))


def solve(wd):
    cfg = wd / "shipyard/config.py"
    rep(cfg, '"min_charge": 6.50,', '"min_charge": 6.50,\n        "volume_tiers": [[5, 5.0], [20, 10.0]],')
    r = wd / "shipyard/rating.py"
    rep(r, '    base = max(base, Decimal(str(cfg["rating.min_charge"])))',
        '    pct = Decimal("0")\n    for count, p in sorted(cfg["rating.volume_tiers"]):\n        if len(shipment.parcels) >= count:\n            pct = Decimal(str(p))\n    base = (base * (100 - pct) / 100).quantize(CENT, ROUND_HALF_UP)\n    base = max(base, Decimal(str(cfg["rating.min_charge"])))')
    st = wd / "shipyard/storage.py"
    rep(st, '    def _path(self, kind: str, record_id: str) -> Path:\n',
        '    def _path(self, kind: str, record_id: str) -> Path:\n        for part in (kind, record_id):\n            if not part or "/" in part or "\\\\" in part or ".." in part or part.startswith("."):\n                raise ValueError(f"bad path component {part!r}")\n')
    rep(st, '    def save(self, kind: str, record: dict[str, Any]) -> None:\n        path = self._path(kind, record["id"])', '    def save(self, kind: str, record: dict[str, Any]) -> None:\n        path = self._path(kind, record.get("id", ""))')
    cli = wd / "shipyard/cli.py"
    rep(cli, '    print(render_text(lines, args.depot, day))', '    if args.format == "csv":\n        print("shipment,parcels,weight_kg,destination")\n        for l in lines:\n            print(f"{l.shipment_id},{l.parcels},{l.weight_kg:.2f},{l.destination}")\n        return 0\n    print(render_text(lines, args.depot, day))')
    rep(cli, '    m.add_argument("day")\n', '    m.add_argument("day")\n    m.add_argument("--format", choices=["text", "csv"], default="text")\n')
    (wd / "docs/settings.md").write_text((wd / "docs/settings.md").read_text() + "- `rating.volume_tiers`: discount tiers.\n")
    (wd / "README.md").write_text((wd / "README.md").read_text() + "\nUse `--format csv` for CSV manifests.\n")
