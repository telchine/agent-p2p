# Journal

Newest first. One entry per working session: what changed, what was decided and why, what is next.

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
- Answer the open questions at the bottom of PLAN.md.
