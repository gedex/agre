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
- Replies: in away mode, the Stop hook holds the finished turn and returns the reply as the next instruction. There is no tmux, so replies cannot interrupt a running turn.
- UI: a Leptos (WebAssembly) PWA served by `agred`. A Tauri wrapper for a native app or a menu bar app comes later.

## Per-agent support

| | Claude Code | Codex |
|---|---|---|
| Monitor | hooks, status line (cost and context), transcripts | hooks, transcripts |
| Approve | PermissionRequest allow/deny, `updatedPermissions` for always-allow | PermissionRequest allow/deny |
| Questions | AskUserQuestion via `updatedInput.answers` | only through the app-server (`tool/requestUserInput`, experimental) |
| Reply | Stop `block` + `reason` | Stop `block` + `reason` |

## Security (personal use)

- `agred` binds to 127.0.0.1 only. `tailscale serve` provides tailnet-only HTTPS with a trusted certificate.
- Devices pair with a one-time QR code (about 2 minutes, single use) for a 256-bit token. Only a hash is stored. The token is sent as an `HttpOnly; Secure; SameSite=Strict` cookie and can be revoked.
- The Origin header is checked on the WebSocket upgrade and on every POST.
- An approval carries `{request_id, sha256(tool_input)}`: it must match a pending request, the first answer wins, and replays are ignored.
- Agent output is untrusted: render it as text with a strict content security policy. Push payloads carry no commands or code.
- The hook socket has mode 0600, and the daemon checks the peer's user on every connection.

## Milestones

- M0: probe hook behaviour ([m0.md](m0.md)). Headless checks done; interactive and Codex checks are pending.
- M1 (done): `agred` with sqlite, a Unix socket for hooks, and an HTTP API and WebSocket on localhost. The Leptos UI shows the live session list and each session's feed. Host and Origin checks and a strict content security policy are in place. The feed is built from hook payloads and grouped by `prompt_id` into turns. Tool items are matched by `tool_use_id` and move through pending, waiting, done, failed, denied or cancelled. The end of a turn shows "Worked for …", and the reply is rendered as markdown built into elements (raw HTML stays text). Recaps come from Claude Code transcripts (`system`/`away_summary`, an undocumented format, best effort). The feed is replayed from stored events whenever `FEED_VERSION` changes. Full transcript history, and sessions started before agred, are deferred.
- M2: pairing, `tailscale serve`, away mode, remote allow/deny/always-allow.
- M3: AskUserQuestion answers and Stop-hook replies.
- M4: PWA install, Web Push, user-wide install as the default, Codex app-server questions.
