use anyhow::Result;
use clap::ValueEnum;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Agent {
    Claude,
    Codex,
}

pub fn run(_agent: Agent) -> Result<()> {
    todo!()
}
