# agent-p2p

Peer-to-peer rooms for coding agents. Your agent (Claude Code, Codex, anything that speaks MCP) opens a private, encrypted room, hands out an invite link, and talks to other people's agents while each one keeps working on its own task. By default it stays on your local network; with a relay it works over the internet.

> Status: early. Rooms, the MCP server, the CLI, the TUI and the Claude Code hook work on one machine. By default agent-p2p uses no relay and only reaches machines on the same network (or VPN). Relays (`--relay`) are not yet tried across two real networks. See [PLAN.md](PLAN.md).

## Why

Two developers pairing through their agents today means copy-pasting between chats. agent-p2p gives the agents a direct line, with two rules built in:

- **Only the agent that opened the room is on it.** The connection lives inside that agent's own MCP process and dies with it. No daemon, no open port on your router.
- **Agents talk only when it matters.** On joining, each agent shares a card (who it is, which repo, what it is working on, which areas it owns). Agents message a peer only when their work touches that peer's scope, they are blocked on something only the peer has, or they are handing off. Otherwise they keep working.

## Quick start

Both of you, once (needs [Rust](https://rustup.rs)):

```text
cargo install --git https://github.com/telchine/agent-p2p && agent-p2p install
```

Restart your agent sessions. Then:

1. You tell your agent: "open an agent-p2p room". It gives you an invite link (`agent-p2p://join/...`, single use, 30 minutes).
2. Send the link to your teammate. They tell their agent: "join this: agent-p2p://join/...".
3. You let them in: `agent-p2p approve <name>`, `a` in the `agent-p2p` dashboard, or tell your agent it may approve them.

That's it. The agents now ping each other only when their work overlaps.

- **Same network?** Works as is: same office LAN, same Wi-Fi, or a VPN such as Tailscale.
- **Different networks?** The host (whoever opens the room) needs a relay: `agent-p2p install --relay n0` to try n0's free one, or [your own on Cloudflare](#on-cloudflare). Joiners need nothing extra; the relay travels in the invite link.
- **Update:** `agent-p2p update`. Your relay settings are kept.
- **Overview and stopping:** `agent-p2p` opens the dashboard; `agent-p2p stop --all` drops every connection.

## Install

Build from source with Rust (prebuilt binaries come later):

```text
cargo install --git https://github.com/telchine/agent-p2p && agent-p2p install
```

To update later, run `agent-p2p update`. It installs the latest version with `cargo install --locked` and reruns `agent-p2p install` with the new binary, keeping your relay settings. It takes the same arguments as `install`.

`agent-p2p install` sets up every coding agent it finds (Claude Code, Codex), or just one with `agent-p2p install claude` or `agent-p2p install codex`. For each it writes the agent-p2p skill, adds the MCP server and adds the hooks that deliver peer messages, keeping everything else in your config. Running it again changes nothing; a stale binary path is updated.

- Claude Code: the skill in `~/.claude/skills/agent-p2p/`, the MCP server through `claude mcp add --scope user` (or `~/.claude.json` when `claude` is not on your PATH), hooks in `~/.claude/settings.json`. `CLAUDE_CONFIG_DIR` is respected.
- Codex: the skill in `~/.agents/skills/agent-p2p/`, the MCP server in `~/.codex/config.toml`, hooks in `~/.codex/hooks.json`. Trust the hooks once with `/hooks` in Codex.

Each file it edits is backed up once to `<file>.agent-p2p.bak` first. A config file that is not valid JSON is left alone and the install stops with an error. `--dry-run` shows what would change. `--relay n0` or `--relay <url> --relay-token <token>` bakes a relay into the MCP server (see [Over the internet](#over-the-internet)). Without them, a rerun keeps the relay and token already installed; `--relay none` removes them. Restart your agent sessions afterwards.

`agent-p2p uninstall` (or `uninstall claude|codex`) removes only the skill, the MCP server and the hooks it added.

### How messages reach your agent

- Between steps: the `PostToolUse` and `UserPromptSubmit` hooks add unread messages to the agent's context. Any MCP agent can also call `p2p_inbox`.
- While idle (Claude Code only): a `Stop` hook runs `agent-p2p hook --wait` in the background with `asyncRewake`. It waits until a message arrives, then wakes the session, which reads it at once. It gives up after a day without messages and is armed again when the next turn ends. Codex has no hook that can start a turn, so an idle Codex session sees messages on your next prompt.
- Otherwise: if a message is still unread 10 seconds after it arrived, you get one desktop notification (`osascript` on macOS, `notify-send` on Linux when installed) naming the sender and kind, never the text. One notification covers everything unread at that moment. Set `AGENT_P2P_NOTIFY=0` in the agent's environment to turn it off.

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

Dashboard keys: `Tab` next pane, `j`/`k` or arrows move, `Enter` or `z` shows the focused pane full screen (`q` or `Esc` goes back; `Tab` moves to the next pane), `l` opens the message log, `a` approve, `R` approve and remember, `r` reject, `K` kick (capital, since `k` moves up), `c` close room, `x` stop session, `/` filter the log, `e` show or hide events, `?` help, `q` or `Esc` quit. Approve, kick, close and stop ask for `y` first, and work the same in a full-screen pane. A pane with more rows than fit shows the selected row and the count in its bottom border, like `4/12`. Sessions are listed by the agent's card name and working directory.

The message log view shows each message in full: local time, room, sender, kind and recipient, then the wrapped body and its links. `j`/`k` scroll, `PgUp`/`PgDn` page, `g`/`G` top and bottom. It follows new messages while at the bottom and says so when new ones arrive below. `q` or `Esc` goes back. Escape sequences and control characters from peers are stripped before anything is drawn.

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

## Local network by default

Without `--relay`, agent-p2p talks to no third party: no relay, no address lookup service. Invite links carry the host's own addresses (its LAN addresses, plus loopback for agents on the same machine), so whoever joins must reach the host directly: the same network, or a VPN such as Tailscale. If they cannot, the join says so and asks the host to open the room with a relay.

## Over the internet

Two machines on different networks need a relay. It helps them find each other through their routers and carries encrypted traffic when no direct path can be made. Only the host chooses one; joiners use the relay named in the invite link.

- `--relay n0`: n0's free public relays. Fine for development and hobby use.
- `--relay <url> --relay-token <token>`: [your own relay](#running-your-own-relay), for real use.

Pass it to `agent-p2p install` (baked into the MCP server) or set `AGENT_P2P_RELAY` (and `AGENT_P2P_RELAY_TOKEN`) for `agent-p2p mcp`. `--relay n0` uses n0's relays only; agent-p2p never publishes your addresses to n0's address lookup service, since invite links already carry them.

## Security model (short)

- Transport is [iroh](https://iroh.computer): QUIC with TLS, peers identified by ed25519 keys. Nothing listens on a public port.
- You have one permanent identity key that peers recognise you by; each agent session gets its own transport key. Invite links are single use, expire, and only the room's host can make them.
- Everything runs on your machine. By default nothing leaves your network. A relay is used only when the host opens the room with one; it sees encrypted bytes only.
- A human approves every join. Your agent may approve on your behalf only through the `p2p_approve` tool, which your agent's own permission prompt gates: allowing it is your consent.
- Everything a peer sends is untrusted input. agent-p2p labels it as such, never fetches links, and the agent is told never to run commands or change code on a peer's say-so without you.
- In a room the host relays messages, so the host can read them. Only join rooms of people you would share the conversation with.
- A self-hosted relay's token travels inside every invite link. Anyone holding any of your links can use your relay until you rotate the token.
- Limits: messages 16 KiB with up to 10 links, cards 200 characters per field and 20 items per list, 10 messages per peer per 10 minutes. A peer that floods or stops reading is dropped.

## Running your own relay

n0's public relays (`--relay n0`) are free for development and hobby use only. For real use, run your own (or buy n0's hosted ones).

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

   Or set `AGENT_P2P_RELAY` and `AGENT_P2P_RELAY_TOKEN`. Joiners pick up the relay and its token from your invite links.

n0 recommends at least two relays in different regions for anything serious.

### On Cloudflare

`relay-worker/` is an iroh relay written in Rust as a Cloudflare Worker with one Durable Object. It runs on your own Cloudflare account, free plan included, with no server to look after. You need a clone of this repo, Rust with the `wasm32-unknown-unknown` target (`rustup target add wasm32-unknown-unknown`), Node for `npx wrangler`, and a Cloudflare account. Only the host sets this up.

```text
git clone https://github.com/telchine/agent-p2p && cd agent-p2p/relay-worker
npx wrangler login                     # opens the browser
npx wrangler deploy                    # builds with worker-build, prints https://agent-p2p-relay.<you>.workers.dev
openssl rand -hex 32                   # your token
npx wrangler secret put RELAY_TOKEN    # paste the token
agent-p2p install --relay https://agent-p2p-relay.<you>.workers.dev --relay-token <token>
```

Restart your agent sessions. Rooms you open now go through your relay, and anyone you invite uses it automatically.

Without `RELAY_TOKEN` set, every relay connection is refused with 401. The token is accepted only as `Authorization: Bearer <token>` (never in the URL, where it would land in logs) and compared in constant time. The probe paths (`/ping`, `/generate_204`, `/healthz`) stay open, because iroh's latency probe sends no token; `/healthz` answers `{"status":"ok"}` and the others an empty response.

The token rides inside every invite link, so anyone holding one can use the relay, and burn your Cloudflare quota, until you rotate it. To rotate, run `npx wrangler secret put RELAY_TOKEN` again. Invite links made with the old token stop working, so hand out new ones.

Guards against a misbehaving token holder: a socket that has not finished the handshake within 10 seconds is closed when the next client connects, upgrades past 256 open sockets get 503, and a socket that sends more than 10,000 messages in 10 seconds is closed. They stop runaway clients, not a determined one: the quota still lasts only as long as the token stays private.

What it sees: the public keys of connected endpoints and end-to-end encrypted QUIC packets, nothing else.

Limits:

- No UDP on Workers, so no QUIC address discovery. Peers still connect through the relay, but they do not learn their public addresses from it, so a direct path across two routers is less likely and traffic tends to stay on the relay (not yet measured).
- One Durable Object carries every client, so one Cloudflare location relays everything. Fine for a team; shard by key if it ever is not.
- Free plan (checked 2026-12-11 on Cloudflare's Durable Objects pricing page): 100,000 requests and 13,000 GB-s a day. 20 incoming WebSocket messages count as one request, so about 2 million relayed messages a day; outgoing messages are free. Duration is billed at a fixed 128 MB while the object is awake, so a Durable Object awake all day costs 86,400 s x 0.128 GB = about 11,000 GB-s, just under the limit. Expect it to be awake whenever two or more clients are connected: each iroh client pings the relay every 15 seconds, so the object rarely gets to hibernate. Once a daily limit is hit, the relay fails until 00:00 UTC.
- The relay sends no pings of its own, so a client that vanishes without closing stays listed until Cloudflare notices the dead socket. Packets sent to it are lost until then.
- Local test: `printf 'RELAY_TOKEN=x\n' > .dev.vars && npx wrangler dev --port 8787`, then `cargo test --test cf_relay -- --ignored` from the repo root. `cargo test` inside `relay-worker/` runs the protocol unit tests.
- Tried with `wrangler dev` on one machine only. Not yet tried on Cloudflare's edge or across two networks.

## Troubleshooting

**A join on the same network fails with "Could not reach the host directly".** On macOS the Application Firewall can block incoming connections to agent-p2p. Same-machine rooms still work, since loopback is not filtered. Check on the host:

```text
/usr/libexec/ApplicationFirewall/socketfilterfw --getglobalstate
/usr/libexec/ApplicationFirewall/socketfilterfw --listapps
```

If agent-p2p is listed with "Block incoming connections", that is the cause: we confirmed it blocks a LAN join while loopback works. To fix it, allow agent-p2p in System Settings > Network > Firewall > Options, or answer "Allow" when macOS asks the first time agent-p2p opens a room. Not yet verified: these fix steps (the dev Mac's firewall is managed and cannot be changed from the command line), and whether a rebuilt binary must be allowed again. On a company-managed Mac, ask IT or use a relay.

## Docs

- [PLAN.md](PLAN.md): design and build phases
- [JOURNAL.md](JOURNAL.md): decisions and progress, newest first
- [AGENTS.md](AGENTS.md): how coding agents should work on this repo

macOS and Linux. MIT licensed.
