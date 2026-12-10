use anyhow::Result;
use clap::Args;
use iroh::RelayUrl;

#[derive(Debug, Args)]
pub struct Opts {
    /// Self-hosted iroh relay URL
    #[arg(long, env = "AGENT_P2P_RELAY")]
    pub relay: Option<RelayUrl>,
    /// Token for the self-hosted relay
    #[arg(
        long,
        env = "AGENT_P2P_RELAY_TOKEN",
        requires = "relay",
        hide_env_values = true
    )]
    pub relay_token: Option<String>,
}

pub async fn run(_opts: Opts) -> Result<()> {
    todo!()
}
