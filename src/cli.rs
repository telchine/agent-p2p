use anyhow::Result;
use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Sessions and rooms on this machine
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// Who is connected, with their cards
    Peers {
        #[arg(long)]
        json: bool,
    },
    /// Message log
    Log {
        #[arg(short, long)]
        follow: bool,
        #[arg(long)]
        json: bool,
    },
    /// Make another single-use invite link (host only)
    Invite { room: Option<String> },
    /// Let a waiting peer in
    Approve {
        peer: String,
        /// Trust this peer's identity next time
        #[arg(long)]
        remember: bool,
    },
    /// Refuse a waiting peer
    Reject { peer: String },
    /// Stop trusting a remembered peer
    Forget { peer: String },
    /// Remove a peer
    Kick { peer: String },
    /// Close a room
    Close { room: Option<String> },
    /// Drop every connection of a session
    Stop {
        session: Option<String>,
        #[arg(long, conflicts_with = "session")]
        all: bool,
    },
}

pub async fn run(_cmd: Cmd) -> Result<()> {
    todo!()
}
