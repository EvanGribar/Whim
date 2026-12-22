# TODO before the June release

- [ ] **Volume discount.** `quote()` applies a discount to the base price by number of parcels in the shipment, from the new setting `rating.volume_tiers` (default `[[5, 5.0], [20, 10.0]]`: 5 or more parcels → 5 % off, 20 or more → 10 % off; the highest tier reached applies). The discounted base is rounded to cents, and the minimum charge still applies after the discount. The fuel surcharge is computed on the discounted base.
- [ ] **CSV manifests.** `python -m shipyard manifest CHI 2024-05-01 --format csv` prints a header line `shipment,parcels,weight_kg,destination` then one row per manifest line (weight with two decimals). `--format text` (the default) keeps today's output.
- [ ] **Store paths.** `Store` must refuse (ValueError) any `kind` or record `id` that is empty, contains `/` or `\`, contains `..`, or starts with `.`, in save, load and delete.
- [ ] **Docs.** Document `rating.volume_tiers` in docs/settings.md and `--format` in README.md.
