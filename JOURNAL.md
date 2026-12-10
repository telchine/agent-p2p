# Journal

Newest first. One entry per working session: what changed, what was decided and why, what is next.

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
- n0's relays and hole-punching. The smoke test ran on one machine, so Phase 1 still needs two machines on two networks.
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
