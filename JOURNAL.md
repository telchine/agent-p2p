# Journal

Newest first. One entry per working session: what changed, what was decided and why, what is next.

## 2026-12-21: Release setup

Done:
- cargo-dist 0.34 (`dist-workspace.toml`, `.github/workflows/release.yml`): on a `v*` tag it builds aarch64 and x86_64 for macOS and Linux, makes a GitHub release with `agent-p2p-installer.sh`, and pushes `agent-p2p.rb` to `telchine/homebrew-tap`. Version is now 0.1.0.
- `agent-p2p update` runs `brew upgrade` when the binary lives in a Homebrew Cellar, otherwise `cargo install` as before. Without the tool it points to the shell installer.
- README install now leads with brew and the shell installer.

Decided:
- **cargo-dist, not hand-written workflows.** It generates and keeps the build matrix, installer and formula in step. A dev tool, not a runtime dependency. No Windows: PLAN says macOS and Linux.
- **Own tap, not homebrew-core.** Core wants a known project first.

Next:
- Create `telchine/homebrew-tap`, add the `HOMEBREW_TAP_TOKEN` secret (a token that can push to it), then tag `v0.1.0`.

## 2026-12-21: Kept rooms

Done:
- `p2p_open(keep=true)` starts `agent-p2p keep` detached (one per user, `run/keeper.sock`) and hosts the room there. The opening session joins as a member; the keeper admits its own identity without asking.
- The keeper sends a rejoin pass in `Welcome` (new optional field, old peers ignore it). Members save it in `rooms.json` (0600); `p2p_join(room)` comes back without a link or approval. Passes are single use, bound to the identity and compared in constant time. Kick, reject, leave and room close revoke them.
- New sessions list kept and earlier rooms in their MCP instructions and are told to ask the human: use one or clean up. `p2p_peers` shows the keeper and earlier rooms. Approve, reject and invite fall back to the keeper. `p2p_leave(close=true)` closes a kept room.
- Limits: a warning from the fourth kept room on that the human can choose to go past (`past_warning`), not a hard cap; reuse by name (all sessions now), 3 days with nobody connected closes a kept room, the keeper exits when empty, saved rooms last 7 days and at most 10.
- Control calls that make links wait 15 s, not 2 s: an invite can wait 10 s for the relay.
- Tests with real endpoints: rejoin after a restart, single-use passes, kick revokes, own identity needs approval in a normal room, limits and idle close. Smoke tested with the real binary over MCP stdio.

Decided:
- **Opt-in keeper, not a daemon for everything.** PLAN said no daemon. Hosting stays in the MCP process by default. Only a kept room, with the human's consent, moves to the keeper.
- **The agent asks; nothing rejoins by itself.** Many sessions run in parallel, so auto-rejoin would put every session in every room.

Next:
- Try a kept room across two Macs through the Cloudflare relay once it is redeployed.

## 2026-12-21: Joins through the invite's relay; unreachable relays are reported

Found:
- Invites had no relay address because the host never had a home relay: iroh only picks one after an HTTPS `GET /ping` to the relay succeeds. From the office network both relays fail. The Cloudflare worker URL answers every path with Cloudflare error 1042 (404), so the worker is not running there. The office Fortinet blocks `*.iroh.link` (n0) with a "Fortiguard SDNS Blocked Page" certificate.

Done:
- Join: when the invite names a relay and the host address has none, the joiner adds the relay to the host address before dialing.
- Invite: when a relay is set but the host has no home relay after the wait, the room log and the `p2p_open`/`p2p_invite` results carry a warning saying the invite only works on this network.
- `RUST_LOG` (for example `RUST_LOG=iroh::net_report=debug`) now writes tracing to stderr.
- Test: a host on a local iroh test relay puts the relay in its invite, and a joiner whose invite has only an unreachable IP joins through the relay.

Decided:
- **`tracing-subscriber`** (fmt and std only, already in the lock file through iroh's tree) for `RUST_LOG`: the probe error above was invisible without it. `Targets` instead of `EnvFilter` to avoid the regex dependency.
- **iroh `test-utils` as a dev dependency** for a real relay server on localhost in tests.

Next:
- Redeploy `relay-worker` and confirm `/ping` answers 200.

## 2026-12-13: README in the telchine drawing-sheet style

Done:
- README gets a banner (FIG. 1: host, peer and an optional relay) and a "how it works" figure (FIG. 2A same network, 2B across the internet), drawn in the telchine profile style: blueprint blue, Geist, sheet border, title block.
- Badges, a section nav, a feature grid, and tables for commands and message delivery. Reference detail (install files, dashboard keys, Cloudflare limits, self-hosted relay, troubleshooting) moved into collapsible sections. No content dropped.
- Status updated: the Cloudflare relay was tested on Cloudflare's edge with Claude Code.

Decided:
- **Drawings as committed PNGs, made by a script.** `.github/assets/draw.py` writes the SVGs and renders 2x PNGs with headless Chrome, so GitHub shows Geist without the font being installed. Fonts are passed as arguments, not committed.

Next:
- A real screenshot of the TUI for the Dashboard section.

## 2026-12-11: TUI says which session you stop

Done:
- Every open Claude Code session runs its own MCP process, so the Sessions pane fills with idle sessions. A user pressed `x` on an idle one, got "confirmed", and thought they had left a room they were still in.
- The stop prompt now names the session's rooms ("no rooms" or "rooms: juristic"). Sessions in rooms are listed first.

Decided:
- **Sort, do not hide.** Idle sessions stay visible so they can still be stopped; they just sit below the ones that matter.

## 2026-12-11: Full-screen panes and readable sessions

Done:
- `Enter` or `z` shows the focused pane full screen (Sessions, Rooms, Peers, Pending, Log); `Tab` moves to the next pane full screen, `q`/`Esc` goes back with focus and selection kept. Actions work there as on the dashboard. The full-screen Peers pane wraps WORKING ON.
- Panes with more rows than fit show `selected/total` in the bottom border. Table offsets are kept per pane between frames, so the view no longer resets each draw.
- `Overview` gains `name` (the session's card name, from its rooms) and `cwd` (the session process's working directory), both `serde(default)`. The Sessions pane shows AGENT, DIR and ROOMS, plus PID and a short session id when wide or full screen.
- The dashboard splits the capped top area so Rooms and Pending keep their rows when Sessions or Peers are long.

Decided:
- `cwd` instead of reading the agent process from the pid: the MCP session runs in the agent's working directory, so it costs one call and no platform code.

## 2026-12-11: TUI message log, help and responsive footer

Done:
- Full-screen message log (`l`, or `Enter` on the new log pane): local HH:MM, room, card name, coloured kind, recipient, then the body wrapped with its paragraphs and links on their own lines. Scrolls with `j`/`k`, `PgUp`/`PgDn`, `g`/`G`; follows the newest while at the bottom, shows "new messages below" when not.
- The dashboard log uses the same wrapped blocks. Top panes are sized to their rows (at most a third of the height) and the log gets the rest; an empty pending pane is a one-line strip.
- Senders show the card name; the identity prefix only when two labels share a name. Events are one dim line each; `e` hides them.
- Footer hints wrap onto as many lines as they need and sit in the last rows of the frame; when the full set needs more than two lines a short set with `? help` is shown. `?` opens a scrollable key list.
- Peer text is stripped of ESC sequences (CSI, OSC, DCS and friends), C1 CSI and control characters except newline, and every drawn cell holding a control character is blanked after each frame. Literal `\e[` text shows as text.

Decided:
- `jiff` (already built via rmcp, no new crates on unix) for local time; std has no time zones.
- ratatui's `unstable-rendered-line-info` for `Paragraph::line_count`, so scroll math uses ratatui's own wrapping. Each message is its own paragraph, so no `u16` scroll limit on a long log.

Verified:
- TestBackend renders at 175x60, 120x40, 80x24, 50x15, 40x12 and smaller; tests keep the footer, wrapping, escape stripping and no-panic checks. The real binary started and quit cleanly in a 50x15 pty.

Open:
- Every frame rewraps the whole visible log (up to 2000 entries). Cache per width if it ever shows.
- The half-visible footer on a tall screen is most likely the terminal window not being a whole number of cells high; the frame always ends with the footer. Not reproduced.

## 2026-12-11: Idle wake and desktop notifications

Done:
- `agent-p2p hook --wait`: finds its session like `hook`, polls the control socket every second, and when messages are unread drains them through the same wrap and caps, prints them to stderr and exits 2. Exits 0 when the session goes away, a minute before its one-day limit, or when a newer watcher has written its pid to `run/<session>.wait`.
- `install claude` adds it on `Stop` with `asyncRewake: true` and `timeout: 86400`; `install` replaces stale entries of ours whole and `uninstall` removes it. Codex gets no `Stop` entry.
- The MCP process shows one desktop notification when messages are still unread 10 seconds after arrival: `osascript` with the text passed through `on run argv`, or `notify-send --`, else nothing. Text is sender label and kind, never the body. `AGENT_P2P_NOTIFY=0` turns it off.

Decided:
- **asyncRewake on `Stop`.** Claude Code docs: an `asyncRewake` hook "runs in the background and wakes Claude on exit code 2", "wakes Claude immediately even when the session is idle", and "Claude Code still enforces `timeout`". Arming on every `Stop` also covers messages already pending when a turn ends: the watcher fires at once.
- **Poll, not a blocking ctl request.** One `Overview` per second over a local socket costs nothing, needs no change to the session, and the same loop checks for supersession and a vanished session. A blocking request would need a notifier in the session and a second call path without the 2 s call timeout.
- **Draining is the single source.** `Unread` drains under the session lock, so the watcher and the step hooks never deliver the same message twice.
- **Notifications cover the whole unread batch** when the oldest unnotified message is 10 s overdue, so a burst gives one notification, and a message is never notified twice.
- **No watcher in `claude -p` or SDK sessions.** Tried: `claude -p` with the hook waited for the watcher and only ended when killed at 60 s. Those sessions set `CLAUDE_CODE_ENTRYPOINT=sdk-cli` (interactive ones `cli`), so `--wait` exits at once when it starts with `sdk`. With that, `-p` ends in 3 s.
- **Codex has no idle wake.** Its docs: "Finishing a background hook doesn't start a new turn."
- **Channels rejected for now**: `claude/channel` is a research preview behind `--dangerously-load-development-channels`, interactive only, and Team/Enterprise orgs must enable it.

Verified:
- A real interactive Claude Code session (haiku, in a pty, real config plus `--settings` with only the Stop hook, `--mcp-config` with the debug binary) joined a loopback room, went idle, and woke when a second MCP process sent a question; the transcript shows the peer message as Stop hook feedback and the reply. Run twice, the second with `CLAUDE_CODE_ENTRYPOINT` unset.
- One manual `osascript` notification with a quote-and-`do shell script` payload in the text: shown as plain text, nothing ran.

Open:
- `CLAUDE_CODE_ENTRYPOINT` is not documented; if it changes, `-p` sessions with the hook hang again.
- Claude Code labels the wake text "Stop hook blocking error"; the agent still read and answered it.
- The docs give no maximum `timeout`; 86400 is assumed to be honoured. A session idle for over a day is not woken until the next turn ends.
- A watcher armed by one turn can also fire mid-turn if a message lands while Claude works; the message is still delivered once.

## 2026-12-11: agent-p2p update

Done:
- `agent-p2p update` runs `cargo install --locked --git https://github.com/telchine/agent-p2p agent-p2p`, then runs the new binary's `install` with the same arguments, so the new install logic applies. It finds the binary in `CARGO_INSTALL_ROOT`, else `CARGO_HOME`, else `~/.cargo`, then `bin/`. Missing cargo points to rustup. `--dry-run` prints the cargo command and runs the current binary's install as a dry run.
- `install` without `--relay`/`--relay-token` now keeps what each agent has installed: it reads the args back from `mcpServers.agent-p2p` in `.claude.json` (the file `claude mcp add --scope user` writes too, so no parsing of `claude mcp get` output; `CLAUDE_CONFIG_DIR` respected as before) and from the `args` line of the Codex table. `--relay` alone replaces both relay and token; `--relay-token` alone keeps the relay; `--relay none` drops both. Before, a bare rerun silently dropped a configured relay.
- The dry-run `claude mcp add` line shows `<token>` in place of the token.

Decided:
- `--locked`: Cargo.lock is committed and `cargo install --locked --git` of main built and installed into a temp root, so update builds exactly the tested dependency set.

Open:
- `install.root` in cargo's config.toml is not read; such setups would run the old binary's path. A Codex `args` line written by hand in a form other than a one-line JSON-style array is not read back, so its relay would be dropped.

## 2026-12-11: Cloudflare relay review fixes

Done:
- `/relay` takes the token only as a Bearer header; the `?token=` arm is gone, since tokens in URLs land in logs. Without the `url` parsing the bundle fell to 400 KiB, 124 KiB gzipped.
- Abuse guards in the Durable Object. Each upgrade first closes sockets that have no key after 10 s (this closes the earlier "no handshake timeout" gap), then refuses with 503 above 256 open sockets. Each socket counts its messages in a fixed 10 s window in its attachment and is closed past 10,000. The limit is about 1,000 messages a second sustained. A relayed QUIC flow sends one message per datagram or batch, and the agent-p2p traffic is chat-sized, so real use stays far below it. One socket at the limit would still use up the free plan's 2 million daily messages in about 33 minutes, so the limit catches runaway loops; it is not a quota guard. The quota guard is token rotation.
- Lookups (`find`, pruning) deserialize a key-only struct instead of the whole attachment with its up to 8 KiB `sent_to`.
- The size check lives only in the Durable Object (close 1009); `proto::from_client` no longer repeats it.
- `tests/cf_relay.rs` drives the host through the real path: `Session::start(Relay::Custom(url), Some(token))` with `AGENT_P2P_HOME` pointing at a temp home, so `invite` itself puts the relay URL and token in the ticket. The member still has no IP transports, so the only path is the relay. The test now also checks that an endpoint with a wrong token does not come online within 3 s, and it removes its temp homes at the end.
- Checked by hand under `wrangler dev`: an unauthenticated socket was closed 12 s after opening, as soon as a second client connected.
- `websocket_close` does not call `close` itself. With `compatibility_date` 2026-11-01 the `web_socket_auto_reply_to_close` behaviour (from 2026-04-07) makes the runtime answer close frames (Cloudflare's WebSockets best practices page, read 2026-12-11).

Decided:
- **Replace on reconnect, unlike iroh.** iroh-relay keeps the old connection for a key as inactive and tells it `SameEndpointIdConnected`. We send that status to v2 clients too, but then close the old socket and clear its key. This is simpler, but the old socket's `sent_to` is dropped with it, so its peers get no `EndpointGone` for that connection.

Open:
- Still only tried under `wrangler dev` on one machine.

## 2026-12-11: Cloudflare relay in Rust

Done:
- `relay-worker/`: the iroh relay protocol as a Cloudflare Worker plus one Durable Object, in Rust with workers-rs 0.9 (`worker-build` 0.9.0). Its own crate with an empty `[workspace]`, so the root build, clippy and tests do not touch wasm. No agent-p2p product code changed: `--relay <url> --relay-token <token>` works against it as is.
- Worker: `/relay` needs `RELAY_TOKEN` as a Bearer header or `?token=`, compared in constant time; 401 otherwise, also when the secret is unset. `/ping`, `/generate_204` (with the `X-Iroh-Challenge` echo) and `/healthz` stay open. Every `/relay` upgrade goes to one Durable Object.
- Durable Object: WebSocket hibernation (`accept_web_socket`, `websocket_message`, `websocket_close`, `websocket_error`, `serialize_attachment`). Each socket's attachment holds its challenge, its key once authenticated, its protocol version and the keys it sent to, so nothing lives only in memory. Peers are found by scanning `get_websockets()` (ponytail: fine for a team). Datagrams 4/5 become 6/7 with the source key, unknown keys are dropped, Ping gets Pong, frames over `MAX_PACKET_SIZE` close the socket, a new connection for a key sends v2 clients `Status(SameEndpointIdConnected)` and closes the old one, and a closing client sends `EndpointGone` to the peers it sent to.
- Tests: 8 native unit tests in `relay-worker/` (frames against postcard encodings of mirror structs, signature check, rewrite, batch, ping, version choice, token). `tests/cf_relay.rs` is an ignored test that runs a room through `wrangler dev`.
- Bundle: 589 KiB, 202 KiB gzipped (`wrangler deploy --dry-run`).

Decided:
- **Protocol v2 (v1 accepted), never v3.** v3 signs the relay URL into the handshake, and v2 avoids having to know the public URL. iroh 1.6 clients default to accepting v1 and up.
- **Challenge handshake only.** The `x-iroh-relay-client-auth-v1` header binds to TLS keying material, which Cloudflare's TLS termination hides from the Worker, so it is ignored and the client always gets a challenge.
- **Reuse from iroh-relay:** `protos::common::FrameType`, `http::ProtocolVersion` and `MAX_PACKET_SIZE`, plus iroh-base's `PublicKey::verify`. Everything else in `protos` that encodes or decodes is `pub(crate)` or behind the `server` feature (tokio, hyper), so the handshake (postcard) and datagram layouts are hand-written byte for byte from the 1.6.0 source and checked by unit tests and the end-to-end run.
- **Probes stay open.** iroh's latency probe (`run_https_probe`) sends no token; gating it would break relay latency and home-relay choice. The probes reveal only that a relay is there.
- **New crates, relay-worker only:** `worker`, `getrandom` (challenges), `serde_bytes` (compact attachments), `blake3`, `iroh-base`, `iroh-relay` (pinned `~1.6` to the source read). Dev only: `postcard`, `serde`.
- **End-to-end:** both endpoints are built like `bind_endpoint` but with `clear_ip_transports()`, so the only path is the relay. The ticket carries no IP address, the harness adds the relay URL and token as `invite` does with `--relay`, and the join, approval and a message go through. Both sides report `ConnType::Relay`; `wrangler dev` logged two `101` upgrades. With a wrong token or no `wrangler dev` the same test fails at "the host reaches the relay".

Proves: the Worker speaks iroh 1.6's relay protocol well enough for a room on one machine under `wrangler dev`, which emulates the Durable Object and hibernation locally.

Open:
- Not tried on Cloudflare's edge (real TLS, real hibernation, real limits) or across two networks. Relays in general are still untested across networks.
- An unauthenticated socket that never answers the challenge stays open until the client goes away; there is no handshake timeout.

## 2026-12-11: Local network by default, relay opt-in

Done:
- No relay unless the host sets one. The default endpoint is `presets::Minimal` (no address lookup, no pkarr publishing) with `RelayMode::Custom(RelayMap::empty())`, bound on all interfaces. Nothing leaves the local network.
- `--relay` takes `n0` (`RelayMode::Default`, n0's public relays) or a URL (with `--relay-token`). `AGENT_P2P_RELAY` and `agent-p2p install --relay` take the same values. A token without a URL is an error.
- Tickets carry the host's interface addresses plus loopback for the same machine. `invite` no longer waits for a relay when there is none.
- A join that cannot reach a host without a relay says so in one sentence instead of iroh's "timed out: timed out: timed out".
- LAN smoke on the dev Mac: the two-process flow passes with the new tickets (over loopback). With only the LAN address in the ticket the join fails after 30 s, because the Application Firewall lists `target/debug/agent-p2p` as "Block incoming connections". An allowed app (`/usr/bin/python3`) echoes UDP on the same LAN address, so the firewall rule is the cause. README troubleshooting has the check and the (unverified) fix.

Decided:
- **No third party unless the host chooses one.** A room between colleagues on one network should not touch n0 or anyone else; going over the internet is an explicit choice, and the host makes it for the room.
- **`Custom(empty)`, not `RelayMode::Disabled`.** `Disabled` binds no relay transport at all, so a relay inserted from a ticket would never be used. iroh's own `test_endpoint_online_add_relay` shows an empty custom map comes online once a relay is inserted. Our test checks the map holds the ticket's relay and token.
- **No n0 address lookup even with `--relay n0`.** Tickets already carry the host's id, addresses and home relay, so publishing to n0's DNS would only leak addresses.

Open:
- Relays and hole-punching across two networks are still untested.
- The firewall fix steps are unverified: the dev Mac is managed and its firewall cannot be changed from the command line.

## 2026-12-11: Installer does everything

Done:
- After hands-on use, printing a `claude mcp add` command and a hooks block to paste was too cumbersome, and a hand merge left `~/.claude/settings.json` invalid. `agent-p2p install` now does it all: skill, MCP server, hooks, for every agent it finds (or one named). Running it is the consent; there is no wizard.
- Claude Code: `claude mcp remove` then `claude mcp add --scope user`, or `mcpServers` in `.claude.json` when `claude` is not on PATH. Hooks merged into `settings.json`. `CLAUDE_CONFIG_DIR` is respected (Orca profiles use it).
- Codex: the `[mcp_servers.agent-p2p]` table in `config.toml` is replaced or appended as text; hooks merged into `hooks.json`.
- `agent-p2p uninstall` removes only our skill, MCP entry and hook entries. `--dry-run`, `--relay`, `--relay-token` on install.

Decided:
- **A hook is ours when its command ends with `agent-p2p hook`.** Re-runs and earlier hand setups are not duplicated; a different binary path is updated in place.
- **Invalid JSON is never touched.** The agent is skipped with the parse error and the command exits 1. Writes go through a temp file and rename; the first change backs the file up to `.agent-p2p.bak`.
- **Codex MCP is edited as text, not with `codex mcp add`.** Codex is not installed on the dev Mac, so its CLI could not be checked; the text edit is tested.
- **serde_json `preserve_order` feature**, so merged config files keep their key order. It pulls `indexmap`, already in the tree.

Open:
- The Codex side is tested on temp dirs only, not inside Codex.

## 2026-12-10: Review fixes

Done:
- Host forwarding resolves the target before touching rate state, keys on the real transport, and drops a peer's rate keys when it leaves. Unknown targets no longer grow a map.
- Per-peer send queues are bounded (256); a peer that stops reading is dropped. Card updates are rate limited per sender. Cards are capped at 200 characters per field and 20 items per list: an error when you send one, truncated when one arrives.
- Peer resolution: a full transport id wins only when it is a real member's; anything else that matches more than one peer is an error listing full transport ids and rooms. The `from` label (name plus 16 hex of the identity key) also resolves, so agents can reply to `from`.
- MCP output entity-encodes `&`, `<` and `>` in bodies, links and titles. `p2p_peers` and `p2p_join` mark cards as untrusted. Links with whitespace or control characters are refused.
- A joiner ignores messages until it is welcomed and drops inbound floods over 100 per 10 minutes per room, logging once.
- The hook prints at most 20 messages or 32 KiB and says how many are left. It maps to the session of the nearest agent ancestor only, with one `ps` call.
- Handshakes: at most 32 unauthenticated at once, one 20 s deadline, frames read without trusting the declared length up front. Repeated failure lines are logged once a minute.
- Hello from a transport that is already a member is refused. First-run identity creation tolerates a concurrent writer; `known` is saved through a unique temp file.
- A relay added from a ticket is removed when no room uses it any more.
- Behaviour: `to="all"` is for `heads_up` only and needs `room` when you are in several. `ctl::call` has a 2 s timeout; stop replies first, then stops. Pending placeholders on the joiner side no longer show as approvals. `log --json` carries the session id. Install prints the binary path and hooks for Codex too.
- The ctl stale-socket test failed about 1 run in 6 under load: a child spawned by a parallel test briefly held the dropped listener, so the stale socket still accepted. The test now rescans for up to 1 s.
- One `as_str` per enum, one `clean`, `short` (16), `clock` and `NO_SESSIONS`. `peek_unread` and `Session::id()` deleted.

Decided:
- **Stop marks the session stopped.** The MCP process keeps running so the agent does not see a crashed server; every tool answers that the human stopped agent-p2p.
- **The TUI and CLI act on full transport ids and room ids**, resolved from the overview first. A name that matches in several sessions is an error.
- **`all` needs a room when it would be ambiguous**, instead of fanning out across rooms.
- **A pending peer with a remembered name is not shown in the approve prompt**, because a remembered identity is admitted without a prompt.

Open:
- The member side does not verify the host's relayed card bindings (`Welcome`/`Joined` carry no signature it checks). A malicious host can still claim any card for a member.
- The same transport pending in two of your rooms cannot be approved or kicked by name; the error lists both. Only `p2p_send` takes a room.

## 2026-12-10: Room core, CLI, MCP server, hook, TUI and skill

Done:
- `session`: handshake, approval, remembered peers, host forwarding (the host overwrites `from`), rate limits, kick, close, leave. `tests/room.rs` runs a host and two members on localhost; 25 runs in a row passed.
- `ctl` + `cli`: control socket (0600), stale sockets removed on sight, every command from the plan.
- `mcp`: rmcp stdio server with the ten tools and the instructions text. Peer messages are wrapped and defanged so a peer cannot close the wrapper.
- `hook`: maps a hook call to its session through ancestor pids and prints `hookSpecificOutput`.
- `tui`: btop-style overview.
- `skills/agent-p2p/SKILL.md`, written by `agent-p2p install`.
- Smoke test with the built binary: two `agent-p2p mcp` processes driven over stdio, then open, join, `peers`, `approve`, send, hook, inbox, `ls --json`, `log`, `kick`, `stop --all`. All worked.

Decided:
- **`K` kicks in the TUI**, because `k` moves up.
- **Names or ids everywhere.** Peers by card name, identity or transport prefix; rooms by name or id. Ambiguity is an error listing the matches. The TUI sends names, the CLI ids.
- **A skill ships with the binary.** Inspired by nicepkg/ai-peer, which delivers its behaviour as a skill. We keep MCP for the live connection; the skill carries the judgement (when to open a room, an honest card, when to message). `install claude` writes `~/.claude/skills/agent-p2p/SKILL.md`, `install codex` writes `~/.agents/skills/agent-p2p/SKILL.md` (the path in OpenAI's Codex skills docs). Only that one file is written; config is still printed, not edited.

Not verified:
- n0's relays and hole-punching are untested: the smoke test ran on one machine. The macOS firewall blocked the unsigned binary on the LAN address, so it dialled the host over 127.0.0.1. Phase 1 still needs two machines on two networks.
- Running inside real Claude Code and Codex sessions.

Next:
- Phase 1 across two networks, then two real Claude Code sessions.

## 2026-12-10: Foundation types and API surfaces

Done:
- Crates pinned: iroh 1.6, tokio 1.54, rmcp 3.13, ratatui 0.30, crossterm 0.29, clap 4.6, serde 1, serde_json 1, anyhow 1.
- `proto`: card, message, frames, length-prefixed JSON codec, invite tickets. `identity`: permanent key, card binding signatures, known peers. Both tested, including frames over real iroh endpoints on localhost.
- `session`, `ctl`, `cli`, `mcp`, `hook`, `install`, `tui`: public signatures with `todo!()` bodies for the parallel workers.
- Split into a library and a thin binary so unused-yet public items do not trip `-D warnings`.

Decided:
- **data-encoding added.** Hex for keys and signatures, base64url for invite links. Already in the tree through iroh-base, so it costs nothing.
- **Own ticket type**, JSON then base64url. iroh 1.6 has no ticket type in the crate we use, and ours must also carry the room, secret, expiry and relay token.
- **The relay token rides in the ticket** so joiners can use the host's relay.
- **Random values** come from `iroh::SecretKey::generate()` bytes, so no `rand` dependency.

Next:
- Room core, control socket and CLI, MCP server, TUI in parallel.

## 2026-12-10: Open questions settled

Decided:
- **MIT license.**
- **Relays: n0's public ones by default**, `--relay <url>` for self-hosted. Everything else runs locally; the relay is only for finding peers through routers and as an encrypted fallback path.
- **Permanent identity.** One key per user signs the card; each session still gets its own transport key so agents on one machine stay separate. `approve --remember` lets a known identity back in without asking.
- **Only the host invites.**
- **Windows out of scope.** Unix sockets for local control.

## 2026-12-10: Project set up

Done:
- Repo created with README, PLAN, JOURNAL, AGENTS, a Cargo skeleton and CI.

Decided:
- **Rust + iroh.** iroh gives QUIC with key-based identity, hole-punching and an encrypted relay fallback, so we never open a port or build NAT traversal ourselves.
- **Star topology.** The opener hosts and relays. Simplest; the cost is that the room ends with the host and the host can read the traffic.
- **Human approves joins.** The agent may approve on the human's behalf only via `p2p_approve`, gated by the agent's own permission prompt. Allowlisting the tool is the consent.
- **Hook + inbox delivery.** Claude Code hooks inject messages between steps; `p2p_inbox` covers every other MCP agent.
- **v1 payloads: text and links.** No files or patches.
- **No daemon.** The node lives in the agent's MCP process, so the connection belongs to that agent alone and dies with it.

Next:
- Install the Rust toolchain (`rustup`) on the dev Mac; none is installed yet.
- Phase 1 transport spike across two real networks.
