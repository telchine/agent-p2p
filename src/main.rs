use agent_p2p::{cli, hook, install, mcp, tui};
use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "Peer-to-peer rooms for coding agents")]
struct Args {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    #[command(flatten)]
    Cli(cli::Cmd),
    /// Print unread peer messages for a Claude Code hook
    Hook,
    /// Run the node as an MCP server over stdio
    Mcp(mcp::Opts),
    /// Add agent-p2p to a coding agent's config
    Install { agent: install::Agent },
}

#[tokio::main]
async fn main() -> Result<()> {
    match Args::parse().cmd {
        None => tui::run().await,
        Some(Cmd::Cli(cmd)) => cli::run(cmd).await,
        Some(Cmd::Hook) => hook::run().await,
        Some(Cmd::Mcp(opts)) => mcp::run(opts).await,
        Some(Cmd::Install { agent }) => install::run(agent),
    }
}
