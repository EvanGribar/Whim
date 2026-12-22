# Settings

All settings live in `shipyard.toml`. Defaults are in `shipyard/config.py`.

- `rating.dim_divisor`: cm³ per kg of dimensional weight (5000).
- `rating.fuel_surcharge_percent`: percent of the base price.
- `rating.residential_surcharge`, `rating.remote_surcharge`: flat amounts.
- `rating.waive_residential_for_tiers`: customer tiers that never pay the residential surcharge.
- `rating.min_charge`: minimum base price per shipment.
- `network.max_hops`: most lanes a route may use.
- `manifest.include_cancelled`: list cancelled shipments on manifests.
