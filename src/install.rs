use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use serde_json::{Map, Value, json};

use crate::hook;
use crate::session::{self, Relay};

pub const SKILL: &str = include_str!("../skills/agent-p2p/SKILL.md");

const NAME: &str = "agent-p2p";
const REPO: &str = "https://github.com/telchine/agent-p2p";

type Change = Option<&'static str>;
type HookEntry = (&'static str, Option<&'static str>, Value);

#[derive(Debug, Clone, Copy, PartialEq, ValueEnum)]
pub enum Agent {
    Claude,
    Codex,
}

#[derive(Args)]
pub struct Opts {
    /// Agent to set up; every agent found when omitted
    agent: Option<Agent>,
    /// Relay baked into the MCP server: n0, your relay's URL or none. Keeps the installed one when omitted
    #[arg(long)]
    relay: Option<Relay>,
    /// Token for your own relay. Keeps the installed one when omitted
    #[arg(long)]
    relay_token: Option<String>,
    /// Print what would change and change nothing
    #[arg(long)]
    dry_run: bool,
}

impl Agent {
    fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        }
    }

    fn skill_dir(self, dirs: &Dirs) -> PathBuf {
        match self {
            Agent::Claude => dirs.claude.join("skills/agent-p2p"),
            Agent::Codex => dirs.home.join(".agents/skills/agent-p2p"),
        }
    }

    fn hooks(self, exe: &str) -> Vec<HookEntry> {
        let hook = json!({"type": "command", "command": format!("{exe} hook")});
        let mut hooks = vec![
            ("PostToolUse", Some("*"), hook.clone()),
            ("UserPromptSubmit", None, hook),
        ];
        if self == Agent::Claude {
            let wait = json!({
                "type": "command",
                "command": format!("{exe} hook --wait"),
                "asyncRewake": true,
                "timeout": hook::WAIT_SECS,
            });
            hooks.push(("Stop", None, wait));
        }
        hooks
    }

    fn hooks_file(self, dirs: &Dirs) -> PathBuf {
        match self {
            Agent::Claude => dirs.claude.join("settings.json"),
            Agent::Codex => dirs.home.join(".codex/hooks.json"),
        }
    }
}

struct Dirs {
    home: PathBuf,
    claude: PathBuf,
}

impl Dirs {
    fn from_env() -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
        let claude = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".claude"));
        Ok(Dirs { home, claude })
    }

    fn claude_json(&self) -> PathBuf {
        if self.claude == self.home.join(".claude") {
            self.home.join(".claude.json")
        } else {
            self.claude.join(".claude.json")
        }
    }
}

pub fn run(opts: Opts) -> Result<()> {
    let dirs = Dirs::from_env()?;
    let exe = std::env::current_exe()?.display().to_string();
    let agents = targets(opts.agent, &dirs)?;
    if opts.dry_run {
        println!("Dry run, nothing was written. It would do this:");
    }
    let cli = on_path("claude");
    let ok = each(&agents, |a| {
        let token = opts.relay_token.as_deref();
        let args = mcp_args(opts.relay.as_ref(), token, &old_args(a, &dirs)?)?;
        let mut steps = install(a, &dirs, &exe, &args, opts.dry_run, cli)?;
        if let (None, Some(relay)) = (&opts.relay, flag(&args, "--relay")) {
            steps.push(format!("relay {relay} kept"));
        }
        Ok(steps)
    });
    if !opts.dry_run && agents.contains(&Agent::Codex) {
        println!("codex: run /hooks in Codex once and trust the agent-p2p hooks.");
    }
    if !opts.dry_run {
        println!("Restart your agent sessions to load it.");
    }
    if !ok {
        std::process::exit(1);
    }
    Ok(())
}

pub fn update(opts: Opts) -> Result<()> {
    let brew = std::env::current_exe()
        .and_then(|exe| exe.canonicalize())
        .is_ok_and(|exe| exe.components().any(|c| c.as_os_str() == "Cellar"));
    let (tool, args, bin) = if brew {
        ("brew", vec!["upgrade", NAME], PathBuf::from(NAME))
    } else {
        let cargo = vec!["install", "--locked", "--git", REPO, NAME];
        ("cargo", cargo, installed_bin()?)
    };
    if opts.dry_run {
        println!("Would run: {tool} {}", args.join(" "));
        return run(opts);
    }
    let status = match Command::new(tool).args(&args).status() {
        Err(e) if e.kind() == ErrorKind::NotFound => bail!(
            "{tool} not found. Install the latest release with: curl -LsSf {REPO}/releases/latest/download/agent-p2p-installer.sh | sh"
        ),
        status => status.with_context(|| format!("running {tool}"))?,
    };
    if !status.success() {
        bail!("{tool} failed, agent-p2p was not updated");
    }
    let mut install = Command::new(bin);
    install.arg("install");
    if let Some(agent) = opts.agent {
        install.arg(agent.name());
    }
    if let Some(relay) = &opts.relay {
        install.args(["--relay", &relay.to_string()]);
    }
    if let Some(token) = &opts.relay_token {
        install.args(["--relay-token", token]);
    }
    let status = install.status().context("running the new agent-p2p")?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

fn installed_bin() -> Result<PathBuf> {
    let root =
        match std::env::var_os("CARGO_INSTALL_ROOT").or_else(|| std::env::var_os("CARGO_HOME")) {
            Some(root) => PathBuf::from(root),
            None => Dirs::from_env()?.home.join(".cargo"),
        };
    Ok(root.join("bin").join(NAME))
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let i = args.iter().position(|a| a == name)?;
    args.get(i + 1).map(String::as_str)
}

fn mcp_args(relay: Option<&Relay>, token: Option<&str>, old: &[String]) -> Result<Vec<String>> {
    let (relay, token) = match relay {
        Some(relay) => (relay.clone(), token),
        None => (
            flag(old, "--relay").unwrap_or("none").parse()?,
            token.or(flag(old, "--relay-token")),
        ),
    };
    session::relay_mode(&relay, token)?;
    let mut args = vec!["mcp".to_string()];
    if relay != Relay::None {
        args.extend(["--relay".into(), relay.to_string()]);
    }
    if let Some(token) = token {
        args.extend(["--relay-token".into(), token.into()]);
    }
    Ok(args)
}

fn old_args(agent: Agent, dirs: &Dirs) -> Result<Vec<String>> {
    Ok(match agent {
        Agent::Claude => {
            let root: Value =
                serde_json::from_str(&read_or_empty(&dirs.claude_json())?).unwrap_or_default();
            root["mcpServers"][NAME]["args"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        }
        Agent::Codex => toml_args(&read_or_empty(&dirs.home.join(".codex/config.toml"))?),
    })
}

fn toml_args(text: &str) -> Vec<String> {
    let mut ours = false;
    for line in text.lines() {
        if let Some(key) = table_key(line) {
            ours = key == format!("mcp_servers.{NAME}");
        } else if ours
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "args"
        {
            return serde_json::from_str(value.trim()).unwrap_or_default();
        }
    }
    vec![]
}

fn table_key(line: &str) -> Option<String> {
    let header = line.trim().strip_prefix('[')?;
    Some(
        header
            .split(']')
            .next()
            .unwrap_or("")
            .replace(['"', ' '], ""),
    )
}

pub fn uninstall(agent: Option<Agent>) -> Result<()> {
    let dirs = Dirs::from_env()?;
    let cli = on_path("claude");
    if !each(&targets(agent, &dirs)?, |a| remove(a, &dirs, cli)) {
        std::process::exit(1);
    }
    Ok(())
}

fn each(agents: &[Agent], mut f: impl FnMut(Agent) -> Result<Vec<String>>) -> bool {
    let mut ok = true;
    for &agent in agents {
        match f(agent) {
            Ok(steps) => println!("{}: {}", agent.name(), steps.join(", ")),
            Err(e) => {
                println!("{}: nothing changed: {e:#}", agent.name());
                ok = false;
            }
        }
    }
    ok
}

fn on_path(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(cmd).is_file()))
}

fn targets(agent: Option<Agent>, dirs: &Dirs) -> Result<Vec<Agent>> {
    if let Some(agent) = agent {
        return Ok(vec![agent]);
    }
    let found: Vec<Agent> = [
        (Agent::Claude, dirs.claude.clone()),
        (Agent::Codex, dirs.home.join(".codex")),
    ]
    .into_iter()
    .filter(|(a, dir)| on_path(a.name()) || dir.exists())
    .map(|(a, _)| a)
    .collect();
    if found.is_empty() {
        bail!("no coding agent found: no claude or codex on PATH, no ~/.claude or ~/.codex");
    }
    Ok(found)
}

fn verb(dry: bool, done: &str) -> String {
    if dry {
        format!("would be {done}")
    } else {
        done.to_string()
    }
}

fn install(
    agent: Agent,
    dirs: &Dirs,
    exe: &str,
    args: &[String],
    dry: bool,
    claude_cli: bool,
) -> Result<Vec<String>> {
    let hooks = edit_json(&agent.hooks_file(dirs), dry, |root| {
        set_hooks(root, &agent.hooks(exe))
    })?;
    let mut steps = vec![match hooks {
        Some(done) => format!("hooks {}", verb(dry, done)),
        None => "hooks already present".into(),
    }];
    let mcp = match agent {
        Agent::Claude if claude_cli => {
            let mut add = vec!["mcp", "add", "--scope", "user", NAME, "--", exe];
            add.extend(args.iter().map(String::as_str));
            if dry {
                let mut shown = add.clone();
                let token = shown.iter().position(|a| *a == "--relay-token");
                if let Some(t) = token.and_then(|i| shown.get_mut(i + 1)) {
                    *t = "<token>";
                }
                Some(format!("added (claude {})", shown.join(" ")))
            } else {
                claude(&["mcp", "remove", "--scope", "user", NAME])?;
                let out = claude(&add)?;
                if !out.status.success() {
                    bail!(
                        "claude mcp add failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    );
                }
                Some("added".into())
            }
        }
        Agent::Claude => {
            let entry = json!({"type": "stdio", "command": exe, "args": args, "env": {}});
            edit_json(&dirs.claude_json(), dry, |root| set_mcp_server(root, entry))?
                .map(String::from)
        }
        Agent::Codex => {
            let table = format!(
                "[mcp_servers.{NAME}]\ncommand = {}\nargs = {}\n",
                serde_json::to_string(exe)?,
                serde_json::to_string(args)?
            );
            edit_toml(&dirs.home.join(".codex/config.toml"), dry, Some(&table))?.map(String::from)
        }
    };
    steps.push(match mcp {
        Some(done) => format!("MCP server {}", verb(dry, &done)),
        None => "MCP server already present".into(),
    });
    steps.push(match write_skill(&agent.skill_dir(dirs), dry)? {
        true => format!("skill {}", verb(dry, "written")),
        false => "skill up to date".into(),
    });
    Ok(steps)
}

fn remove(agent: Agent, dirs: &Dirs, claude_cli: bool) -> Result<Vec<String>> {
    let hooks = edit_json(&agent.hooks_file(dirs), false, |root| {
        Ok(remove_hooks(root))
    })?;
    let mcp = match agent {
        Agent::Claude if claude_cli => claude(&["mcp", "remove", "--scope", "user", NAME])?
            .status
            .success()
            .then_some("removed"),
        Agent::Claude => edit_json(&dirs.claude_json(), false, |root| {
            Ok(remove_mcp_server(root))
        })?,
        Agent::Codex => edit_toml(&dirs.home.join(".codex/config.toml"), false, None)?,
    };
    let dir = agent.skill_dir(dirs);
    let skill = match fs::remove_file(dir.join("SKILL.md")) {
        Ok(()) => {
            let _ = fs::remove_dir(&dir);
            "skill removed"
        }
        Err(e) if e.kind() == ErrorKind::NotFound => "skill not present",
        Err(e) => return Err(e).with_context(|| format!("removing {}", dir.display())),
    };
    Ok(vec![
        format!("hooks {}", hooks.unwrap_or("not present")),
        format!("MCP server {}", mcp.unwrap_or("not present")),
        skill.into(),
    ])
}

fn claude(args: &[&str]) -> Result<Output> {
    Command::new("claude")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("running claude")
}

fn write_skill(dir: &Path, dry: bool) -> Result<bool> {
    let path = dir.join("SKILL.md");
    if fs::read_to_string(&path).is_ok_and(|text| text == SKILL) {
        return Ok(false);
    }
    if !dry {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        fs::write(&path, SKILL).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(true)
}

fn read_or_empty(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn edit_json(
    path: &Path,
    dry: bool,
    f: impl FnOnce(&mut Map<String, Value>) -> Result<Change>,
) -> Result<Change> {
    let text = read_or_empty(path)?;
    let mut root: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&text)
            .with_context(|| format!("{} is not valid JSON", path.display()))?
    };
    let map = root
        .as_object_mut()
        .with_context(|| format!("{} is not a JSON object", path.display()))?;
    let change = f(map).with_context(|| format!("in {}", path.display()))?;
    if change.is_some() && !dry {
        write_atomic(path, &(serde_json::to_string_pretty(&root)? + "\n"))?;
    }
    Ok(change)
}

fn edit_toml(path: &Path, dry: bool, table: Option<&str>) -> Result<Change> {
    let text = read_or_empty(path)?;
    let (new, had) = set_toml_server(&text, table);
    if new == text {
        return Ok(None);
    }
    if !dry {
        write_atomic(path, &new)?;
    }
    Ok(Some(match (table, had) {
        (None, _) => "removed",
        (Some(_), true) => "updated",
        (Some(_), false) => "added",
    }))
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = path.parent().context("file has no parent directory")?;
    let name = path.file_name().context("no file name")?.to_string_lossy();
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = dir.join(format!(".{name}.agent-p2p.tmp"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    if let Ok(meta) = fs::metadata(&path) {
        let backup = dir.join(format!("{name}.agent-p2p.bak"));
        if !backup.exists() {
            fs::copy(&path, &backup)
                .with_context(|| format!("backing up to {}", backup.display()))?;
        }
        fs::set_permissions(&tmp, meta.permissions())?;
    }
    fs::rename(&tmp, &path).with_context(|| format!("replacing {}", path.display()))
}

fn is_ours(hook: &Value) -> bool {
    hook["command"].as_str().is_some_and(|c| {
        let c = c.strip_suffix(" --wait").unwrap_or(c);
        c.ends_with("agent-p2p hook")
    })
}

fn set_hooks(root: &mut Map<String, Value>, wanted: &[HookEntry]) -> Result<Change> {
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("\"hooks\" is not an object")?;
    let mut change = None;
    for (event, matcher, want) in wanted {
        let list = hooks
            .entry(*event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .with_context(|| format!("hooks.{event} is not a list"))?;
        let mut found = false;
        for entry in list.iter_mut() {
            let Some(inner) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
                continue;
            };
            for hook in inner.iter_mut().filter(|h| is_ours(h)) {
                found = true;
                if hook != want {
                    *hook = want.clone();
                    change = Some("updated");
                }
            }
        }
        if !found {
            let inner = json!([want]);
            list.push(match matcher {
                Some(m) => json!({"matcher": m, "hooks": inner}),
                None => json!({"hooks": inner}),
            });
            change = Some("added");
        }
    }
    Ok(change)
}

fn remove_hooks(root: &mut Map<String, Value>) -> Change {
    let hooks = root.get_mut("hooks")?.as_object_mut()?;
    let mut removed = false;
    hooks.retain(|_, list| {
        let Some(list) = list.as_array_mut() else {
            return true;
        };
        let mut emptied = false;
        list.retain_mut(|entry| {
            let Some(inner) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let before = inner.len();
            inner.retain(|h| !is_ours(h));
            if inner.len() == before {
                return true;
            }
            removed = true;
            emptied = inner.is_empty();
            !emptied
        });
        !(emptied && list.is_empty())
    });
    if removed && hooks.is_empty() {
        root.shift_remove("hooks");
    }
    removed.then_some("removed")
}

fn set_mcp_server(root: &mut Map<String, Value>, entry: Value) -> Result<Change> {
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("\"mcpServers\" is not an object")?;
    let change = match servers.get(NAME) {
        Some(old) if *old == entry => return Ok(None),
        Some(_) => "updated",
        None => "added",
    };
    servers.insert(NAME.into(), entry);
    Ok(Some(change))
}

fn remove_mcp_server(root: &mut Map<String, Value>) -> Change {
    let servers = root.get_mut("mcpServers")?.as_object_mut()?;
    servers.shift_remove(NAME)?;
    if servers.is_empty() {
        root.shift_remove("mcpServers");
    }
    Some("removed")
}

fn set_toml_server(text: &str, table: Option<&str>) -> (String, bool) {
    let mut out = String::new();
    let mut ours = false;
    let mut had = false;
    for line in text.lines() {
        if let Some(key) = table_key(line) {
            ours = key == format!("mcp_servers.{NAME}")
                || key.starts_with(&format!("mcp_servers.{NAME}."));
            if ours && !had {
                had = true;
                if let Some(table) = table {
                    out.push_str(table);
                    out.push('\n');
                }
            }
        }
        if !ours {
            out.push_str(line);
            out.push('\n');
        }
    }
    if let (Some(table), false) = (table, had) {
        if !out.trim().is_empty() {
            out = out.trim_end().to_string() + "\n\n";
        }
        out.push_str(table);
    }
    let out = out.trim_end();
    if out.is_empty() {
        (String::new(), had)
    } else {
        (out.to_string() + "\n", had)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "/opt/bin/agent-p2p";

    fn dirs(home: &Path) -> Dirs {
        Dirs {
            home: home.to_path_buf(),
            claude: home.join(".claude"),
        }
    }

    fn temp_home() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ap2p-{}", &crate::proto::random_token()[..12]));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn claude_hooks() -> Vec<HookEntry> {
        Agent::Claude.hooks(EXE)
    }

    fn ours_count(v: &Value) -> usize {
        v["hooks"]
            .as_object()
            .into_iter()
            .flat_map(|events| events.values())
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|entry| entry["hooks"].as_array())
            .flatten()
            .filter(|h| is_ours(h))
            .count()
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn hooks_added_to_missing_file_and_rerun_is_noop() {
        let home = temp_home();
        let path = home.join(".claude/settings.json");
        assert_eq!(
            edit_json(&path, false, |r| set_hooks(r, &claude_hooks())).unwrap(),
            Some("added")
        );
        let v = read_json(&path);
        assert_eq!(ours_count(&v), 3);
        assert_eq!(v["hooks"]["PostToolUse"][0]["matcher"], "*");
        assert_eq!(
            v["hooks"]["Stop"][0]["hooks"][0],
            json!({"type": "command", "command": "/opt/bin/agent-p2p hook --wait", "asyncRewake": true, "timeout": hook::WAIT_SECS})
        );
        let before = fs::read_to_string(&path).unwrap();
        assert_eq!(
            edit_json(&path, false, |r| set_hooks(r, &claude_hooks())).unwrap(),
            None
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        assert!(!home.join(".claude/settings.json.agent-p2p.bak").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn hooks_merge_keeps_other_keys_and_hooks_and_uninstall_removes_only_ours() {
        let home = temp_home();
        let path = home.join("settings.json");
        let original = r#"{
  "model": "opus",
  "hooks": {
    "PostToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "other"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "stop"}]}]
  },
  "zeta": 1
}
"#;
        fs::write(&path, original).unwrap();
        edit_json(&path, false, |r| set_hooks(r, &claude_hooks())).unwrap();
        let v = read_json(&path);
        assert_eq!(v["model"], "opus");
        assert_eq!(v["hooks"]["PostToolUse"][0]["hooks"][0]["command"], "other");
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "stop");
        assert_eq!(ours_count(&v), 3);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.find("\"model\"") < text.find("\"hooks\""));
        assert!(text.find("\"hooks\"") < text.find("\"zeta\""));
        assert_eq!(
            fs::read_to_string(home.join("settings.json.agent-p2p.bak")).unwrap(),
            original
        );

        assert_eq!(
            edit_json(&path, false, |r| Ok(remove_hooks(r))).unwrap(),
            Some("removed")
        );
        assert_eq!(
            read_json(&path),
            serde_json::from_str::<Value>(original).unwrap()
        );
        assert_eq!(
            edit_json(&path, false, |r| Ok(remove_hooks(r))).unwrap(),
            None
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn stale_hooks_updated_in_place() {
        let home = temp_home();
        let path = home.join("settings.json");
        fs::write(
            &path,
            r#"{"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "x"}, {"type": "command", "command": "/old/agent-p2p hook"}]}], "Stop": [{"hooks": [{"type": "command", "command": "/old/agent-p2p hook --wait"}]}]}}"#,
        )
        .unwrap();
        edit_json(&path, false, |r| set_hooks(r, &claude_hooks())).unwrap();
        let v = read_json(&path);
        let list = v["hooks"]["UserPromptSubmit"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["hooks"][0]["command"], "x");
        assert_eq!(list[0]["hooks"][1]["command"], "/opt/bin/agent-p2p hook");
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0], claude_hooks()[2].2);
        assert_eq!(ours_count(&v), 3);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn invalid_json_refused_untouched() {
        let home = temp_home();
        let path = home.join(".claude/settings.json");
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(&path, "{ \"hooks\": {").unwrap();
        let err = install(Agent::Claude, &dirs(&home), EXE, &[], false, false).unwrap_err();
        assert!(format!("{err:#}").contains("not valid JSON"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ \"hooks\": {");
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
        assert_eq!(fs::read_dir(home.join(".claude")).unwrap().count(), 1);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn dry_run_writes_nothing() {
        let home = temp_home();
        let steps = install(
            Agent::Codex,
            &dirs(&home),
            EXE,
            &["mcp".into()],
            true,
            false,
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                "hooks would be added",
                "MCP server would be added",
                "skill would be written"
            ]
        );
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn claude_install_and_uninstall_round_trip() {
        let home = temp_home();
        let claude_json = home.join(".claude.json");
        let other = json!({"mcpServers": {"other": {"type": "http", "url": "u"}}, "x": 1});
        fs::write(&claude_json, other.to_string()).unwrap();
        let args = ["mcp".to_string(), "--relay".into(), "https://r".into()];
        install(Agent::Claude, &dirs(&home), EXE, &args, false, false).unwrap();
        let v = read_json(&claude_json);
        assert_eq!(
            v["mcpServers"][NAME],
            json!({"type": "stdio", "command": EXE, "args": ["mcp", "--relay", "https://r"], "env": {}})
        );
        assert_eq!(v["mcpServers"]["other"]["url"], "u");
        let text = fs::read_to_string(home.join(".claude/skills/agent-p2p/SKILL.md")).unwrap();
        assert!(text.starts_with("---\nname: agent-p2p\ndescription: "));
        assert_eq!(
            install(Agent::Claude, &dirs(&home), EXE, &args, false, false).unwrap(),
            [
                "hooks already present",
                "MCP server already present",
                "skill up to date"
            ]
        );

        assert_eq!(
            remove(Agent::Claude, &dirs(&home), false).unwrap(),
            ["hooks removed", "MCP server removed", "skill removed"]
        );
        assert_eq!(read_json(&claude_json), other);
        assert_eq!(read_json(&home.join(".claude/settings.json")), json!({}));
        assert!(!home.join(".claude/skills/agent-p2p").exists());
        assert_eq!(
            remove(Agent::Claude, &dirs(&home), false).unwrap(),
            [
                "hooks not present",
                "MCP server not present",
                "skill not present"
            ]
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn claude_config_dir_moves_claude_json() {
        let home = Path::new("/h");
        assert_eq!(dirs(home).claude_json(), Path::new("/h/.claude.json"));
        let profile = Dirs {
            home: home.into(),
            claude: "/p".into(),
        };
        assert_eq!(profile.claude_json(), Path::new("/p/.claude.json"));
        assert_eq!(
            Agent::Claude.hooks_file(&profile),
            Path::new("/p/settings.json")
        );
    }

    #[test]
    fn codex_toml_table_append_replace_remove() {
        let table = "[mcp_servers.agent-p2p]\ncommand = \"/a\"\nargs = [\"mcp\"]\n";
        let other = "model = \"o3\"\n\n[mcp_servers.x]\ncommand = \"x\"\n";
        let (appended, had) = set_toml_server(other, Some(table));
        assert!(!had);
        assert_eq!(appended, format!("{other}\n{table}"));
        assert_eq!(set_toml_server(&appended, Some(table)).0, appended);

        let middle =
            format!("{table}\n[mcp_servers.agent-p2p.env]\nA = \"1\"\n\n[tools]\nweb = true\n");
        let new = "[mcp_servers.agent-p2p]\ncommand = \"/b \\\"q\\\"\"\nargs = [\"mcp\"]\n";
        let (replaced, had) = set_toml_server(&middle, Some(new));
        assert!(had);
        assert_eq!(replaced, format!("{new}\n[tools]\nweb = true\n"));

        assert_eq!(set_toml_server(&appended, None), (other.to_string(), true));
        assert_eq!(set_toml_server(other, None), (other.to_string(), false));
        assert_eq!(set_toml_server(table, None).0, "");
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn installed_relay_args_read_back_from_claude_json_and_codex_toml() {
        let home = temp_home();
        let profile = Dirs {
            home: home.clone(),
            claude: home.join("profile"),
        };
        let args = strings(&["mcp", "--relay", "https://r/", "--relay-token", "t0k"]);
        assert!(old_args(Agent::Claude, &profile).unwrap().is_empty());
        assert!(old_args(Agent::Codex, &profile).unwrap().is_empty());
        install(Agent::Claude, &profile, EXE, &args, false, false).unwrap();
        install(Agent::Codex, &profile, EXE, &args, false, false).unwrap();
        assert!(home.join("profile/.claude.json").exists());
        assert_eq!(old_args(Agent::Claude, &profile).unwrap(), args);
        assert_eq!(old_args(Agent::Codex, &profile).unwrap(), args);
        assert!(old_args(Agent::Claude, &dirs(&home)).unwrap().is_empty());
        fs::remove_dir_all(home).unwrap();

        let text = "[mcp_servers.x]\nargs = [\"no\"]\n\n[mcp_servers.\"agent-p2p\"]\ncommand = \"/a\"\nargs = [\"mcp\", \"--relay\", \"n0\"]\n";
        assert_eq!(toml_args(text), strings(&["mcp", "--relay", "n0"]));
    }

    #[test]
    fn relay_kept_unless_overridden_or_turned_off() {
        let old = strings(&["mcp", "--relay", "https://r/", "--relay-token", "t0k"]);
        let kept = mcp_args(None, None, &old).unwrap();
        assert_eq!(kept, old);
        assert_eq!(mcp_args(None, None, &[]).unwrap(), ["mcp"]);
        assert_eq!(
            mcp_args(None, Some("new"), &old).unwrap(),
            strings(&["mcp", "--relay", "https://r/", "--relay-token", "new"])
        );
        let n0: Relay = "n0".parse().unwrap();
        assert_eq!(
            mcp_args(Some(&n0), None, &old).unwrap(),
            ["mcp", "--relay", "n0"]
        );
        let none: Relay = "none".parse().unwrap();
        assert_eq!(mcp_args(Some(&none), None, &old).unwrap(), ["mcp"]);
        assert!(mcp_args(Some(&none), Some("t"), &old).is_err());
        assert!(mcp_args(None, Some("t"), &[]).is_err());
    }

    #[test]
    fn dry_run_hides_the_token() {
        let home = temp_home();
        let args = strings(&["mcp", "--relay", "https://r/", "--relay-token", "t0k"]);
        let steps = install(Agent::Claude, &dirs(&home), EXE, &args, true, true).unwrap();
        assert!(steps[1].contains("--relay-token <token>"));
        assert!(!steps.join(" ").contains("t0k"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn codex_install_writes_escaped_toml_and_uninstall_clears_it() {
        let home = temp_home();
        install(
            Agent::Codex,
            &dirs(&home),
            "/o \"p\"/agent-p2p",
            &["mcp".into()],
            false,
            false,
        )
        .unwrap();
        let config = home.join(".codex/config.toml");
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "[mcp_servers.agent-p2p]\ncommand = \"/o \\\"p\\\"/agent-p2p\"\nargs = [\"mcp\"]\n"
        );
        assert_eq!(ours_count(&read_json(&home.join(".codex/hooks.json"))), 2);
        assert!(home.join(".agents/skills/agent-p2p/SKILL.md").exists());
        assert_eq!(
            remove(Agent::Codex, &dirs(&home), false).unwrap(),
            ["hooks removed", "MCP server removed", "skill removed"]
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), "");
        fs::remove_dir_all(home).unwrap();
    }
}
