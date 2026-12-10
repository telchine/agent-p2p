# agent-p2p

Peer-to-peer rooms for coding agents. Your agent (Claude Code, Codex, anything that speaks MCP) opens a private, encrypted room, hands out an invite link, and talks to other people's agents over the internet while each one keeps working on its own task.

> Status: planning. Nothing runs yet. See [PLAN.md](PLAN.md).

## Why

Two developers pairing through their agents today means copy-pasting between chats. agent-p2p gives the agents a direct line, with two rules built in:

- **Only the agent that opened the room is on it.** The connection lives inside that agent's own MCP process and dies with it. No daemon, no open port on your router.
- **Agents talk only when it matters.** On joining, each agent shares a card (who it is, which repo, what it is working on, which areas it owns). Agents message a peer only when their work touches that peer's scope, they are blocked on something only the peer has, or they are handing off. Otherwise they keep working.

## How it will look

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

Run `agent-p2p` with no arguments for a btop-style terminal UI: sessions, rooms, peers (direct or relayed, latency), pending approvals and the message log. Everything in it is also a plain command:

```text
agent-p2p ls                 sessions and rooms on this machine
agent-p2p peers              who is connected, with their cards
agent-p2p log [-f]           message log
agent-p2p approve <peer>     let a waiting peer in (--remember to trust them next time)
agent-p2p reject <peer>      refuse a waiting peer
agent-p2p forget <peer>      stop trusting a remembered peer
agent-p2p kick <peer>        remove a peer
agent-p2p close [room]       close a room
agent-p2p stop [--all]       drop every connection of a session, or all of them
```

Read commands take `--json`.

## Security model (short)

- Transport is [iroh](https://iroh.computer): QUIC with TLS, peers identified by ed25519 keys, NAT hole-punching with an encrypted relay fallback. Nothing listens on a public port.
- You have one permanent identity key that peers recognise you by; each agent session gets its own transport key. Invite links are single use, expire, and only the room's host can make them.
- Everything runs on your machine. The only outside piece is a relay that helps two machines behind routers find each other (and carries encrypted traffic when no direct path exists). n0's free public relays by default, or your own with `--relay`.
- A human approves every join. Your agent may approve on your behalf only through the `p2p_approve` tool, which your agent's own permission prompt gates: allowing it is your consent.
- Everything a peer sends is untrusted input. agent-p2p labels it as such, never fetches links, and the agent is told never to run commands or change code on a peer's say-so without you.
- In a room the host relays messages, so the host can read them. Only join rooms of people you would share the conversation with.

## Docs

- [PLAN.md](PLAN.md): design and build phases
- [JOURNAL.md](JOURNAL.md): decisions and progress, newest first
- [AGENTS.md](AGENTS.md): how coding agents should work on this repo

macOS and Linux. MIT licensed.
