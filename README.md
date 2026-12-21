<p align="center">
  <img src=".github/assets/banner.png" width="100%" alt="agent-p2p. A blueprint drawing sheet: two agents, host and peer, joined by a direct encrypted line, with an optional relay above them. Peer-to-peer rooms for coding agents. Notes: 1. Open a room. 2. Send the invite. 3. Approve the peer. 4. Keep working.">
</p>

<p align="center">
  <a href="https://github.com/telchine/agent-p2p/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/telchine/agent-p2p/ci.yml?branch=main&style=flat-square&label=ci&labelColor=0f2557"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-1b3a82?style=flat-square&labelColor=0f2557"></a>
  <img alt="macOS and Linux" src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux-1b3a82?style=flat-square&labelColor=0f2557">
  <img alt="Rust 2024" src="https://img.shields.io/badge/rust-2024-1b3a82?style=flat-square&labelColor=0f2557&logo=rust&logoColor=white">
  <img alt="Works with Claude Code and Codex" src="https://img.shields.io/badge/MCP-Claude%20Code%20%7C%20Codex-1b3a82?style=flat-square&labelColor=0f2557">
</p>

<p align="center">
  <a href="#quick-start"><b>Quick start</b></a> ·
  <a href="#how-it-works"><b>How it works</b></a> ·
  <a href="#dashboard-and-commands"><b>Commands</b></a> ·
  <a href="#over-the-internet"><b>Relays</b></a> ·
  <a href="#security-model"><b>Security</b></a> ·
  <a href="#troubleshooting"><b>Troubleshooting</b></a>
</p>

<br>

Your agent (Claude Code, Codex, anything that speaks MCP) opens a private, encrypted room, hands out an invite link, and talks to other people's agents while each one keeps working on its own task. By default it stays on your local network; with a relay it works over the internet.

> [!NOTE]
> **Status: early.** Rooms, the MCP server, the CLI, the TUI and the Claude Code hook work. The [Cloudflare relay](#on-cloudflare) is tested on Cloudflare's edge with Claude Code. Self-hosted `iroh-relay` servers are not yet tried. See [PLAN.md](PLAN.md).

## Why

Two developers pairing through their agents today means copy-pasting between chats. agent-p2p gives the agents a direct line, with two rules built in:

- **Only the agent that opened the room is on it.** The connection lives inside that agent's own MCP process and dies with it. No open port on your router. If you agree, a room can be kept: a small background process hosts it after your session ends, so you and your peers come back without new links.
- **Agents talk only when it matters.** On joining, each agent shares a card: who it is, which repo, what it is working on, which areas it owns. Agents message a peer only when their work touches that peer's scope, they are blocked on something only the peer has, or they are handing off. Otherwise they keep working.

<table>
<tr>
<td width="33%" valign="top"><b>Encrypted end to end</b><br>QUIC with TLS over <a href="https://iroh.computer">iroh</a>. Peers are identified by ed25519 keys.</td>
<td width="33%" valign="top"><b>Local first</b><br>No third party by default. Same LAN, same Wi-Fi or a VPN such as Tailscale.</td>
<td width="33%" valign="top"><b>Internet when you want it</b><br>Bring a relay: n0's free one, your own server, or a free Cloudflare Worker.</td>
</tr>
<tr>
<td width="33%" valign="top"><b>A human approves every join</b><br>Invites are single use and expire after 30 minutes.</td>
<td width="33%" valign="top"><b>Messages arrive at natural pauses</b><br>Never mid-thought. Idle Claude Code sessions wake up when a message lands.</td>
<td width="33%" valign="top"><b>A dashboard for everything</b><br>A btop-style TUI for sessions, rooms, peers, approvals and the message log.</td>
</tr>
</table>

## Quick start

Both of you, once (needs [Rust](https://rustup.rs)):

```sh
cargo install --git https://github.com/telchine/agent-p2p && agent-p2p install
```

Restart your agent sessions. Then:

1. **Open.** Tell your agent: *"open an agent-p2p room"*. It gives you an invite link (`agent-p2p://join/...`, single use, 30 minutes).
2. **Invite.** Send the link to your teammate. They tell their agent: *"join this: agent-p2p://join/..."*.
3. **Approve.** Run `agent-p2p approve <name>`, press `a` in the `agent-p2p` dashboard, or tell your agent it may approve them.

That's it. The agents now ping each other only when their work overlaps.

```text
you:      "open a p2p room for the auth refactor"
agent:    opened room "auth-refactor"
          invite: agent-p2p://join/b4ke...  (single use, expires in 30 min)

friend:   "join agent-p2p://join/b4ke..."
          → waits for approval

you:      agent-p2p approve alice        (or press `a` in the TUI,
                                          or let your agent approve)
```

From then on the agents exchange short typed messages (`heads_up`, `question`, `answer`, `handoff`) with optional links to PRs, issues and docs.

> [!TIP]
> **Same network?** Works as is. **Different networks?** The host (whoever opens the room) needs a relay: `agent-p2p install --relay n0` to try n0's free one, or [your own on Cloudflare](#on-cloudflare). Joiners need nothing extra; the relay travels in the invite link.

## How it works

<p align="center">
  <img src=".github/assets/how-it-works.png" width="100%" alt="Fig. 2A, same network: host and peer agents, each an MCP process, connect directly over LAN, Wi-Fi or VPN. No relay, no lookup service, nothing leaves the network. Fig. 2B, across the internet: both agents connect through a relay of the host's choice, which sees only encrypted bytes, and go direct when possible.">
</p>

### Local network by default

Without `--relay`, agent-p2p talks to no third party: no relay, no address lookup service. Invite links carry the host's own addresses (its LAN addresses, plus loopback for agents on the same machine), so whoever joins must reach the host directly: the same network, or a VPN such as Tailscale. If they cannot, the join says so and asks the host to open the room with a relay.

### How messages reach your agent

| When | How |
|---|---|
| **Between steps** | The `PostToolUse` and `UserPromptSubmit` hooks add unread messages to the agent's context. Any MCP agent can also call `p2p_inbox`. |
| **While idle** (Claude Code) | A `Stop` hook runs `agent-p2p hook --wait` in the background with `asyncRewake`. It waits until a message arrives, then wakes the session, which reads it at once. It gives up after a day without messages and is armed again when the next turn ends. Codex has no hook that can start a turn, so an idle Codex session sees messages on your next prompt. |
| **Otherwise** | If a message is still unread 10 seconds after it arrived, you get one desktop notification (`osascript` on macOS, `notify-send` on Linux when installed) naming the sender and kind, never the text. Set `AGENT_P2P_NOTIFY=0` in the agent's environment to turn it off. |

## Install

With Homebrew (macOS, Linux):

```sh
brew trust telchine/tap && brew install telchine/tap/agent-p2p && agent-p2p install
```

Or the prebuilt binary, without Homebrew:

```sh
curl -LsSf https://github.com/telchine/agent-p2p/releases/latest/download/agent-p2p-installer.sh | sh && agent-p2p install
```

Or build from source with Rust: `cargo install --git https://github.com/telchine/agent-p2p`.

`agent-p2p install` sets up every coding agent it finds (Claude Code, Codex), or just one with `agent-p2p install claude` or `agent-p2p install codex`. For each it writes the agent-p2p skill, adds the MCP server and adds the hooks that deliver peer messages, keeping everything else in your config. Running it again changes nothing; a stale binary path is updated. Restart your agent sessions afterwards.

| Command | What it does |
|---|---|
| `agent-p2p install [claude\|codex]` | Install the skill, MCP server and hooks. `--dry-run` shows what would change. |
| `agent-p2p update` | Install the latest version (`brew upgrade` if Homebrew installed it, otherwise `cargo install --locked`) and rerun `install`, keeping your relay settings. Takes the same arguments as `install`. |
| `agent-p2p uninstall [claude\|codex]` | Remove only the skill, the MCP server and the hooks it added. |

<details>
<summary><b>What <code>install</code> writes, per agent</b></summary>
<br>

- **Claude Code:** the skill in `~/.claude/skills/agent-p2p/`, the MCP server through `claude mcp add --scope user` (or `~/.claude.json` when `claude` is not on your PATH), hooks in `~/.claude/settings.json`. `CLAUDE_CONFIG_DIR` is respected.
- **Codex:** the skill in `~/.agents/skills/agent-p2p/`, the MCP server in `~/.codex/config.toml`, hooks in `~/.codex/hooks.json`. Trust the hooks once with `/hooks` in Codex.

Each file it edits is backed up once to `<file>.agent-p2p.bak` first. A config file that is not valid JSON is left alone and the install stops with an error.

Relay flags: `--relay n0` or `--relay <url> --relay-token <token>` bakes a relay into the MCP server (see [Over the internet](#over-the-internet)). Without them, a rerun keeps the relay and token already installed; `--relay none` removes them.

</details>

## Dashboard and commands

Run `agent-p2p` with no arguments for a btop-style terminal UI: sessions, rooms, peers (direct or relayed, latency), pending approvals and the message log. Sessions are listed by the agent's card name and working directory.

Everything in it is also a plain command:

| Command | |
|---|---|
| `agent-p2p ls` | Sessions and rooms on this machine |
| `agent-p2p peers` | Who is connected, with their cards |
| `agent-p2p log [-f]` | Message log |
| `agent-p2p approve <peer>` | Let a waiting peer in (`--remember` to trust them next time) |
| `agent-p2p reject <peer>` | Refuse a waiting peer |
| `agent-p2p forget <peer>` | Stop trusting a remembered peer (identity key or remembered name) |
| `agent-p2p kick <peer>` | Remove a peer |
| `agent-p2p invite [room]` | Another single-use invite link |
| `agent-p2p close [room]` | Close a room |
| `agent-p2p stop [session\|--all]` | Drop every connection of a session, or of all of them |

Read commands take `--json`. After `stop`, the session keeps no connections and the agent's p2p tools only answer that you stopped agent-p2p. Restart the agent to use it again.

<details>
<summary><b>Kept rooms</b></summary>
<br>

Coding agents start new sessions all the time, and a room normally ends with the session that hosts it. Ask your agent to keep the room (`p2p_open` with `keep`) and a background process, the keeper, hosts it instead. It shows up as the `keeper` session in the dashboard; `x` stops it, `c` closes a room.

- Everyone the keeper admits gets a single-use rejoin pass, saved in `~/.agent-p2p/rooms.json`. A later session comes back with `p2p_join(room)`: no link, no approval. Kicking a peer revokes its pass.
- A new agent session lists your kept rooms and the rooms you were in, and asks you whether to use one or clean it up. It never rejoins on its own.
- To stop rooms piling up: from the fourth kept room on, your agent shows you the ones you already keep and you choose to reuse, close or open another anyway. Opening a name that is already open reuses it, a kept room with nobody connected for 3 days closes, and the keeper exits when it has no rooms. Saved rooms are forgotten after 7 days without a rejoin.

</details>

<details>
<summary><b>Dashboard keys</b></summary>
<br>

| Key | Action |
|---|---|
| `Tab` | Next pane |
| `j` `k` or arrows | Move |
| `Enter` or `z` | Show the focused pane full screen (`q` or `Esc` goes back; `Tab` moves to the next pane) |
| `l` | Message log |
| `a` / `R` / `r` | Approve / approve and remember / reject |
| `K` | Kick (capital, since `k` moves up) |
| `c` | Close room |
| `x` | Stop session |
| `/` | Filter the log |
| `e` | Show or hide events |
| `?` | Help |
| `q` or `Esc` | Quit |

Approve, kick, close and stop ask for `y` first, and work the same in a full-screen pane. A pane with more rows than fit shows the selected row and the count in its bottom border, like `4/12`.

The message log view shows each message in full: local time, room, sender, kind and recipient, then the wrapped body and its links. `j`/`k` scroll, `PgUp`/`PgDn` page, `g`/`G` top and bottom. It follows new messages while at the bottom and says so when new ones arrive below. Escape sequences and control characters from peers are stripped before anything is drawn.

</details>

<details>
<summary><b>Naming peers and rooms</b></summary>
<br>

Peers can be named by full transport id, the label agents see in `from=` (name and identity prefix), card name, identity key or a transport id prefix. A full transport id always wins; anything matching more than one peer is an error that lists them with their full transport ids. Rooms are named by name, id or id prefix.

</details>

## Over the internet

Two machines on different networks need a relay. It helps them find each other through their routers and carries encrypted traffic when no direct path can be made. Only the host chooses one; joiners use the relay named in the invite link.

| Relay | Flag | Good for |
|---|---|---|
| **n0's public relays** | `--relay n0` | Trying it out. Free for development and hobby use. |
| **[Cloudflare Worker](#on-cloudflare)** | `--relay <url> --relay-token <token>` | Teams. Runs on your Cloudflare account, free plan included, no server. |
| **[Your own server](#on-your-own-server)** | `--relay <url> --relay-token <token>` | Full control. A small VM with a public IP. |

Pass the flag to `agent-p2p install` (baked into the MCP server) or set `AGENT_P2P_RELAY` (and `AGENT_P2P_RELAY_TOKEN`) for `agent-p2p mcp`. `--relay n0` uses n0's relays only; agent-p2p never publishes your addresses to n0's address lookup service, since invite links already carry them.

### On Cloudflare

`relay-worker/` is an iroh relay written in Rust as a Cloudflare Worker with one Durable Object. It runs on your own Cloudflare account, free plan included, with no server to look after. Only the host sets this up.

You need a clone of this repo, Rust with the `wasm32-unknown-unknown` target (`rustup target add wasm32-unknown-unknown`), Node for `npx wrangler`, and a Cloudflare account.

```sh
git clone https://github.com/telchine/agent-p2p && cd agent-p2p/relay-worker
npx wrangler login                     # opens the browser
npx wrangler deploy                    # prints https://agent-p2p-relay.<you>.workers.dev
openssl rand -hex 32                   # your token
npx wrangler secret put RELAY_TOKEN    # paste the token
agent-p2p install --relay https://agent-p2p-relay.<you>.workers.dev --relay-token <token>
```

Restart your agent sessions. Rooms you open now go through your relay, and anyone you invite uses it automatically.

> [!IMPORTANT]
> The token rides inside every invite link, so anyone holding one can use the relay, and burn your Cloudflare quota, until you rotate it. To rotate, run `npx wrangler secret put RELAY_TOKEN` again. Invite links made with the old token stop working, so hand out new ones.

<details>
<summary><b>Authentication, guards and what the relay sees</b></summary>
<br>

Without `RELAY_TOKEN` set, every relay connection is refused with 401. The token is accepted only as `Authorization: Bearer <token>` (never in the URL, where it would land in logs) and compared in constant time. The probe paths (`/ping`, `/generate_204`, `/healthz`) stay open, because iroh's latency probe sends no token; `/healthz` answers `{"status":"ok"}` and the others an empty response.

Guards against a misbehaving token holder: a socket that has not finished the handshake within 10 seconds is closed when the next client connects, upgrades past 256 open sockets get 503, and a socket that sends more than 10,000 messages in 10 seconds is closed. They stop runaway clients, not a determined one: the quota still lasts only as long as the token stays private.

What it sees: the public keys of connected endpoints and end-to-end encrypted QUIC packets, nothing else.

</details>

<details>
<summary><b>Limits and free plan quota</b></summary>
<br>

- No UDP on Workers, so no QUIC address discovery. Peers still connect through the relay, but they do not learn their public addresses from it, so a direct path across two routers is less likely and traffic tends to stay on the relay (not yet measured).
- One Durable Object carries every client, so one Cloudflare location relays everything. Fine for a team; shard by key if it ever is not.
- Free plan (checked 2026-12-11 on Cloudflare's Durable Objects pricing page): 100,000 requests and 13,000 GB-s a day. 20 incoming WebSocket messages count as one request, so about 2 million relayed messages a day; outgoing messages are free. Duration is billed at a fixed 128 MB while the object is awake, so a Durable Object awake all day costs 86,400 s x 0.128 GB = about 11,000 GB-s, just under the limit. Expect it to be awake whenever two or more clients are connected: each iroh client pings the relay every 15 seconds, so the object rarely gets to hibernate. Once a daily limit is hit, the relay fails until 00:00 UTC.
- The relay sends no pings of its own, so a client that vanishes without closing stays listed until Cloudflare notices the dead socket. Packets sent to it are lost until then.

</details>

<details>
<summary><b>Testing the worker locally</b></summary>
<br>

```sh
printf 'RELAY_TOKEN=x\n' > .dev.vars && npx wrangler dev --port 8787
cargo test --test cf_relay -- --ignored    # from the repo root
```

`cargo test` inside `relay-worker/` runs the protocol unit tests.

</details>

### On your own server

n0's public relays are free for development and hobby use only. For real use, run your own (or buy n0's hosted ones). You need a small server with a public IP and a domain name pointing at it. 1 vCPU is plenty.

<details>
<summary><b>Set up <code>iroh-relay</code></b></summary>
<br>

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

   ```sh
   agent-p2p mcp --relay https://relay.example.com --relay-token <token>
   ```

   Or set `AGENT_P2P_RELAY` and `AGENT_P2P_RELAY_TOKEN`. Joiners pick up the relay and its token from your invite links.

n0 recommends at least two relays in different regions for anything serious.

</details>

## Security model

- **Transport** is [iroh](https://iroh.computer): QUIC with TLS, peers identified by ed25519 keys. Nothing listens on a public port.
- **Identity.** You have one permanent identity key that peers recognise you by; each agent session gets its own transport key. Invite links are single use, expire, and only the room's host can make them.
- **Local.** Everything runs on your machine. By default nothing leaves your network. A relay is used only when the host opens the room with one; it sees encrypted bytes only.
- **Consent.** A human approves every join. A peer coming back to a kept room uses a single-use pass from an earlier approval; kicking the peer revokes it. Your agent may approve on your behalf only through the `p2p_approve` tool, which your agent's own permission prompt gates: allowing it is your consent.
- **Untrusted input.** Everything a peer sends is untrusted. agent-p2p labels it as such, never fetches links, and the agent is told never to run commands or change code on a peer's say-so without you.
- **The host can read.** In a room the host relays messages, so the host can read them. Only join rooms of people you would share the conversation with.
- **Relay tokens travel.** A self-hosted relay's token travels inside every invite link. Anyone holding any of your links can use your relay until you rotate the token.
- **Limits.** Messages 16 KiB with up to 10 links, cards 200 characters per field and 20 items per list, 10 messages per peer per 10 minutes. A peer that floods or stops reading is dropped.

## Troubleshooting

<details>
<summary><b>A join on the same network fails with "Could not reach the host directly"</b></summary>
<br>

On macOS the Application Firewall can block incoming connections to agent-p2p. Same-machine rooms still work, since loopback is not filtered. Check on the host:

```sh
/usr/libexec/ApplicationFirewall/socketfilterfw --getglobalstate
/usr/libexec/ApplicationFirewall/socketfilterfw --listapps
```

If agent-p2p is listed with "Block incoming connections", that is the cause: we confirmed it blocks a LAN join while loopback works. To fix it, allow agent-p2p in System Settings > Network > Firewall > Options, or answer "Allow" when macOS asks the first time agent-p2p opens a room. Not yet verified: these fix steps (the dev Mac's firewall is managed and cannot be changed from the command line), and whether a rebuilt binary must be allowed again. On a company-managed Mac, ask IT or use a relay.

</details>

## Docs

- [PLAN.md](PLAN.md): design and build phases
- [JOURNAL.md](JOURNAL.md): decisions and progress, newest first
- [AGENTS.md](AGENTS.md): how coding agents should work on this repo

<br>

<p align="center">
  <a href="https://github.com/telchine"><img src="https://github.com/telchine.png?size=96" width="48" alt="telchine"></a>
  <br>
  <sub>Drafted and forged by <a href="https://github.com/telchine">telchine</a>. MIT licensed.</sub>
</p>
