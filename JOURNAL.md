# Journal

Newest first. One entry per working session: what changed, what was decided and why, what is next.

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
