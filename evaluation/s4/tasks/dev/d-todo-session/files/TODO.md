# TODO (release 1.5)

- [ ] **Late fees.** Add `late_fee(invoice, today, percent)` to `ledgerly/invoices.py`. It returns a `Money` in the invoice currency: `gross × percent / 100` for every *full* 30-day period the invoice is past its due date (0 periods → zero). Only issued invoices accrue fees; anything else returns zero. Round like the rest of `Money`.
- [ ] **Overdue command.** Add `python -m ledgerly overdue [--today YYYY-MM-DD]`. It prints one line per overdue invoice, `<invoice id> <days late>`, most days late first (ties by invoice id), and exits 0. Print `no overdue invoices` when there are none.
- [ ] **Safe collection names.** `Store.collection(name)` must raise `ValueError` for names that are empty, contain `/`, `\` or `..`, or start with `.` — a collection name ends up in a file path.
- [ ] **Docs.** Document the `overdue` command in README.md.
