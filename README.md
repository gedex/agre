# agre

Monitor, approve and answer coding-agent sessions (Claude Code, Codex) from any of your devices. One host runs the agents and `agred`. Phones and other computers connect over Tailscale and only watch or respond.

Status: M0, a hook that logs events and runs probes. See [docs/plan.md](docs/plan.md) and [docs/m0.md](docs/m0.md).

```sh
cargo install --path crates/agre
agre install --tool claude            # user-wide: ~/.claude/settings.json
agre install --tool codex             # user-wide: ~/.codex/hooks.json, then trust with /hooks
agre install --tool claude --project DIR   # one project only
agre uninstall --tool claude          # removes only agre's entries
```

The first install keeps a backup of the original file next to it as `*.agre-backup`.

Licence: 0BSD.
