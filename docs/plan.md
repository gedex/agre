# Plan

## Shape

The host runs the agents and is the only source of truth. Other devices are clients: they see a live feed and send actions back, and the first valid answer wins.

```
claude / codex --hook--> agre hook --unix socket--> agred (sqlite, transcript tailer, away mode, pairing, web push)
                                                       |  HTTPS + WebSocket via `tailscale serve`
                                           phone PWA · laptop browser · host itself
```

- `agre hook`: one binary for every event, about 3 ms per call. It fails open: on any error or timeout it prints nothing, so the agent's normal terminal prompt appears.
- Away mode: at the desk, hooks report and return immediately. Away, blocking hooks wait for a device. It is switched from any device or automatically after host idle time, so a waiting hook never locks you out of the terminal.
- Replies: not through hooks. A Stop hook's `reason` is hook feedback, and Claude rightly refuses to treat it as the user's approval ("yes, commit it" was declined five times in a row). Parked: a Claude Code channel (`notifications/claude/channel`, research preview, needs `--dangerously-load-development-channels server:agre` per session). Instead, `agre run` owns the agent's terminal and types real keystrokes (M3.5).
- UI: a Leptos (WebAssembly) PWA served by `agred`. A Tauri wrapper for a native app or a menu bar app comes later.

## Per-agent support

| | Claude Code | Codex |
|---|---|---|
| Monitor | hooks, status line (cost and context), transcripts | hooks, transcripts |
| Approve | PermissionRequest allow/deny, `updatedPermissions` for always-allow | PermissionRequest allow/deny |
| Questions | AskUserQuestion via `updatedInput.answers` | only through the app-server (`tool/requestUserInput`, experimental) |
| Prompt, stop | `agre run`: typed into a pty agre owns | `agre run` (stop unverified) |

## Security (personal use)

- `agred` binds to 127.0.0.1 only. `tailscale serve` provides tailnet-only HTTPS with a trusted certificate.
- Devices pair with a one-time QR code (about 2 minutes, single use) for a 256-bit token. Only a hash is stored. The token is sent as an `HttpOnly; Secure; SameSite=Lax` cookie and can be revoked (Lax so the cookie survives the redirect after scanning; every state change also needs a matching Origin). Requests through a proxy (`X-Forwarded-*`, `Tailscale-User-Login`) are never treated as local.
- The Origin header is checked on the WebSocket upgrade and on every POST.
- An answer carries `{ask id, sha256(event, tool_name, tool_input, last message)}`: it must match a pending request and fit its kind, the first answer wins, and later ones get 409.
- Agent output is untrusted: render it as text with a strict content security policy. Push payloads carry no commands or code.
- The hook socket has mode 0600, and the daemon checks the peer's user on every connection.

## Milestones

- M0: probe hook behaviour ([m0.md](m0.md)). Headless checks done; interactive and Codex checks are pending.
- M1 (done): `agred` with sqlite, a Unix socket for hooks, and an HTTP API and WebSocket on localhost. The Leptos UI shows the live session list and each session's feed. Host and Origin checks and a strict content security policy are in place. The feed is built from hook payloads and grouped by `prompt_id` into turns. Tool items are matched by `tool_use_id` and move through pending, waiting, done, failed, denied or cancelled. The end of a turn shows "Worked for …", and the reply is rendered as markdown built into elements (raw HTML stays text). Recaps come from Claude Code transcripts (`system`/`away_summary`, an undocumented format, best effort). The feed is replayed from stored events whenever `FEED_VERSION` changes. Full transcript history, and sessions started before agred, are deferred.
- M2 + M3 (done, built together as "asks"): holdable events (PermissionRequest, Claude's AskUserQuestion via PreToolUse) send `"hold": true` on the socket. agred replies `Done` at once unless Away is on; then `Held`, a pending ask broadcast to every device, and `Done` with the hook output on the first valid answer, after `--hold-secs`, when Away is turned off, or never (the hook's connection closing means the agent stopped waiting). The hook gives up if `Held` does not arrive within 2 s, so an old or missing agred never stalls an agent. Answers are recorded as agre's own events (`AgreAllowed`, `AgreDenied`) so the feed survives rebuilds. Holding Stop for a reply was built and removed: Claude answered a harmless question sent that way but refused to act on "yes, commit it", since hook output is not the user. Verified with Claude: allow, "always allow" (written to `.claude/settings.local.json`, not asked again), deny, release, AskUserQuestion in an interactive session. Unverified: Codex PermissionRequest, what the terminal shows while a request is held.
- M3.5 (done): `agre run <agent>` starts the agent in a pty it owns (setsid, controlling tty, raw mode, size polling) and connects to agred as a runner. The agent gets `AGRE_RUN_ID` and `AGRE_RUN_PID`; `agre hook` adds `agre_run` to the payload only when its nearest non-shell ancestor is that pid (or that pid's direct child, for launchers), so a nested `claude -p` from the Bash tool is not mistaken for the run's session. A run's latest session is `attached` while the runner is connected; the runner reconnects when agred restarts. Prompts (only when idle, no pending ask) are Ctrl-C, a bracketed paste, then Enter: the paste goes in as text even in vim's normal mode, and Ctrl-C clears an interrupted prompt Claude puts back in the input. Stop is one Ctrl-C (only while working, since a second on an empty prompt quits); Esc fails in vim mode. Ctrl-C is `CSI 99;5u` once the agent turns on the kitty keyboard protocol (Claude sends `CSI >5u`). Agents send no Stop hook on interrupt, so agred records `AgreInterrupted`. Verified with Claude in vim mode: prompt, multi-line prompt, refusal while busy, stop, prompt after stop, agred restart, terminal closed. Unverified: Codex. Also fixed: agred dropped hook events whose process exited before it read the peer's credentials.
- Distribution (done): Homebrew tap and a shell installer for macOS, built by dist on a `v*` tag; agred ships as a binary of the `agre` package. `agre service install` runs agred as a launchd agent.
- Menu bar app (done): `agre.app` (crates/agre-app) runs agred, shows session status, notifies when a session needs you or finishes, and has Settings for launch at login and notifications. Built and attached to each release by `.github/workflows/app.yml`; signed ad hoc, not notarized.
- M4: PWA install and Web Push, so a held request reaches you without agre open; then Codex app-server questions.
