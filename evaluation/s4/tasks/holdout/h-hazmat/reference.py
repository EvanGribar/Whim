def rep(p, old, new):
    s = p.read_text()
    assert old in s, old
    p.write_text(s.replace(old, new, 1))


def solve(wd):
    par = wd / "shipyard/parcels.py"
    rep(par, '    declared_value: Decimal = Decimal("0")\n', '    declared_value: Decimal = Decimal("0")\n    hazmat: bool = False\n')
    rep(par, '"declared_value": str(self.declared_value)}', '"declared_value": str(self.declared_value), "hazmat": self.hazmat}')
    rep(par, 'Decimal(str(d.get("declared_value", "0"))))', 'Decimal(str(d.get("declared_value", "0"))), bool(d.get("hazmat", False)))')
    cfg = wd / "shipyard/config.py"
    rep(cfg, '"min_charge": 6.50,', '"min_charge": 6.50,\n        "hazmat_surcharge": 35.00,')
    r = wd / "shipyard/rating.py"
    rep(r, '    fuel_pct = ', '    n_haz = sum(1 for p in shipment.parcels if p.hazmat)\n    if n_haz:\n        q.surcharges["hazmat"] = (Decimal(str(cfg["rating.hazmat_surcharge"])) * n_haz).quantize(CENT)\n    fuel_pct = ')
    m = wd / "shipyard/manifest.py"
    rep(m, "    destination: str\n", "    destination: str\n    hazmat: int = 0\n")
    rep(m, 'f"{s.destination_country}-{s.destination_postcode}"))', 'f"{s.destination_country}-{s.destination_postcode}", sum(1 for p in s.parcels if p.hazmat)))')
    rep(m, '{l.destination}")', '{l.destination}" + (" HAZMAT" if l.hazmat else ""))')
    d = wd / "docs/settings.md"
    d.write_text(d.read_text() + "- `rating.hazmat_surcharge`: flat amount per hazardous parcel (35.00).\n")
