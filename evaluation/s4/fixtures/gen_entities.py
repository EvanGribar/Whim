"""Generate the CRUD entity modules and tests of a Stage 4 fixture project.

Run once when a fixture is created; its output is committed, so tasks never
depend on this script. Usage: gen_entities.py <project_dir> <package> <domain>
"""
from __future__ import annotations

import sys
import textwrap
from pathlib import Path

# field spec: (name, kind, extra) kinds: str, int, decimal, bool, date, choice, ref
DOMAINS = {
    "ledgerly": {
        "customer": [("name", "str", 120), ("email", "email", None), ("country", "choice", ["US", "DE", "GB", "JP", "CH", "FR"]), ("credit_limit", "decimal", "0"), ("active", "bool", True)],
        "vendor": [("name", "str", 120), ("iban", "str", 34), ("payment_terms", "int", (0, 120)), ("preferred", "bool", False)],
        "product": [("sku", "code", 16), ("title", "str", 200), ("unit_price", "decimal", "0"), ("stock", "int", (0, 10**6)), ("discontinued", "bool", False)],
        "tax_rate": [("code", "code", 8), ("percent", "decimal", "0"), ("region", "choice", ["EU", "US", "UK", "APAC"]), ("effective_from", "date", None)],
        "account": [("number", "code", 10), ("title", "str", 80), ("kind", "choice", ["asset", "liability", "equity", "income", "expense"]), ("balance", "decimal", None)],
        "journal_entry": [("account_id", "ref", "account"), ("amount", "decimal", None), ("memo", "str", 300), ("posted_on", "date", None), ("reversed", "bool", False)],
        "expense": [("vendor_id", "ref", "vendor"), ("amount", "decimal", "0"), ("category", "choice", ["travel", "software", "office", "meals", "other"]), ("incurred_on", "date", None), ("reimbursable", "bool", False)],
        "budget": [("account_id", "ref", "account"), ("year", "int", (2000, 2100)), ("limit", "decimal", "0"), ("locked", "bool", False)],
        "project": [("code", "code", 12), ("title", "str", 120), ("customer_id", "ref", "customer"), ("hourly_rate", "decimal", "0"), ("starts_on", "date", None)],
        "timesheet": [("project_id", "ref", "project"), ("employee_id", "ref", "employee"), ("hours", "decimal", "0"), ("worked_on", "date", None), ("billable", "bool", True)],
        "contract": [("customer_id", "ref", "customer"), ("title", "str", 200), ("value", "decimal", "0"), ("signed_on", "date", None), ("auto_renew", "bool", False)],
        "subscription": [("customer_id", "ref", "customer"), ("plan", "choice", ["basic", "team", "business", "enterprise"]), ("seats", "int", (1, 10000)), ("renews_on", "date", None), ("cancelled", "bool", False)],
        "discount": [("code", "code", 20), ("percent", "decimal", "0"), ("max_uses", "int", (0, 100000)), ("expires_on", "date", None)],
        "bank_account": [("name", "str", 80), ("iban", "str", 34), ("currency", "choice", ["USD", "EUR", "GBP", "JPY", "CHF"]), ("opening_balance", "decimal", None)],
        "employee": [("name", "str", 120), ("email", "email", None), ("department", "choice", ["finance", "sales", "engineering", "support", "ops"]), ("cost_rate", "decimal", "0"), ("active", "bool", True)],
        "reminder": [("invoice_id", "str", 40), ("level", "int", (1, 3)), ("sent_on", "date", None), ("channel", "choice", ["email", "letter", "phone"])],
    },
    "shipyard": {
        "carrier": [("name", "str", 120), ("scac", "code", 4), ("mode", "choice", ["road", "rail", "air", "sea"]), ("insured", "bool", True)],
        "depot": [("code", "code", 6), ("city", "str", 80), ("country", "choice", ["US", "CA", "MX", "DE", "NL", "PL"]), ("capacity", "int", (0, 10**6)), ("open", "bool", True)],
        "vehicle": [("plate", "code", 10), ("depot_id", "ref", "depot"), ("payload_kg", "decimal", "0"), ("kind", "choice", ["van", "truck", "trailer", "bike"]), ("in_service", "bool", True)],
        "driver": [("name", "str", 120), ("license_no", "code", 16), ("depot_id", "ref", "depot"), ("hours_this_week", "decimal", "0"), ("active", "bool", True)],
        "customer": [("name", "str", 120), ("email", "email", None), ("tier", "choice", ["standard", "silver", "gold"]), ("credit_days", "int", (0, 90))],
        "address": [("customer_id", "ref", "customer"), ("line1", "str", 200), ("postcode", "code", 10), ("country", "choice", ["US", "CA", "MX", "DE", "NL", "PL"]), ("residential", "bool", False)],
        "rate_card": [("carrier_id", "ref", "carrier"), ("zone", "int", (1, 9)), ("per_kg", "decimal", "0"), ("minimum", "decimal", "0"), ("valid_from", "date", None)],
        "pickup": [("address_id", "ref", "address"), ("window_start", "str", 8), ("window_end", "str", 8), ("scheduled_on", "date", None), ("done", "bool", False)],
        "incident": [("shipment_id", "str", 40), ("kind", "choice", ["damage", "loss", "delay", "refused"]), ("reported_on", "date", None), ("claim_amount", "decimal", "0")],
        "warehouse_slot": [("depot_id", "ref", "depot"), ("aisle", "code", 4), ("level", "int", (0, 12)), ("occupied", "bool", False)],
        "fuel_log": [("vehicle_id", "ref", "vehicle"), ("litres", "decimal", "0"), ("cost", "decimal", "0"), ("filled_on", "date", None)],
        "maintenance": [("vehicle_id", "ref", "vehicle"), ("kind", "choice", ["service", "tyres", "brakes", "inspection"]), ("due_on", "date", None), ("cost", "decimal", "0"), ("completed", "bool", False)],
        "tariff_code": [("code", "code", 10), ("description", "str", 200), ("duty_percent", "decimal", "0")],
        "contact": [("customer_id", "ref", "customer"), ("name", "str", 120), ("phone", "str", 20), ("primary", "bool", False)],
        "holiday": [("country", "choice", ["US", "CA", "MX", "DE", "NL", "PL"]), ("on", "date", None), ("name", "str", 80)],
        "zone_map": [("postcode_prefix", "code", 4), ("zone", "int", (1, 9)), ("remote", "bool", False)],
    },
}


def camel(name: str) -> str:
    return "".join(p.capitalize() for p in name.split("_"))


def field_type(kind: str) -> str:
    return {"str": "str", "email": "str", "code": "str", "choice": "str", "ref": "str", "int": "int",
            "decimal": "Decimal", "bool": "bool", "date": "date"}[kind]


def validation(name: str, kind: str, extra) -> list[str]:
    v = f"self.{name}"
    if kind == "str":
        return [f"if not {v}.strip():", f"    errors.append('{name} is required')",
                f"if len({v}) > {extra}:", f"    errors.append('{name} is longer than {extra}')"]
    if kind == "email":
        return [f"if '@' not in {v} or {v}.startswith('@') or {v}.endswith('@'):", f"    errors.append('{name} is not an email address')"]
    if kind == "code":
        return [f"if not {v} or not {v}.replace('-', '').isalnum():", f"    errors.append('{name} must be alphanumeric')",
                f"if len({v}) > {extra}:", f"    errors.append('{name} is longer than {extra}')"]
    if kind == "choice":
        return [f"if {v} not in {tuple(extra)!r}:", f"    errors.append(f\"{name} must be one of {tuple(extra)!r}, got {{{v}!r}}\")"]
    if kind == "ref":
        return [f"if not {v}:", f"    errors.append('{name} is required')"]
    if kind == "int":
        lo, hi = extra
        return [f"if not ({lo} <= {v} <= {hi}):", f"    errors.append('{name} must be between {lo} and {hi}')"]
    if kind == "decimal" and extra is not None:
        return [f"if {v} < Decimal({extra!r}):", f"    errors.append('{name} must be at least {extra}')"]
    return []


def parse_expr(name: str, kind: str) -> str:
    src = f"d[{name!r}]"
    return {"int": f"int({src})", "decimal": f"Decimal(str({src}))", "bool": f"bool({src})",
            "date": f"date.fromisoformat({src})"}.get(kind, f"str({src})")


def dump_expr(name: str, kind: str) -> str:
    v = f"self.{name}"
    return {"decimal": f"str({v})", "date": f"{v}.isoformat()"}.get(kind, v)


def sample(kind: str, extra, i: int):
    if kind in ("str",):
        return f"'Sample {i}'"
    if kind == "email":
        return f"'user{i}@example.com'"
    if kind == "code":
        return f"'C{i:03d}'"
    if kind == "choice":
        return repr(extra[i % len(extra)])
    if kind == "ref":
        return f"'ref-{i}'"
    if kind == "int":
        return str(extra[0] + i)
    if kind == "decimal":
        return f"Decimal('{10 * i + 5}.50')"
    if kind == "bool":
        return "True" if i % 2 else "False"
    if kind == "date":
        return f"date(2024, {1 + i % 12}, {1 + i % 27})"
    raise ValueError(kind)


def gen_module(pkg: str, ent: str, fields) -> str:
    cls = camel(ent)
    sort_keys = [n for n, k, _ in fields if k in ("str", "code", "date", "decimal", "int")]
    bool_fields = [n for n, k, _ in fields if k == "bool"]
    date_fields = [n for n, k, _ in fields if k == "date"]
    dec_fields = [n for n, k, _ in fields if k == "decimal"]
    ref_fields = [(n, e) for n, k, e in fields if k == "ref"]
    lines = [f'"""{cls} records: model, validation and repository."""', "from __future__ import annotations", "",
             "from dataclasses import dataclass", "from datetime import date", "from decimal import Decimal",
             "from typing import Any, Iterable", "", "from ..storage import Collection, Store", "", "",
             f"COLLECTION = {ent + 's'!r}", "", "",
             f"class {cls}Invalid(ValueError):", "    def __init__(self, errors: list[str]):",
             "        super().__init__('; '.join(errors))", "        self.errors = errors", "", "",
             "@dataclass", f"class {cls}:", "    id: str"]
    for n, k, e in fields:
        if k == "bool":
            lines.append(f"    {n}: bool = {e}")
    lines = [l for l in lines]
    # non-default fields must precede defaults
    body = [f"    {n}: {field_type(k)}" for n, k, e in fields if k != "bool"]
    idx = lines.index("    id: str") + 1
    lines[idx:idx] = body
    lines += ["", "    def validate(self) -> None:", "        errors: list[str] = []", "        if not self.id:", "            errors.append('id is required')"]
    for n, k, e in fields:
        lines += ["        " + s for s in validation(n, k, e)]
    lines += ["        if errors:", f"            raise {cls}Invalid(errors)", "",
              "    def to_dict(self) -> dict[str, Any]:", "        return {", "            'id': self.id,"]
    lines += [f"            {n!r}: {dump_expr(n, k)}," for n, k, _ in fields]
    lines += ["        }", "", "    @classmethod", f"    def from_dict(cls, d: dict[str, Any]) -> '{cls}':",
              "        obj = cls(", "            id=str(d['id']),"]
    for n, k, e in fields:
        if k == "bool":
            lines.append(f"            {n}=bool(d.get({n!r}, {e})),")
        else:
            lines.append(f"            {n}={parse_expr(n, k)},")
    lines += ["        )", "        obj.validate()", "        return obj", "", ""]
    lines += [f"class {cls}Repository:", f"    def __init__(self, store: Store):", "        self.coll: Collection = store.collection(COLLECTION)", "",
              f"    def add(self, obj: {cls}) -> {cls}:", "        obj.validate()", "        self.coll.put(obj.to_dict())", "        return obj", "",
              f"    def get(self, obj_id: str) -> {cls}:", f"        return {cls}.from_dict(self.coll.get(obj_id))", "",
              "    def remove(self, obj_id: str) -> None:", "        self.coll.delete(obj_id)", "",
              f"    def all(self) -> list[{cls}]:", f"        return [{cls}.from_dict(d) for d in self.coll.all()]", "",
              f"    def filter(self, **criteria: Any) -> list[{cls}]:",
              "        out = []", "        for obj in self.all():",
              "            if all(getattr(obj, k) == v for k, v in criteria.items()):", "                out.append(obj)", "        return out", ""]
    if sort_keys:
        lines += [f"    def sorted_by(self, key: str = {sort_keys[0]!r}, reverse: bool = False) -> list[{cls}]:",
                  f"        if key not in {tuple(sort_keys + ['id'])!r}:", "            raise ValueError(f'cannot sort by {key}')",
                  "        return sorted(self.all(), key=lambda o: (getattr(o, key), o.id), reverse=reverse)", ""]
    lines += [f"    def page(self, number: int, size: int = 20) -> list[{cls}]:", "        if number < 1 or size < 1:",
              "            raise ValueError('page number and size start at 1')", "        items = sorted(self.all(), key=lambda o: o.id)",
              "        return items[(number - 1) * size : number * size]", ""]
    for n in bool_fields:
        lines += [f"    def where_{n}(self, value: bool = True) -> list[{cls}]:", f"        return [o for o in self.all() if o.{n} is value]", ""]
    for n in date_fields:
        lines += [f"    def {n}_between(self, start: date, end: date) -> list[{cls}]:", f"        return [o for o in self.all() if start <= o.{n} <= end]", ""]
    for n, other in ref_fields:
        lines += [f"    def for_{n[:-3]}(self, {n}: str) -> list[{cls}]:", f"        return [o for o in self.all() if o.{n} == {n}]", ""]
    lines += ["", f"def bulk_load(repo: {cls}Repository, rows: Iterable[dict[str, Any]]) -> tuple[int, list[str]]:",
              "    loaded, errors = 0, []", "    for row in rows:", "        try:", f"            repo.add({cls}.from_dict(row))",
              "            loaded += 1", f"        except ({cls}Invalid, KeyError, ValueError) as exc:", "            errors.append(f\"{row.get('id', '?')}: {exc}\")",
              "    return loaded, errors", ""]
    for n in dec_fields:
        lines += ["", f"def sum_{n}(items: Iterable[{cls}]) -> Decimal:", f"    return sum((o.{n} for o in items), Decimal('0'))", ""]
    return "\n".join(lines).rstrip() + "\n"


def gen_test(pkg: str, ent: str, fields) -> str:
    cls = camel(ent)
    def kwargs(i: int) -> str:
        return ", ".join([f"id='{ent}-{i}'"] + [f"{n}={sample(k, e, i)}" for n, k, e in fields])
    return textwrap.dedent(f"""\
        from datetime import date
        from decimal import Decimal

        import pytest

        from {pkg}.entities.{ent} import {cls}, {cls}Invalid, {cls}Repository, bulk_load
        from {pkg}.storage import Store


        def make(i):
            return {cls}({kwargs(1).replace("1", "{i}") if False else "**kw(i)"})


        def kw(i):
            return dict({kwargs(0)}) if i == 0 else dict({kwargs(1)}) if i == 1 else dict({kwargs(2)})


        def test_roundtrip(tmp_path):
            repo = {cls}Repository(Store(tmp_path))
            obj = make(1)
            repo.add(obj)
            assert repo.get(obj.id) == obj
            assert {cls}.from_dict(obj.to_dict()) == obj


        def test_persists_across_store_instances(tmp_path):
            {cls}Repository(Store(tmp_path)).add(make(2))
            assert {cls}Repository(Store(tmp_path)).get('{ent}-2') == make(2)


        def test_remove(tmp_path):
            repo = {cls}Repository(Store(tmp_path))
            repo.add(make(1))
            repo.remove('{ent}-1')
            assert repo.all() == []


        def test_page(tmp_path):
            repo = {cls}Repository(Store(tmp_path))
            for i in (0, 1, 2):
                repo.add(make(i))
            assert [o.id for o in repo.page(1, 2)] == ['{ent}-0', '{ent}-1']
            assert [o.id for o in repo.page(2, 2)] == ['{ent}-2']
            with pytest.raises(ValueError):
                repo.page(0)


        def test_bulk_load_reports_bad_rows(tmp_path):
            repo = {cls}Repository(Store(tmp_path))
            good = make(1).to_dict()
            bad = dict(good, id='')
            loaded, errors = bulk_load(repo, [good, bad, {{'id': 'x'}}])
            assert loaded == 1
            assert len(errors) == 2


        def test_validate_rejects_empty_id():
            obj = make(1)
            obj.id = ''
            with pytest.raises({cls}Invalid):
                obj.validate()
        """)


def main() -> None:
    root, pkg, domain = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
    ents = DOMAINS[domain]
    edir = root / pkg / "entities"
    edir.mkdir(parents=True, exist_ok=True)
    (edir / "__init__.py").write_text(f'"""Record types. One module per entity."""\n\nNAMES = {sorted(ents)!r}\n', encoding="utf8")
    tdir = root / "tests" / "entities"
    tdir.mkdir(parents=True, exist_ok=True)
    for ent, fields in ents.items():
        (edir / f"{ent}.py").write_text(gen_module(pkg, ent, fields), encoding="utf8")
        (tdir / f"test_{ent}.py").write_text(gen_test(pkg, ent, fields), encoding="utf8")


if __name__ == "__main__":
    main()
