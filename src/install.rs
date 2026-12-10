use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::ValueEnum;

pub const SKILL: &str = include_str!("../skills/agent-p2p/SKILL.md");

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Agent {
    Claude,
    Codex,
}

const CLAUDE: &str = r#"1. Add the MCP server for all your projects:

   claude mcp add --scope user agent-p2p -- agent-p2p mcp

2. Deliver peer messages between steps. Merge this into ~/.claude/settings.json
   (keep any hooks you already have):

{
  "hooks": {
    "PostToolUse": [
      { "matcher": "*", "hooks": [{ "type": "command", "command": "agent-p2p hook" }] }
    ],
    "UserPromptSubmit": [
      { "hooks": [{ "type": "command", "command": "agent-p2p hook" }] }
    ]
  }
}

Using your own relay? Append the flags to the server command:

   claude mcp add --scope user agent-p2p -- agent-p2p mcp --relay https://relay.example.com --relay-token <token>
"#;

const CODEX: &str = r#"Add this to ~/.codex/config.toml:

[mcp_servers.agent-p2p]
command = "agent-p2p"
args = ["mcp"]

Codex has no hook, so the agent checks p2p_inbox itself.

Using your own relay? Use:

args = ["mcp", "--relay", "https://relay.example.com", "--relay-token", "<token>"]
"#;

pub fn run(agent: Agent) -> Result<()> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    let (skills, steps) = match agent {
        Agent::Claude => (home.join(".claude/skills"), CLAUDE),
        Agent::Codex => (home.join(".agents/skills"), CODEX),
    };
    let path = write_skill(&skills)?;
    println!("Wrote the agent-p2p skill to {}\n", path.display());
    print!("{steps}");
    Ok(())
}

pub fn write_skill(skills_dir: &Path) -> Result<PathBuf> {
    let dir = skills_dir.join("agent-p2p");
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join("SKILL.md");
    fs::write(&path, SKILL).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_written_with_frontmatter() {
        let dir = std::env::temp_dir().join(&crate::proto::random_token()[..12]);
        let path = write_skill(&dir).unwrap();
        assert_eq!(path, dir.join("agent-p2p/SKILL.md"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("---\nname: agent-p2p\ndescription: "));
        assert!(text.contains("agent-p2p://join/"));
        write_skill(&dir).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
