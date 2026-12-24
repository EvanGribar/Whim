# Changelog

## 0.2.0 (2026-12-24)


### Features

* one-click Windows installer download ([#45](https://github.com/EvanGribar/Whim/issues/45)) ([b734cbc](https://github.com/EvanGribar/Whim/commit/b734cbc11c7d08b636bd689958f4229b4699689c))
* **rust:** add agent coordinator with interruption and session recovery ([f4e752c](https://github.com/EvanGribar/Whim/commit/f4e752c3686b5e0eae0750d62d45eb289d79d3ad))
* **rust:** add CLI, interactive chat, config and provider presets ([f1ee412](https://github.com/EvanGribar/Whim/commit/f1ee41290dae71a1d64c06a34b32cc9b05cfafd7))
* **rust:** add loop guard, event log and OpenAI-compatible provider ([d0d2559](https://github.com/EvanGribar/Whim/commit/d0d2559a9fd5ee0f8e90b1487dbe0b718f7f9802))
* **rust:** add tool plane with bounded, fidelity-preserving file tools ([af155b9](https://github.com/EvanGribar/Whim/commit/af155b9b233a6a9d332e33aaa084f5dc3ea89a3c))
* **rust:** add workspace containment, file I/O, traversal and process foundations ([91f9415](https://github.com/EvanGribar/Whim/commit/91f941585247f39e7341f7483b52f7e24360d46a))
* **whim:** build compact local-first v0.1.0 coding agent runtime ([5d54291](https://github.com/EvanGribar/Whim/commit/5d54291ec0bbe64ff923a28469709a2188685a47))
* **whim:** build compact local-first v0.1.0 coding agent runtime ([497e7ca](https://github.com/EvanGribar/Whim/commit/497e7ca89f67466f0ea57b6d8dc557337a754881))


### Bug Fixes

* **context:** restrict forced compaction protection to active trailing step and make compacted observations lossless ([ab1c2f5](https://github.com/EvanGribar/Whim/commit/ab1c2f58e88ea49b916cbf304f0cf2e5ee8a0e2e))
* **context:** restrict forced compaction protection to active trailing step and make compacted observations lossless ([f7a4b56](https://github.com/EvanGribar/Whim/commit/f7a4b564f53ff540ae81b36b25171085d600b4cc))
* **process:** deterministic subprocess cleanup with no detached threads ([c75d9ea](https://github.com/EvanGribar/Whim/commit/c75d9ea13fd64b8fc823a7ae9d8061cf026491f3))
* **security:** bind preset keys to their origin, refuse keys over remote HTTP, redact Debug, bound streams, responsive cancel ([a840a53](https://github.com/EvanGribar/Whim/commit/a840a539599b3707cf78aff8fe4e6af5b677879b))
* **workspace:** use native file identity on Windows and refuse reparse points at open ([a69bcfd](https://github.com/EvanGribar/Whim/commit/a69bcfdaccfc1e16ed294cc1b49af12c6962b8f0))


### Continuous Integration

* automate releases with Release Please ([#43](https://github.com/EvanGribar/Whim/issues/43)) ([79d20e4](https://github.com/EvanGribar/Whim/commit/79d20e4baf09b4c328d04da620624cfc087fa8d8))
