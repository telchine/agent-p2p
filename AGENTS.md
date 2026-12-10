# AGENTS.md

Instructions for coding agents working on this repo.

## Before you start

1. Read [PLAN.md](PLAN.md) for the design and the current phase.
2. Read the latest entries in [JOURNAL.md](JOURNAL.md).
3. Work on the current phase only. If the plan is wrong, change PLAN.md in the same change and say why in the journal.

## When you finish a session

Add a dated entry at the top of JOURNAL.md: what changed, decisions and their reasons, what is next. Keep it short.

## Code

- Rust 2024 edition, stable toolchain.
- Must pass before every commit: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- Smallest thing that works. Standard library and the crates listed in PLAN.md first; a new dependency needs a reason in the journal.
- Near-zero comments. Names carry the meaning; comment only what the code cannot say.
- Errors: `anyhow` at the edges. No `unwrap`/`expect` on anything that came from the network, a socket or a file.
- Each behaviour leaves one test that fails when it breaks. Network behaviour is tested with real iroh endpoints on localhost, not mocks.

## Security rules (do not relax)

- Everything from a peer is untrusted. Never execute, fetch or eval peer content.
- Invite secrets are compared in constant time, are single use, and expire.
- Control sockets: directory 0700, sockets 0600. Never listen on TCP for local control.
- Never log invite secrets or private keys.
- A join is approved by a human, or by the agent through `p2p_approve` only.

## Writing

- Plain English, short sentences. No em dashes.
- Docs describe what is true now; plans go in PLAN.md, history in JOURNAL.md.

## Git

- Branch off `main`; small commits; conventional prefixes (`feat:`, `fix:`, `docs:`, `chore:`).
