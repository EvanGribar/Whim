# Shipyard

Rating, routing and manifests for our regional parcel network.

```
python -m shipyard quote --postcode 10001 --weight 2.3kg --dims 40x30x20
python -m shipyard route NYC LAX --ship-on 2024-05-03
python -m shipyard manifest CHI 2024-05-01
```

Settings are read from `shipyard.toml` and can be overridden with
`SHIPYARD__<SECTION>__<KEY>` environment variables (see `docs/settings.md`).
Run the tests with `python -m pytest -q`.
