# agre

Monitor, approve and answer coding-agent sessions (Claude Code, Codex) from any of your devices. One host runs the agents and `agred` (agre's daemon). Phones and other computers connect over Tailscale and only watch or respond.

<p>
  <img src="docs/img/desktop.png" alt="agre on a computer: the session list, with todo-api's Bash command waiting for permission and Allow, Always allow and Deny buttons" width="640">
  <img src="docs/img/phone.png" alt="The same permission request answered from a phone" width="200">
</p>

Status: watch sessions, answer permission requests and questions from a paired phone, and send prompts or stop a turn in sessions started with `agre run`. See [docs/plan.md](docs/plan.md).

## Install

macOS (Apple Silicon or Intel):

```sh
brew install gedex/tap/agre
```

Without Homebrew: `curl --proto '=https' --tlsv1.2 -LsSf https://github.com/gedex/agre/releases/latest/download/agre-installer.sh | sh`. Both install `agre` and `agred`.

### Menu bar app (optional)

`agre.app` sits in the menu bar, starts agred for you, opens your sessions in their own window (the same UI as in the browser, without the browser), and holds Away and Devices in its menu. Its icon is a speech bubble: crossed out while agred is stopped, empty when quiet, with dots while agents work, and filled with "!" and a count when sessions wait for you. It notifies you when a session needs you or finishes. Its Settings turn on launch at login and notifications. It carries its own `agred` and `agre`.

<p>
  <img src="docs/img/menubar.png" alt="agre's menu bar menu: agred is running, 1 needs you, 1 working, View sessions, Away checked, and the Devices submenu with a paired iPhone and Pair a device" width="375">
</p>

Download `agre-app.zip` from the [latest release](https://github.com/gedex/agre/releases/latest), unzip it and move `agre.app` to Applications. The app is not notarized yet, so macOS blocks the first open: right-click it and choose Open, or run `xattr -d com.apple.quarantine /Applications/agre.app` once.

## Build from source

Needs Rust with the `wasm32-unknown-unknown` target and [trunk](https://trunkrs.dev).

```sh
(cd ui && trunk build --release)   # the UI is embedded into agred, so build it first
cargo install --path crates/agre   # installs agre and agred
```

## Release

Bump `version` in `Cargo.toml`, commit, then tag and push: `git tag v0.1.1 && git push --tags`. GitHub Actions ([dist](https://opensource.axo.dev/cargo-dist/)) builds both Macs, publishes a GitHub Release and updates the formula in `gedex/homebrew-tap` (needs the `HOMEBREW_TAP_TOKEN` secret). After changing `dist-workspace.toml`, run `dist generate`.

## Use

```sh
agre install --tool claude            # user-wide: ~/.claude/settings.json
agre install --tool codex             # user-wide: ~/.codex/hooks.json, then trust with /hooks in Codex
agre install --tool claude --project DIR   # one project only
agre uninstall --tool claude          # removes only agre's entries

agre service install                  # run agred in the background, now and at every login (macOS)
agre service status                   # or: agre service uninstall
agred                                 # or run it in a terminal yourself: http://127.0.0.1:7878
```

`agre service install` registers a launchd agent (`~/Library/LaunchAgents/io.github.gedex.agred.plist`) that restarts agred if it stops and logs to `~/.agre/agred.log`. It records your current `PATH` so agred can find `tailscale`; run it again after moving things around.

The first install keeps a backup of the original file next to it as `*.agre-backup`. Hooks keep working when `agred` is not running; events then only go to `~/.agre/events.jsonl`.

### Answering from your phone

1. Once: `tailscale serve --bg 7878`. This serves agred at `https://<this-computer>.<tailnet>.ts.net`, reachable only on your tailnet. If something else on this computer already listens on port 443 (a local Docker proxy, for example), your phone reaches that instead and warns that the connection is not private: use `tailscale serve --bg --https=8443 7878` and the `:8443` address. agred picks up the port from Tailscale.

2. In agre on this computer, choose **Devices**, then **Pair a device** (in the menu bar app: **Devices > Pair a device…**), and scan the QR code with the phone. The code works once and expires after 2 minutes.
3. Turn on **Away** when you leave (in the menu bar app it's in the menu). Permission requests and Claude Code's questions then wait in agre (up to `--hold-secs`, 540 by default) and show under **Needs you** on every device. Turning Away off hands anything still waiting back to the terminal. Finished turns are not held: a reply sent through a hook reaches Claude as hook output, not from you, so it cannot approve anything.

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
