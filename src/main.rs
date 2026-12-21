use agent_p2p::{cli, hook, install, mcp, tui};
use anyhow::Result;
use clap::{Parser, Subcommand};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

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
    Hook {
        /// Wait until messages arrive, print them to stderr and exit 2 (Claude Code asyncRewake)
        #[arg(long)]
        wait: bool,
    },
    /// Run the node as an MCP server over stdio
    Mcp(mcp::Opts),
    /// Host kept rooms in the background (started by p2p_open with keep)
    #[command(hide = true)]
    Keep(mcp::Opts),
    /// Set up agent-p2p in Claude Code and Codex (skill, MCP server, hooks)
    Install(install::Opts),
    /// Install the latest agent-p2p from GitHub, then rerun install with it
    Update(install::Opts),
    /// Remove agent-p2p from Claude Code and Codex
    Uninstall { agent: Option<install::Agent> },
}

#[tokio::main]
async fn main() -> Result<()> {
    if let Ok(filter) = std::env::var("RUST_LOG") {
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_ansi(false)
            .with_max_level(tracing_subscriber::filter::LevelFilter::TRACE)
            .finish()
            .with(filter.parse::<tracing_subscriber::filter::Targets>()?)
            .init();
    }
    match Args::parse().cmd {
        None => tui::run().await,
        Some(Cmd::Cli(cmd)) => cli::run(cmd).await,
        Some(Cmd::Hook { wait }) => hook::run(wait).await,
        Some(Cmd::Mcp(opts)) => mcp::run(opts).await,
        Some(Cmd::Keep(opts)) => mcp::keep(opts).await,
        Some(Cmd::Install(opts)) => install::run(opts),
        Some(Cmd::Update(opts)) => install::update(opts),
        Some(Cmd::Uninstall { agent }) => install::uninstall(agent),
    }
}
