# Ledgerly

Invoicing and bookkeeping toolkit used by the finance team.

```
python -m ledgerly revenue 2024-01-01 2024-03-31 --currency EUR
python -m ledgerly customers --month 2024-02
python -m ledgerly aging --today 2024-04-01
python -m ledgerly import exports/invoices.csv
```

Configuration lives in `ledgerly.ini` (see `docs/config.md`); every key can be
overridden with `LEDGERLY_<SECTION>_<KEY>`.

Run the tests with `python -m pytest -q`.
