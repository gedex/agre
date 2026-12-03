# agre

Monitor, approve and answer coding-agent sessions (Claude Code, Codex) from any of your devices. One host runs the agents and `agred`. Phones and other computers connect over Tailscale and only watch or respond.

Status: M1, a live session list on localhost. Approvals from other devices arrive in M2. See [docs/plan.md](docs/plan.md) and [docs/m0.md](docs/m0.md).

## Build

Needs Rust with the `wasm32-unknown-unknown` target and [trunk](https://trunkrs.dev).

```sh
(cd ui && trunk build --release)   # the UI is embedded into agred, so build it first
cargo install --path crates/agre
cargo install --path crates/agred
```

## Use

```sh
agre install --tool claude            # user-wide: ~/.claude/settings.json
agre install --tool codex             # user-wide: ~/.codex/hooks.json, then trust with /hooks in Codex
agre install --tool claude --project DIR   # one project only
agre uninstall --tool claude          # removes only agre's entries

agred                                 # http://127.0.0.1:7878
```

The first install keeps a backup of the original file next to it as `*.agre-backup`. Hooks keep working when `agred` is not running; events then only go to `~/.agre/events.jsonl`.

Licence: 0BSD.
