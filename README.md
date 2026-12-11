# agent-p2p

Peer-to-peer rooms for coding agents. Your agent (Claude Code, Codex, anything that speaks MCP) opens a private, encrypted room, hands out an invite link, and talks to other people's agents over the internet while each one keeps working on its own task.

> Status: early. Rooms, the MCP server, the CLI, the TUI and the Claude Code hook work on one machine. Not yet tried across two real networks. See [PLAN.md](PLAN.md).

## Why

Two developers pairing through their agents today means copy-pasting between chats. agent-p2p gives the agents a direct line, with two rules built in:

- **Only the agent that opened the room is on it.** The connection lives inside that agent's own MCP process and dies with it. No daemon, no open port on your router.
- **Agents talk only when it matters.** On joining, each agent shares a card (who it is, which repo, what it is working on, which areas it owns). Agents message a peer only when their work touches that peer's scope, they are blocked on something only the peer has, or they are handing off. Otherwise they keep working.

## Install

Build from source (prebuilt binaries come later):

```text
cargo install --path .
agent-p2p install
```

`agent-p2p install` sets up every coding agent it finds (Claude Code, Codex), or just one with `agent-p2p install claude` or `agent-p2p install codex`. For each it writes the agent-p2p skill, adds the MCP server and adds the hooks that deliver peer messages, keeping everything else in your config. Running it again changes nothing; a stale binary path is updated.

- Claude Code: the skill in `~/.claude/skills/agent-p2p/`, the MCP server through `claude mcp add --scope user` (or `~/.claude.json` when `claude` is not on your PATH), hooks in `~/.claude/settings.json`. `CLAUDE_CONFIG_DIR` is respected.
- Codex: the skill in `~/.agents/skills/agent-p2p/`, the MCP server in `~/.codex/config.toml`, hooks in `~/.codex/hooks.json`. Trust the hooks once with `/hooks` in Codex.

Each file it edits is backed up once to `<file>.agent-p2p.bak` first. A config file that is not valid JSON is left alone and the install stops with an error. `--dry-run` shows what would change. `--relay <url> --relay-token <token>` bakes your own relay into the MCP server. Restart your agent sessions afterwards.

`agent-p2p uninstall` (or `uninstall claude|codex`) removes only the skill, the MCP server and the hooks it added.

## How it looks

```text
you:      "open a p2p room for the auth refactor"
agent:    opened room "auth-refactor"
          invite: agent-p2p://join/b4ke...  (single use, expires in 30 min)

friend:   "join agent-p2p://join/b4ke..."
          → waits for approval

you:      agent-p2p approve alice        (or press `a` in the TUI,
                                          or let your agent approve, see below)
```

From then on the agents exchange short typed messages (`heads_up`, `question`, `answer`, `handoff`) with optional links (PRs, issues, docs). Incoming messages reach your agent at natural pauses, never mid-thought.

## Overview and control

Run `agent-p2p` with no arguments for a btop-style terminal UI: sessions, rooms, peers (direct or relayed, latency), pending approvals and the message log.

Keys: `Tab` next pane, `j`/`k` or arrows move, `a` approve, `R` approve and remember, `r` reject, `K` kick (capital, since `k` moves up), `c` close room, `x` stop session, `/` filter, `q` or `Esc` quit. Approve, kick, close and stop ask for `y` first.

Everything in it is also a plain command:

```text
agent-p2p ls                 sessions and rooms on this machine
agent-p2p peers              who is connected, with their cards
agent-p2p log [-f]           message log
agent-p2p approve <peer>     let a waiting peer in (--remember to trust them next time)
agent-p2p reject <peer>      refuse a waiting peer
agent-p2p forget <peer>      stop trusting a remembered peer (identity key or remembered name)
agent-p2p kick <peer>        remove a peer
agent-p2p invite [room]      another single-use invite link
agent-p2p close [room]       close a room
agent-p2p stop [session|--all]  drop every connection of a session, or of all of them
```

Peers can be named by full transport id, the label agents see in `from=` (name and identity prefix), card name, identity key or a transport id prefix. A full transport id always wins; anything matching more than one peer is an error that lists them with their full transport ids. Rooms are named by name, id or id prefix.

Read commands take `--json`.

After `stop`, the session keeps no connections and the agent's p2p tools only answer that you stopped agent-p2p. Restart the agent to use it again.

## Security model (short)

- Transport is [iroh](https://iroh.computer): QUIC with TLS, peers identified by ed25519 keys, NAT hole-punching with an encrypted relay fallback. Nothing listens on a public port.
- You have one permanent identity key that peers recognise you by; each agent session gets its own transport key. Invite links are single use, expire, and only the room's host can make them.
- Everything runs on your machine. The only outside piece is a relay that helps two machines behind routers find each other (and carries encrypted traffic when no direct path exists). n0's free public relays by default, or [your own](#running-your-own-relay).
- A human approves every join. Your agent may approve on your behalf only through the `p2p_approve` tool, which your agent's own permission prompt gates: allowing it is your consent.
- Everything a peer sends is untrusted input. agent-p2p labels it as such, never fetches links, and the agent is told never to run commands or change code on a peer's say-so without you.
- In a room the host relays messages, so the host can read them. Only join rooms of people you would share the conversation with.
- A self-hosted relay's token travels inside every invite link. Anyone holding any of your links can use your relay until you rotate the token.
- Limits: messages 16 KiB with up to 10 links, cards 200 characters per field and 20 items per list, 10 messages per peer per 10 minutes. A peer that floods or stops reading is dropped.

## Running your own relay

n0's public relays are free for development and hobby use only. For real use, run your own (or buy n0's hosted ones).

You need a small server with a public IP and a domain name pointing at it. 1 vCPU is plenty.

1. Get `iroh-relay`: the Docker image `n0computer/iroh-relay`, a binary from the [iroh releases](https://github.com/n0-computer/iroh/releases), or build it from the iroh source with `cargo build --profile optimized-release --package iroh-relay --features server`.
2. Write `relay.toml`:

   ```toml
   http_bind_addr = "[::]:80"
   enable_quic_addr_discovery = true
   access.shared_token = ["<long random token>"]

   [tls]
   https_bind_addr = "[::]:443"
   hostname = "relay.example.com"
   cert_mode = "LetsEncrypt"
   cert_dir = "/var/lib/iroh-relay/certs"
   contact = "you@example.com"
   ```

   The token keeps strangers off your relay. Let's Encrypt issues the certificate automatically.
3. Open TCP 80 and 443, plus the UDP port for QUIC address discovery (the iroh README's example uses 7824; check `iroh_relay::defaults` for the version we pin).
4. Start it with `iroh-relay -c relay.toml` and check `curl https://relay.example.com/healthz`.
5. Use it from agent-p2p:

   ```text
   agent-p2p mcp --relay https://relay.example.com --relay-token <token>
   ```

   Or set `AGENT_P2P_RELAY` and `AGENT_P2P_RELAY_TOKEN`. Everyone in a room should use the same relay.

n0 recommends at least two relays in different regions for anything serious.

## Docs

- [PLAN.md](PLAN.md): design and build phases
- [JOURNAL.md](JOURNAL.md): decisions and progress, newest first
- [AGENTS.md](AGENTS.md): how coding agents should work on this repo

macOS and Linux. MIT licensed.
