//! Prints ready-to-paste MCP setup for each supported client.

use crate::json::Json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    /// The `mcpServers` JSON used by Antigravity, Claude Desktop and many other hosts.
    Json,
    Claude,
    Codex,
    Hermes,
}

impl Client {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "json" | "antigravity" => Ok(Client::Json),
            "claude" => Ok(Client::Claude),
            "codex" => Ok(Client::Codex),
            "hermes" => Ok(Client::Hermes),
            other => Err(format!(
                "unsupported --client '{}' (use antigravity, claude, codex or hermes)",
                other
            )),
        }
    }
}

pub struct ServerEntry {
    pub name: &'static str,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// `powershell` selects the quoting for clients that are set up with a command.
pub fn render(client: Client, entry: &ServerEntry, powershell: bool) -> String {
    match client {
        Client::Json => render_json(entry),
        Client::Claude => {
            let mut parts = words(&["claude", "mcp", "add", "--scope", "user", entry.name]);
            for (k, v) in &entry.env {
                parts.push("-e".into());
                parts.push(format!("{}={}", k, v));
            }
            finish_command(parts, entry, powershell)
        }
        Client::Codex => {
            let mut parts = words(&["codex", "mcp", "add", entry.name]);
            for (k, v) in &entry.env {
                parts.push("--env".into());
                parts.push(format!("{}={}", k, v));
            }
            finish_command(parts, entry, powershell)
        }
        Client::Hermes => render_hermes(entry),
    }
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn finish_command(mut parts: Vec<String>, entry: &ServerEntry, powershell: bool) -> String {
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

fn render_json(entry: &ServerEntry) -> String {
    let args = entry.args.iter().cloned().map(Json::Str).collect();
    let env = entry
        .env
        .iter()
        .map(|(k, v)| (k.clone(), Json::Str(v.clone())))
        .collect();
    Json::obj([(
        "mcpServers",
        Json::obj([(
            entry.name,
            Json::obj([
                ("command", Json::Str(entry.command.clone())),
                ("args", Json::Array(args)),
                ("env", Json::Object(env)),
            ]),
        )]),
    )])
    .to_pretty_string()
}

fn render_hermes(entry: &ServerEntry) -> String {
    // A JSON string is also a valid YAML double-quoted string, which keeps backslashes intact.
    let q = |s: &str| Json::Str(s.to_string()).to_compact_string();
    let mut out = format!(
        "mcp_servers:\n  {}:\n    command: {}\n    args:\n",
        entry.name,
        q(&entry.command)
    );
    for a in &entry.args {
        out.push_str(&format!("    - {}\n", q(a)));
    }
    out.push_str("    env:\n");
    for (k, v) in &entry.env {
        out.push_str(&format!("      {}: {}\n", k, q(v)));
    }
    out.push_str("    enabled: true");
    out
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
            render(Client::Claude, &e, false),
            r"claude mcp add --scope user github-oauth -e 'ALLOWED_REPOS=me/*' -- '/home/me/it'\''s here/agent' mcp"
        );
        assert_eq!(
            render(Client::Codex, &e, false),
            r"codex mcp add github-oauth --env 'ALLOWED_REPOS=me/*' -- '/home/me/it'\''s here/agent' mcp"
        );
    }

    #[test]
    fn powershell_commands_are_quoted() {
        let e = entry(r"C:\My Tools\it's\agent.exe");
        assert_eq!(
            render(Client::Codex, &e, true),
            r"codex mcp add github-oauth --env 'ALLOWED_REPOS=me/*' '--' 'C:\My Tools\it''s\agent.exe' mcp"
        );
    }

    #[test]
    fn hermes_yaml_escapes_windows_paths() {
        assert_eq!(
            render(Client::Hermes, &entry(r"C:\tools\agent.exe"), true),
            "mcp_servers:\n  github-oauth:\n    command: \"C:\\\\tools\\\\agent.exe\"\n    args:\n    - \"mcp\"\n    env:\n      ALLOWED_REPOS: \"me/*\"\n    enabled: true"
        );
    }

    #[test]
    fn json_round_trips() {
        let out = render(Client::Json, &entry(r"C:\tools\agent.exe"), true);
        let parsed = crate::json::parse(&out).unwrap();
        let command = parsed
            .get("mcpServers")
            .and_then(|v| v.get("github-oauth"))
            .and_then(|v| v.get("command"))
            .and_then(|v| v.as_str());
        assert_eq!(command, Some(r"C:\tools\agent.exe"));
        assert!(Client::parse("nope").is_err());
    }
}
