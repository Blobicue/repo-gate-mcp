//! Prints ready-to-paste MCP setup for each supported client.

use crate::json::Json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    /// `{"mcpServers": {...}}`, which most clients share.
    McpServers,
    ClaudeCommand,
    CodexCommand,
    CopilotCommand,
    OpenCode,
    Crush,
    Zed,
    HermesYaml,
    DeepSeekYaml,
}

pub struct Client {
    pub name: &'static str,
    format: Format,
    next_step: &'static str,
}

impl Client {
    /// What to do with the output. Printed to stderr so stdout stays pasteable.
    pub fn next_step(&self, windows: bool) -> &'static str {
        if windows && self.name == "hermes" {
            return "Merge into %LOCALAPPDATA%\\hermes\\config.yaml, or config.yaml in HERMES_HOME if you set it (keep one mcp_servers: line):";
        }
        self.next_step
    }
}

const fn client(name: &'static str, format: Format, next_step: &'static str) -> Client {
    Client {
        name,
        format,
        next_step,
    }
}

const RUN: &str = "Run this command:";

/// The first entry is the default.
pub const CLIENTS: &[Client] = &[
    client(
        "antigravity",
        Format::McpServers,
        "Merge into your client's MCP config (Antigravity: ~/.gemini/config/mcp_config.json):",
    ),
    client("claude", Format::ClaudeCommand, RUN),
    client(
        "claude-desktop",
        Format::McpServers,
        "Merge into claude_desktop_config.json (Settings > Developer > Edit Config):",
    ),
    client("codex", Format::CodexCommand, RUN),
    client(
        "copilot",
        Format::CopilotCommand,
        "Run this command (GitHub Copilot CLI; VS Code's Copilot harness reads the same config):",
    ),
    client(
        "gemini",
        Format::McpServers,
        "Merge into ~/.gemini/settings.json:",
    ),
    client(
        "cursor",
        Format::McpServers,
        "Merge into ~/.cursor/mcp.json:",
    ),
    client(
        "opencode",
        Format::OpenCode,
        "Merge into ~/.config/opencode/opencode.json:",
    ),
    client(
        "cline",
        Format::McpServers,
        "Merge into Cline's MCP settings (MCP Servers > Configure > Configure MCP Servers):",
    ),
    client(
        "crush",
        Format::Crush,
        "Merge into ~/.config/crush/crush.json (the config folder, not the data folder):",
    ),
    client(
        "zed",
        Format::Zed,
        "Merge into Zed's settings.json (command palette: zed: open settings file):",
    ),
    client(
        "qwen",
        Format::McpServers,
        "Merge into ~/.qwen/settings.json:",
    ),
    client(
        "kimi",
        Format::McpServers,
        "Merge into ~/.kimi-code/mcp.json (the older kimi-cli uses ~/.kimi/mcp.json):",
    ),
    client(
        "minimax",
        Format::McpServers,
        "Paste into MCP Servers > JSON mode, or merge into ~/.minimax/mcp.json:",
    ),
    client(
        "zcode",
        Format::McpServers,
        "Paste into Settings > MCP Servers > New > JSON:",
    ),
    client(
        "deepseek",
        Format::DeepSeekYaml,
        "Add to ~/.dsh/cordis.patch.yml (DeepSeek Harness is a preview, so this may change):",
    ),
    client(
        "hermes",
        Format::HermesYaml,
        "Merge into ~/.hermes/config.yaml, or config.yaml in HERMES_HOME if you set it (keep one mcp_servers: line):",
    ),
];

pub fn client_names() -> String {
    CLIENTS
        .iter()
        .map(|c| c.name)
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn find_client(name: &str) -> Result<&'static Client, String> {
    CLIENTS
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| {
            format!(
                "unsupported --client '{}' (use one of: {})",
                name,
                client_names()
            )
        })
}

pub struct ServerEntry {
    pub name: &'static str,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// `powershell` selects the quoting for clients that are set up with a command.
pub fn render(client: &Client, entry: &ServerEntry, powershell: bool) -> String {
    match client.format {
        Format::McpServers => {
            let server = Json::obj([
                ("command", Json::Str(entry.command.clone())),
                ("args", Json::Array(strings(&entry.args))),
                ("env", env_json(entry)),
            ]);
            nest(&["mcpServers", entry.name], server).to_pretty_string()
        }
        Format::Zed => {
            let server = Json::obj([
                ("command", Json::Str(entry.command.clone())),
                ("args", Json::Array(strings(&entry.args))),
                ("env", env_json(entry)),
            ]);
            nest(&["context_servers", entry.name], server).to_pretty_string()
        }
        Format::Crush => {
            let server = Json::obj([
                ("type", Json::Str("stdio".into())),
                ("command", Json::Str(entry.command.clone())),
                ("args", Json::Array(strings(&entry.args))),
                ("env", env_json(entry)),
            ]);
            nest(&["mcp", entry.name], server).to_pretty_string()
        }
        Format::OpenCode => {
            let mut command = vec![Json::Str(entry.command.clone())];
            command.extend(strings(&entry.args));
            let server = Json::obj([
                ("type", Json::Str("local".into())),
                ("command", Json::Array(command)),
                ("environment", env_json(entry)),
            ]);
            nest(&["mcp", "servers", entry.name], server).to_pretty_string()
        }
        Format::ClaudeCommand => command_line(
            &["claude", "mcp", "add", "--scope", "user", entry.name],
            "-e",
            entry,
            powershell,
        ),
        Format::CodexCommand => command_line(
            &["codex", "mcp", "add", entry.name],
            "--env",
            entry,
            powershell,
        ),
        Format::CopilotCommand => command_line(
            &["copilot", "mcp", "add", entry.name],
            "--env",
            entry,
            powershell,
        ),
        Format::HermesYaml => {
            let mut out = format!("mcp_servers:\n  {}:\n", entry.name);
            push_yaml_server(&mut out, "    ", entry);
            out.push_str("    enabled: true");
            out
        }
        Format::DeepSeekYaml => {
            let mut out = format!(
                "- insert:\n    - id: mcp-{0}\n      name: \"@deepseek-ai/dsh-mcp-client\"\n      config:\n        serverName: {0}\n        transport: stdio\n",
                entry.name
            );
            push_yaml_server(&mut out, "        ", entry);
            out.trim_end().to_string()
        }
    }
}

fn strings(items: &[String]) -> Vec<Json> {
    items.iter().cloned().map(Json::Str).collect()
}

fn env_json(entry: &ServerEntry) -> Json {
    Json::Object(
        entry
            .env
            .iter()
            .map(|(k, v)| (k.clone(), Json::Str(v.clone())))
            .collect(),
    )
}

fn nest(path: &[&'static str], value: Json) -> Json {
    path.iter()
        .rev()
        .fold(value, |inner, key| Json::obj([(*key, inner)]))
}

fn push_yaml_server(out: &mut String, indent: &str, entry: &ServerEntry) {
    // A JSON string is also a valid YAML double-quoted string, which keeps backslashes intact.
    let q = |s: &str| Json::Str(s.to_string()).to_compact_string();
    out.push_str(&format!("{}command: {}\n", indent, q(&entry.command)));
    out.push_str(&format!("{}args:\n", indent));
    for a in &entry.args {
        out.push_str(&format!("{}  - {}\n", indent, q(a)));
    }
    out.push_str(&format!("{}env:\n", indent));
    for (k, v) in &entry.env {
        out.push_str(&format!("{}  {}: {}\n", indent, k, q(v)));
    }
}

fn command_line(
    start: &[&str],
    env_flag: &str,
    entry: &ServerEntry,
    powershell: bool,
) -> String {
    let mut parts: Vec<String> = start.iter().map(|s| s.to_string()).collect();
    for (k, v) in &entry.env {
        parts.push(env_flag.to_string());
        parts.push(format!("{}={}", k, v));
    }
    parts.push("--".into());
    parts.push(entry.command.clone());
    parts.extend(entry.args.iter().cloned());
    parts
        .iter()
        .map(|p| quote(p, powershell))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote(s: &str, powershell: bool) -> String {
    // PowerShell drops a bare `--` when the command is a .ps1 shim (as npm installs), so quote it.
    let plain = !s.is_empty()
        && !(powershell && s == "--")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b'='));
    if plain {
        s.to_string()
    } else if powershell {
        format!("'{}'", s.replace('\'', "''"))
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(command: &str) -> ServerEntry {
        ServerEntry {
            name: "github-oauth",
            command: command.into(),
            args: vec!["mcp".into()],
            env: vec![("ALLOWED_REPOS".into(), "me/*".into())],
        }
    }

    #[test]
    fn unix_commands_are_quoted() {
        let e = entry("/home/me/it's here/agent");
        assert_eq!(
            render(find_client("claude").unwrap(), &e, false),
            r"claude mcp add --scope user github-oauth -e 'ALLOWED_REPOS=me/*' -- '/home/me/it'\''s here/agent' mcp"
        );
        assert_eq!(
            render(find_client("codex").unwrap(), &e, false),
            r"codex mcp add github-oauth --env 'ALLOWED_REPOS=me/*' -- '/home/me/it'\''s here/agent' mcp"
        );
    }

    #[test]
    fn powershell_commands_are_quoted() {
        let e = entry(r"C:\My Tools\it's\agent.exe");
        assert_eq!(
            render(find_client("codex").unwrap(), &e, true),
            r"codex mcp add github-oauth --env 'ALLOWED_REPOS=me/*' '--' 'C:\My Tools\it''s\agent.exe' mcp"
        );
    }

    #[test]
    fn hermes_yaml_escapes_windows_paths() {
        assert_eq!(
            render(find_client("hermes").unwrap(), &entry(r"C:\tools\agent.exe"), true),
            "mcp_servers:\n  github-oauth:\n    command: \"C:\\\\tools\\\\agent.exe\"\n    args:\n      - \"mcp\"\n    env:\n      ALLOWED_REPOS: \"me/*\"\n    enabled: true"
        );
    }

    #[test]
    fn json_round_trips() {
        let out = render(find_client("antigravity").unwrap(), &entry(r"C:\tools\agent.exe"), true);
        let parsed = crate::json::parse(&out).unwrap();
        let command = parsed
            .get("mcpServers")
            .and_then(|v| v.get("github-oauth"))
            .and_then(|v| v.get("command"))
            .and_then(|v| v.as_str());
        assert_eq!(command, Some(r"C:\tools\agent.exe"));
        assert!(find_client("nope").is_err());
    }

    #[test]
    fn every_client_gets_the_command_args_and_env() {
        for c in CLIENTS {
            for (powershell, path) in [(false, "/opt/agent"), (true, r"C:\tools\agent.exe")] {
                let out = render(c, &entry(path), powershell);
                let escaped = path.replace('\\', "\\\\");
                assert!(out.contains(path) || out.contains(&escaped), "{}", c.name);
                assert!(out.contains("mcp") && out.contains("me/*"), "{}", c.name);
                if out.starts_with('{') {
                    crate::json::parse(&out).unwrap();
                }
            }
        }
    }

    #[test]
    fn opencode_puts_the_arguments_in_the_command() {
        let out = render(find_client("opencode").unwrap(), &entry("/opt/agent"), false);
        assert_eq!(
            crate::json::parse(&out).unwrap().to_compact_string(),
            r#"{"mcp":{"servers":{"github-oauth":{"command":["/opt/agent","mcp"],"environment":{"ALLOWED_REPOS":"me/*"},"type":"local"}}}}"#
        );
    }
}
