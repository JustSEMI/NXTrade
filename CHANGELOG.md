# Changelog

## 0.1.0 (build 3) - 2026-12-24
- Added nested NBT container and bundle inspection for blacklisted items (fail-closed at max depth).
- Re-validated distance, world, and Creative rules during each countdown tick.
- Changed `/trade accept` to validate pair conditions before consuming the pending request.
- Cleared active sessions and pending requests inside `on_unload`, and marked automated GitHub releases as full releases (`prerelease: false`, `make_latest: "true"`).

## 0.1.0 (build 2) - 2026-12-24
- Made `/nxtrade` the primary command (`["nxtrade", "trade"]`) to follow standard `/pluginname help` command patterns (Pumpkin Market Guideline 4.2.1), keeping `/trade` as a short alias.
- Updated `/nxtrade help` and startup log to display `/nxtrade` commands and list aliases.
- Kept package version at `0.1.0` and tracked this update as `build 2`.

## 0.1.0 (build 1) - 2026-12-23
- Initial release of **`NXTrade`** (`nxtrade.wasm`), part of the **NX** suite by JustSEMI.
- Declared required dependency `dependencies: ["nxcore"]` (`NXCore`).
- Implemented read-only `9x6` Chest GUI with virtual slot reservation, canonical `NbtTree` fingerprinting, single-shot commit transition, pre-checked empty-slot transfer with rollback, and `trade.log` audit logging.
- Added anti-dupe cancellation guards across `InventoryClickEvent`, `InventoryDragEvent`, `InventoryCloseEvent`, `PlayerDropItemEvent`, `PlayerSwapHandsEvent`, `PlayerDeathEvent`, `PlayerKickEvent`, `PlayerLeaveEvent`, `PlayerChangeWorldEvent`, and `PlayerTeleportEvent`.
- Added sectioned `config.toml` (`[general]`, `[rules]`, `[notifications]`) with EN/ID support, distance/world/Creative checks, shulker toggle, and item blacklist.
