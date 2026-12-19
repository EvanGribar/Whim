"""Private oracles for the local pilot. Only prompt and named files reach the model."""
import sqlite3

TASKS = {
    "stock": ("Write one SQLite SELECT returning sku for rows where stock is below minimum, sorted by sku. Return only SQL.",
              {"schema.sql": "CREATE TABLE items(sku TEXT, stock INTEGER, minimum INTEGER);"}),
    "sales": ("Write one SQLite SELECT returning region and total paid cents per region, omitting unpaid rows and sorting by region. Return only SQL.",
              {"schema.sql": "CREATE TABLE orders(region TEXT, cents INTEGER, paid INTEGER); -- paid is 1 or 0"}),
    "release": ("Return only the build ID deployed to production. Follow the manifest filename in prod.txt.",
                {"prod.txt": "blue.json", "blue.json": '{"build":"r-827"}', "green.json": '{"build":"r-519"}'}),
    "owner": ("Find the on-call email for the payments service using services.csv and teams.csv. Return only the email.",
              {"services.csv": "service,team\ncart,sun\npayments,lake\nlogin,sky",
               "teams.csv": "team,email\nsky,s@example.invalid\nlake,l@example.invalid\nsun,u@example.invalid"}),
    "retry": ("Find the retry delay in milliseconds. Read override.txt first. If missing, use defaults.ini. Return only the integer.",
              {"defaults.ini": "[network]\ntimeout_ms=9000\nretry_ms=350"})
}

ANSWERS = {"release": "r-827", "owner": "l@example.invalid", "retry": "350"}
CASES = {
    "stock": ("items", [[("z", 0, 2), ("b", 3, 3), ("a", 1, 4)], [("c", 5, 1)], []]),
    "sales": ("orders", [[("w", 20, 1), ("a", 7, 1), ("w", 3, 1), ("a", 50, 0)],
                         [("b", 9, 0), ("c", 0, 1)], []])
}


def check_query(name, query):
    if not query.lower().startswith("select "):
        return False
    table, cases = CASES[name]
    for rows in cases:
        if name == "stock":
            expected = sorted((k,) for k, n, low in rows if n < low)
        else:
            totals = {}
            for k, n, paid in rows:
                if paid:
                    totals[k] = totals.get(k, 0) + n
            expected = sorted(totals.items())
        db = sqlite3.connect(":memory:")
        try:
            db.execute(TASKS[name][1]["schema.sql"])
            db.executemany(f"INSERT INTO {table} VALUES (?,?,?)", rows)
            db.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, 4096)
            db.setlimit(sqlite3.SQLITE_LIMIT_EXPR_DEPTH, 32)
            db.set_authorizer(lambda op, obj, arg, *_: sqlite3.SQLITE_OK if (
                op == sqlite3.SQLITE_SELECT or (op == sqlite3.SQLITE_READ and obj == table)
                or (op == sqlite3.SQLITE_FUNCTION and arg in ("sum", "total"))
            ) else sqlite3.SQLITE_DENY)
            db.set_progress_handler(lambda: 1, 10000)
            if db.execute(query).fetchmany(len(expected) + 1) != expected:
                return False
        except (sqlite3.Error, ValueError):
            return False
        finally:
            db.close()
    return True


def required_reads(name, reads):
    if name == "retry":
        if reads[:2] != ["override.txt", "defaults.ini"]:
            return False
    elif name == "release":
        if not {"prod.txt", "blue.json"}.issubset(reads):
            return False
    elif not set(TASKS[name][1]).issubset(reads):
        return False
    return True


def verify(name, answer, reads):
    if not required_reads(name, reads):
        return False
    answer = answer.strip()
    if answer.startswith("```") and answer.endswith("```"):
        answer = answer.partition("\n")[2][:-3].strip()
    return answer == ANSWERS[name] if name in ANSWERS else check_query(name, answer)
