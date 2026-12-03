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

### Answering from your phone

1. Once: `tailscale serve --bg 7878`. This serves agred at `https://<this-computer>.<tailnet>.ts.net`, reachable only on your tailnet. If something else on this computer already listens on port 443 (a local Docker proxy, for example), your phone reaches that instead and warns that the connection is not private: use `tailscale serve --bg --https=8443 7878` and the `:8443` address. agred picks up the port from Tailscale.

2. In agre on this computer, choose **Devices**, then **Pair a device**, and scan the QR code with the phone. The code works once and expires after 2 minutes.
3. Turn on **Away** when you leave. Permission requests and Claude Code's questions then wait in agre (up to `--hold-secs`, 540 by default) and show under **Needs you** on every device. Turning Away off hands anything still waiting back to the terminal. Finished turns are not held: a reply sent through a hook reaches Claude as hook output, not from you, so it cannot approve anything.

With Away off, agre only watches: the agents behave exactly as without it. Only this computer can pair or revoke devices.

On an iPhone with iCloud Private Relay, Safari warns "This Connection Is Not Private" because the relay cannot reach a tailnet address. Tap **Show IP Address**: the address is only revealed to your own computer over Tailscale. Pair in a normal tab, not a Private one, or the pairing is lost when the tab closes.

### Sending prompts and stopping a turn

Start the agent through agre to type into it from any device:

```sh
agre run claude            # or: agre run codex, agre run claude --resume
alias claude='agre run claude'   # optional, in your shell profile
```

`agre run` runs the agent in a terminal it owns and passes everything through, so the session looks and works as usual. Such sessions carry an **agre run** badge, and their page gets a prompt box and, while the agent works, a **Stop** button. A prompt is accepted only when the agent is idle; it replaces anything typed but not sent in the terminal. Stop is a single Ctrl-C, which ends the turn (Esc would only leave vim mode). Sessions started without `agre run`, and desktop apps, can still be watched and answered, but not typed into.

Licence: 0BSD.
