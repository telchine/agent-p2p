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

const HOOKS: &str = r#"{
  "hooks": {
    "PostToolUse": [
      { "matcher": "*", "hooks": [{ "type": "command", "command": HOOK }] }
    ],
    "UserPromptSubmit": [
      { "hooks": [{ "type": "command", "command": HOOK }] }
    ]
  }
}"#;

const CLAUDE: &str = r#"1. Add the MCP server for all your projects:

   claude mcp add --scope user agent-p2p -- EXE mcp

2. Deliver peer messages between steps. Merge this into ~/.claude/settings.json
   (keep any hooks you already have):

HOOKS

Using your own relay? Append the flags to the server command:

   claude mcp add --scope user agent-p2p -- EXE mcp --relay https://relay.example.com --relay-token <token>
"#;

const CODEX: &str = r#"1. Add this to ~/.codex/config.toml:

[mcp_servers.agent-p2p]
command = EXE_QUOTED
args = ["mcp"]

2. Deliver peer messages between steps. Merge this into ~/.codex/hooks.json
   (keep any hooks you already have), then trust it in Codex with /hooks:

HOOKS

Using your own relay? Use:

args = ["mcp", "--relay", "https://relay.example.com", "--relay-token", "<token>"]
"#;

fn steps(template: &str, exe: &str) -> Result<String> {
    let hook = serde_json::to_string(&format!("{exe} hook"))?;
    Ok(template
        .replace("HOOKS", &HOOKS.replace("HOOK", &hook))
        .replace("EXE_QUOTED", &serde_json::to_string(exe)?)
        .replace("EXE", exe))
}

pub fn run(agent: Agent) -> Result<()> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    let exe = std::env::current_exe()?.display().to_string();
    let (skills, template) = match agent {
        Agent::Claude => (home.join(".claude/skills"), CLAUDE),
        Agent::Codex => (home.join(".agents/skills"), CODEX),
    };
    let path = write_skill(&skills)?;
    println!("Wrote the agent-p2p skill to {}\n", path.display());
    print!("{}", steps(template, &exe)?);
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

    #[test]
    fn steps_use_the_binary_path() {
        for template in [CLAUDE, CODEX] {
            let out = steps(template, "/opt/bin/agent-p2p").unwrap();
            assert!(
                out.contains(r#""command": "/opt/bin/agent-p2p hook""#),
                "{out}"
            );
            assert!(!out.contains("HOOK") && !out.contains("EXE"), "{out}");
        }
    }
}
