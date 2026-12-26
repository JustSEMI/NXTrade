# NXTrade

English | [Bahasa Indonesia](README.id.md)

Anti-dupe player-to-player item trading for Pumpkin `0.3.0+`, by **JustSEMI**. Requires **`NXCore`**.

- License: MIT | Target: `wasm32-wasip3`
- Permissions: `nxtrade:command` (allow), `nxtrade:command.send` (allow), `nxtrade:command.accept` (allow), `nxtrade:command.deny` (allow), `nxtrade:command.cancel` (allow), `nxtrade:command.help` (allow), `nxtrade:command.reload` (OP level 2)
- Protection: read-only `9x6` GUI with locked inventory slots (no items placed into shared containers), click/drag/drop/swap cancellation during trades, NBT fingerprint verification before transfer, countdown lock after both players ready, rollback on clear failure, and `trade.log` audit logging.

## Commands

Aliases: `/nxtrade`, `/trade`

- `/nxtrade <player>`: send a trade request
- `/nxtrade accept [player]` / `/nxtrade deny [player]`: accept or decline a request
- `/nxtrade cancel`: cancel an outgoing request or active trade
- `/nxtrade version` (`/nxtrade ver`) / `/nxtrade help`: show version or help
- `/nxtrade reload`: reload `config.toml` (OP or console)

## Config

Generated at `plugins/data/nxtrade/config.toml`. Defaults to `lang = "en"` (set `"id"` for Indonesian). Configure timeouts, countdown seconds, distance/world rules, Creative block, shulker toggle, blacklisted items, and audit logging, then run `/trade reload`.

## Install

```sh
cargo build --release --target wasm32-wasip3
```

Copy `nxtrade.wasm` and `nxcore.wasm` into `<server>/plugins/`, then restart Pumpkin.

## Contributing

Contributions, bug reports, and forks are welcome. Open an issue or pull request if you want to improve or extend this plugin.
