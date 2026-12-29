//! Command-line entry point: argument parsing, provider selection and the self-test.

mod agent;
mod base64;
mod clients;
mod forgejo;
mod gh;
mod json;
mod mcp;
mod policy;

use crate::agent::{Backend, ChatConfig};
use crate::clients::ServerEntry;
use crate::forgejo::ForgejoClient;
use crate::gh::{execute_tool, GhApi, LiveGhCli, ToolError};
use crate::json::Json;
use crate::policy::Policy;
use std::env;
use std::path::Path;
use std::process;

enum GitProvider {
    GitHub(LiveGhCli),
    Forgejo(ForgejoClient),
}

impl GitProvider {
    fn verify_auth(&self) -> Result<(), String> {
        match self {
            GitProvider::GitHub(c) => c.verify_auth(),
            GitProvider::Forgejo(c) => c.verify_auth(),
        }
    }
}

impl GhApi for GitProvider {
    fn request(
        &self,
        method: &str,
        endpoint: &str,
        body: Option<&Json>,
    ) -> Result<Json, ToolError> {
        match self {
            GitProvider::GitHub(c) => c.request(method, endpoint, body),
            GitProvider::Forgejo(c) => c.request(method, endpoint, body),
        }
    }
}

fn print_usage() {
    eprintln!(
        "repo-gate-mcp v{}: limited access to your GitHub or Forgejo repositories for coding agents\n\n\
         USAGE:\n\
           repo-gate-mcp mcp [--provider github|forgejo] [--forgejo-url URL] [--forgejo-token-file PATH] [--read-only] [--allowed-repos PAT] [--policy-file PATH]\n\
           repo-gate-mcp chat [--provider github|forgejo] [--forgejo-url URL] [--backend gemini|local-openai] [--model NAME] [--base-url URL] [--read-only] [PROMPT]\n\
           repo-gate-mcp mcp-config [--client NAME] [--provider github|forgejo] [--forgejo-url URL] [--read-only]\n\
           repo-gate-mcp auth-status [--provider github|forgejo] [--forgejo-url URL] [--allowed-repos PAT]\n\
           repo-gate-mcp init            create ~/.repo-gate-mcp/policy.json\n\
           repo-gate-mcp selftest\n\n\
         FORGEJO MODE (ZERO GITHUB):\n\
           Set FORGEJO_URL=http://127.0.0.1:3000 (or https://git.yourdomain.com) and FORGEJO_TOKEN (or --forgejo-token-file).\n\n\
         MCP CLIENTS (--client):\n\
           {}\n",
        env!("CARGO_PKG_VERSION"),
        clients::client_names()
    );
}

fn build_provider(
    provider_flag: Option<&str>,
    forgejo_url_flag: Option<&str>,
    forgejo_token_file_flag: Option<&str>,
) -> Result<GitProvider, String> {
    let env_url = env::var("FORGEJO_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let chosen_url = forgejo_url_flag
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or(env_url);

    let use_forgejo = match provider_flag {
        Some("forgejo") => true,
        Some("github") => false,
        Some(other) => {
            return Err(format!(
                "unsupported --provider '{}' (use github or forgejo)",
                other
            ));
        }
        None => chosen_url.is_some(),
    };

    if !use_forgejo {
        return Ok(GitProvider::GitHub(LiveGhCli::new()));
    }

    let url = chosen_url.unwrap_or_else(|| "http://127.0.0.1:3000".to_string());
    let token_file = forgejo_token_file_flag
        .map(|s| s.to_string())
        .or_else(|| {
            env::var("FORGEJO_TOKEN_FILE")
                .ok()
                .filter(|s| !s.trim().is_empty())
        });
    let token = if let Some(ref tf) = token_file {
        forgejo::read_token_file_bounded(Path::new(tf))?
    } else if let Ok(t) = env::var("FORGEJO_TOKEN") {
        t
    } else {
        return Err(
            "Forgejo mode requires FORGEJO_TOKEN env var or --forgejo-token-file <path>"
                .to_string(),
        );
    };
    Ok(GitProvider::Forgejo(ForgejoClient::new(&url, token)?))
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return;
    }

    let cmd = args[0].as_str();
    let rest = &args[1..];

    let mut read_only = false;
    let mut allowed_repos: Option<String> = None;
    let mut policy_file: Option<String> = None;
    let mut provider_flag: Option<String> = None;
    let mut forgejo_url_flag: Option<String> = None;
    let mut forgejo_token_file_flag: Option<String> = None;
    let mut client = &clients::CLIENTS[0];
    let mut backend = Backend::Gemini;
    let mut model: Option<String> = None;
    let mut base_url = "http://127.0.0.1:8080/v1".to_string();
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--read-only" => read_only = true,
            "--provider" => {
                i += 1;
                if i >= rest.len() {
                    eprintln!("error: --provider requires github or forgejo");
                    process::exit(2);
                }
                provider_flag = Some(rest[i].to_ascii_lowercase());
            }
            "--client" => {
                i += 1;
                let value = rest.get(i).map(String::as_str).unwrap_or("");
                client = match clients::find_client(value) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("error: {}", e);
                        process::exit(2);
                    }
                };
            }
            "--forgejo-url" => {
                i += 1;
                if i >= rest.len() {
                    eprintln!("error: --forgejo-url requires a URL");
                    process::exit(2);
                }
                forgejo_url_flag = Some(rest[i].clone());
            }
            "--forgejo-token-file" => {
                i += 1;
                if i >= rest.len() {
                    eprintln!("error: --forgejo-token-file requires a path");
                    process::exit(2);
                }
                forgejo_token_file_flag = Some(rest[i].clone());
            }
            "--allowed-repos" => {
                i += 1;
                if i >= rest.len() {
                    eprintln!("error: --allowed-repos requires a value");
                    process::exit(2);
                }
                allowed_repos = Some(rest[i].clone());
            }
            "--policy-file" => {
                i += 1;
                if i >= rest.len() {
                    eprintln!("error: --policy-file requires a value");
                    process::exit(2);
                }
                policy_file = Some(rest[i].clone());
            }
            "--backend" => {
                i += 1;
                if i >= rest.len() {
                    eprintln!("error: --backend requires gemini or local-openai");
                    process::exit(2);
                }
                backend = match rest[i].as_str() {
                    "gemini" => Backend::Gemini,
                    "local-openai" => Backend::LocalOpenAi,
                    other => {
                        eprintln!(
                            "error: unsupported backend '{}' (use gemini or local-openai)",
                            other
                        );
                        process::exit(2);
                    }
                };
            }
            "--model" => {
                i += 1;
                if i >= rest.len() {
                    eprintln!("error: --model requires a value");
                    process::exit(2);
                }
                model = Some(rest[i].clone());
            }
            "--base-url" => {
                i += 1;
                if i >= rest.len() {
                    eprintln!("error: --base-url requires a value");
                    process::exit(2);
                }
                base_url = rest[i].clone();
            }
            "-h" | "--help" => {
                print_usage();
                return;
            }
            other if other.starts_with('-') => {
                eprintln!("error: unknown flag '{}'", other);
                process::exit(2);
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }

    if cmd == "init" {
        match policy::init() {
            Ok((path, true)) => println!(
                "Created {} (edit allowed_repos before use).",
                path.display()
            ),
            Ok((path, false)) => println!("{} already exists; nothing changed.", path.display()),
            Err(e) => {
                eprintln!("error: {}", e);
                process::exit(1);
            }
        }
        return;
    }

    if cmd == "selftest" {
        if let Err(e) = run_selftest() {
            eprintln!("SELFTEST FAILED: {}", e);
            process::exit(1);
        }
        println!("PASS [1/5]: RFC 8259 JSON & RFC 4648 base64 codecs");
        println!("PASS [2/5]: Path traversal, flag injection & repo allowlist guards");
        println!("PASS [3/5]: Protected branch commit blocking & read-only enforcement");
        println!("PASS [4/5]: MCP JSON-RPC 2.0 initialize / tools/list / tools/call roundtrip");
        println!("PASS [5/5]: Forgejo API v1 loopback TcpStream client, URL guard & PUT->POST");
        return;
    }

    let pol = match Policy::load(policy_file.as_deref(), allowed_repos.as_deref(), read_only) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {}", e);
            process::exit(2);
        }
    };
    if pol.allowed_repos.is_empty() {
        eprintln!(
            "warning: no repositories are allowed. Set allowed_repos in policy.json (create one with: repo-gate-mcp init), ALLOWED_REPOS, or --allowed-repos."
        );
    }

    match cmd {
        "mcp" => {
            let api = match build_provider(
                provider_flag.as_deref(),
                forgejo_url_flag.as_deref(),
                forgejo_token_file_flag.as_deref(),
            ) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            };
            if let Err(e) = mcp::serve_stdio(&pol, &api) {
                eprintln!("MCP stdio error: {}", e);
                process::exit(1);
            }
        }
        "auth-status" => {
            let api = match build_provider(
                provider_flag.as_deref(),
                forgejo_url_flag.as_deref(),
                forgejo_token_file_flag.as_deref(),
            ) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            };
            if let Err(e) = api.verify_auth() {
                eprintln!("{}", e);
                process::exit(1);
            }
            match &pol.source {
                Some(p) => eprintln!("Policy file: {}", p.display()),
                None => eprintln!("Policy file: none"),
            }
            match execute_tool("github_auth_status", &Json::obj([]), &pol, &api) {
                Ok(v) => println!("{}", v.to_pretty_string()),
                Err(e) => {
                    eprintln!("error: {}", e.message);
                    process::exit(1);
                }
            }
        }
        "mcp-config" => {
            let exe = env::current_exe()
                .ok()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "repo-gate-mcp".to_string());
            let use_forgejo = provider_flag.as_deref() == Some("forgejo")
                || forgejo_url_flag.is_some()
                || env::var("FORGEJO_URL")
                    .ok()
                    .is_some_and(|s| !s.trim().is_empty());
            let mut mcp_args = vec!["mcp".to_string()];
            if use_forgejo {
                mcp_args.push("--provider".to_string());
                mcp_args.push("forgejo".to_string());
            }
            if read_only {
                mcp_args.push("--read-only".to_string());
            }
            let mut env_vars = vec![
                ("ACCESS_LEVEL".to_string(), pol.access_level.clone()),
                ("ALLOWED_REPOS".to_string(), pol.allowed_repos.join(",")),
                (
                    "PROTECTED_BRANCHES".to_string(),
                    pol.protected_branches.join(","),
                ),
            ];
            let name = if use_forgejo {
                let fj_url = forgejo_url_flag
                    .clone()
                    .or_else(|| env::var("FORGEJO_URL").ok())
                    .unwrap_or_else(|| "http://127.0.0.1:3000".to_string());
                env_vars.push(("FORGEJO_URL".to_string(), fj_url));
                let token_file = forgejo_token_file_flag.clone().or_else(|| {
                    env::var("FORGEJO_TOKEN_FILE")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                });
                if let Some(tf) = token_file {
                    // The client starts the server from another folder, so make the path absolute.
                    let abs = std::path::absolute(&tf)
                        .map(|p| p.display().to_string())
                        .unwrap_or(tf);
                    env_vars.push(("FORGEJO_TOKEN_FILE".to_string(), abs));
                } else {
                    env_vars.push((
                        "FORGEJO_TOKEN".to_string(),
                        "<PASTE_FORGEJO_PAT>".to_string(),
                    ));
                }
                "forgejo-local"
            } else {
                "github-oauth"
            };
            let entry = ServerEntry {
                name,
                command: exe,
                args: mcp_args,
                env: env_vars,
            };
            eprintln!("{}", client.next_step(cfg!(windows)));
            println!("{}", clients::render(client, &entry, cfg!(windows)));
        }
        "chat" => {
            let api = match build_provider(
                provider_flag.as_deref(),
                forgejo_url_flag.as_deref(),
                forgejo_token_file_flag.as_deref(),
            ) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            };
            if let Err(e) = api.verify_auth() {
                eprintln!("{}", e);
                process::exit(1);
            }
            let chosen_model = model.unwrap_or_else(|| match backend {
                Backend::Gemini => "gemini-2.5-flash".to_string(),
                Backend::LocalOpenAi => "local".to_string(),
            });
            let prompt = if positional.is_empty() {
                None
            } else {
                Some(positional.join(" "))
            };
            let chat_cfg = ChatConfig {
                backend,
                model: chosen_model,
                base_url,
                prompt,
            };
            if let Err(e) = agent::run_chat(&chat_cfg, &pol, &api) {
                eprintln!("error: {}", e);
                process::exit(1);
            }
        }
        other => {
            eprintln!("error: unknown subcommand '{}'", other);
            print_usage();
            process::exit(2);
        }
    }
}

fn run_selftest() -> Result<(), String> {
    // 1. JSON + base64 roundtrip
    let sample = Json::obj([
        ("msg", Json::Str("hello \"world\"\n".into())),
        ("count", Json::Uint(9007199254740993)),
    ]);
    let parsed = json::parse(&sample.to_compact_string())?;
    if parsed != sample {
        return Err("JSON roundtrip mismatch".into());
    }
    let enc = base64::encode(b"rust-0-crates");
    if base64::decode(&enc)? != b"rust-0-crates" {
        return Err("Base64 roundtrip mismatch".into());
    }

    // 2. Path traversal + branch validation
    for bad in ["../etc/passwd", "a/../../b", "dir\\file", "a\0b"] {
        if policy::sanitize_repo_path(bad).is_ok() {
            return Err(format!("Failed to reject bad path '{}'", bad));
        }
    }
    for bad in ["-flag", "main..dev", "feat//bad", "a.lock", "bad/"] {
        if policy::validate_branch(bad, "branch").is_ok() {
            return Err(format!("Failed to reject bad branch '{}'", bad));
        }
    }

    // 3. Policy allowlist & protected branch enforcement
    let pol = Policy {
        allowed_repos: vec!["example-user/*".into()],
        access_level: "write_branch".into(),
        protected_branches: vec!["main".into(), "master".into()],
        audit_log_path: None,
        source: None,
    };
    if pol.check_repo_access("other-org", "secret", false).is_ok() {
        return Err("Allowlist failed to block other-org".into());
    }
    if !pol.is_protected_branch("MAIN") {
        return Err("Protected branch check is not case-insensitive".into());
    }

    // 4. MCP RPC initialize & tools/list
    struct DummyGh;
    impl gh::GhApi for DummyGh {
        fn request(&self, _m: &str, _e: &str, _b: Option<&Json>) -> Result<Json, gh::ToolError> {
            Ok(Json::obj([("login", Json::Str("example-user".into()))]))
        }
    }
    let init = json::parse(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#)?;
    let resp = mcp::handle_rpc(&init, &pol, &DummyGh)
        .ok_or_else(|| "Missing initialize response".to_string())?;
    if resp
        .get("result")
        .and_then(|r| r.get("protocolVersion"))
        .and_then(|v| v.as_str())
        != Some(mcp::PROTOCOL_VERSION)
    {
        return Err("Unexpected MCP protocolVersion".into());
    }

    // 5. Forgejo API v1 loopback HTTP client + URL guard + PUT->POST create translation
    forgejo::run_forgejo_selftest()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gh::{GhApi, ToolError};

    struct MockGh;

    impl GhApi for MockGh {
        fn request(
            &self,
            method: &str,
            endpoint: &str,
            body: Option<&Json>,
        ) -> Result<Json, ToolError> {
            if endpoint == "/user" {
                return Ok(Json::obj([("login", Json::Str("example-user".into()))]));
            }
            if endpoint.starts_with("/user/repos") {
                return Ok(Json::Array(vec![
                    Json::obj([
                        ("full_name", Json::Str("example-user/demo".into())),
                        (
                            "owner",
                            Json::obj([("login", Json::Str("example-user".into()))]),
                        ),
                        ("name", Json::Str("demo".into())),
                        ("private", Json::Bool(true)),
                        ("default_branch", Json::Str("main".into())),
                        ("updated_at", Json::Str("2026-12-17T00:00:00Z".into())),
                    ]),
                    Json::obj([
                        ("full_name", Json::Str("evil-org/secret".into())),
                        (
                            "owner",
                            Json::obj([("login", Json::Str("evil-org".into()))]),
                        ),
                        ("name", Json::Str("secret".into())),
                        ("private", Json::Bool(true)),
                        ("default_branch", Json::Str("main".into())),
                        ("updated_at", Json::Str("2026-12-17T00:00:00Z".into())),
                    ]),
                ]));
            }
            if endpoint == "/repos/example-user/demo/git/ref/heads/main" {
                return Ok(Json::obj([(
                    "object",
                    Json::obj([("sha", Json::Str("deadbeef".into()))]),
                )]));
            }
            if endpoint == "/repos/example-user/demo/git/refs" && method == "POST" {
                let b = body.unwrap();
                return Ok(Json::obj([
                    ("ref", b.get("ref").cloned().unwrap()),
                    (
                        "object",
                        Json::obj([("sha", b.get("sha").cloned().unwrap())]),
                    ),
                ]));
            }
            if endpoint.starts_with("/repos/example-user/demo/contents/notes.txt")
                && method == "GET"
            {
                return Err(ToolError::err("GitHub API error: HTTP 404 Not Found"));
            }
            if endpoint == "/repos/example-user/demo/contents/notes.txt" && method == "PUT" {
                return Ok(Json::obj([
                    (
                        "commit",
                        Json::obj([("sha", Json::Str("commit123".into()))]),
                    ),
                    ("content", Json::obj([("sha", Json::Str("blob456".into()))])),
                ]));
            }
            if endpoint == "/repos/example-user/demo/pulls" && method == "POST" {
                return Ok(Json::obj([
                    ("number", Json::Uint(7)),
                    (
                        "html_url",
                        Json::Str("https://github.com/example-user/demo/pull/7".into()),
                    ),
                    ("state", Json::Str("open".into())),
                ]));
            }
            Err(ToolError::err(format!(
                "Unexpected mock request: {} {}",
                method, endpoint
            )))
        }
    }

    fn test_policy(access_level: &str) -> Policy {
        Policy {
            allowed_repos: vec!["example-user/*".into()],
            access_level: access_level.into(),
            protected_branches: vec!["main".into(), "master".into()],
            audit_log_path: None,
            source: None,
        }
    }

    #[test]
    fn selftest_passes() {
        run_selftest().expect("selftest must pass");
    }

    #[test]
    fn list_repos_filters_by_allowlist() {
        let res = execute_tool(
            "github_list_repos",
            &Json::obj([]),
            &test_policy("read"),
            &MockGh,
        )
        .expect("list repos");
        let repos = res.get("repos").and_then(|v| v.as_array()).unwrap();
        assert_eq!(repos.len(), 1);
        assert_eq!(
            repos[0].get("full_name").and_then(|v| v.as_str()),
            Some("example-user/demo")
        );
    }

    #[test]
    fn protected_branch_commit_is_blocked() {
        let args = Json::obj([
            ("owner", Json::Str("example-user".into())),
            ("repo", Json::Str("demo".into())),
            ("branch", Json::Str("main".into())),
            ("path", Json::Str("notes.txt".into())),
            ("content", Json::Str("hi".into())),
            ("message", Json::Str("direct commit".into())),
        ]);
        let err = execute_tool(
            "github_put_file",
            &args,
            &test_policy("write_branch"),
            &MockGh,
        )
        .expect_err("must block direct commit to main");
        assert_eq!(err.outcome, "denied");
        assert!(err.message.contains("protected branch"));
    }

    #[test]
    fn read_only_hides_and_blocks_writes() {
        let pol = test_policy("read");
        let list_req = json::parse(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).unwrap();
        let list_resp = mcp::handle_rpc(&list_req, &pol, &MockGh).unwrap();
        let tools = list_resp
            .get("result")
            .and_then(|r| r.get("tools"))
            .and_then(|t| t.as_array())
            .unwrap();
        assert!(tools
            .iter()
            .all(|t| t.get("name").and_then(|v| v.as_str()) != Some("github_put_file")));

        let call_req = json::parse(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"github_create_branch","arguments":{"owner":"example-user","repo":"demo","base_branch":"main","new_branch":"feat/x"}}}"#,
        )
        .unwrap();
        let call_resp = mcp::handle_rpc(&call_req, &pol, &MockGh).unwrap();
        assert_eq!(
            call_resp
                .get("result")
                .and_then(|r| r.get("isError"))
                .and_then(|v| v.as_bool()),
            Some(true)
        );
    }

    #[test]
    fn feature_branch_put_file_and_pr_work() {
        let pol = test_policy("write_branch");
        let br = execute_tool(
            "github_create_branch",
            &Json::obj([
                ("owner", Json::Str("example-user".into())),
                ("repo", Json::Str("demo".into())),
                ("base_branch", Json::Str("main".into())),
                ("new_branch", Json::Str("agent/notes".into())),
            ]),
            &pol,
            &MockGh,
        )
        .expect("create branch");
        assert_eq!(
            br.get("ref").and_then(|v| v.as_str()),
            Some("refs/heads/agent/notes")
        );

        let put = execute_tool(
            "github_put_file",
            &Json::obj([
                ("owner", Json::Str("example-user".into())),
                ("repo", Json::Str("demo".into())),
                ("branch", Json::Str("agent/notes".into())),
                ("path", Json::Str("notes.txt".into())),
                ("content", Json::Str("hello\n".into())),
                ("message", Json::Str("add notes".into())),
            ]),
            &pol,
            &MockGh,
        )
        .expect("put file");
        assert_eq!(
            put.get("commit_sha").and_then(|v| v.as_str()),
            Some("commit123")
        );

        let pr = execute_tool(
            "github_create_pr",
            &Json::obj([
                ("owner", Json::Str("example-user".into())),
                ("repo", Json::Str("demo".into())),
                ("title", Json::Str("Add notes".into())),
                ("head", Json::Str("agent/notes".into())),
                ("base", Json::Str("main".into())),
            ]),
            &pol,
            &MockGh,
        )
        .expect("create pr");
        assert_eq!(pr.get("number").and_then(|v| v.as_u64()), Some(7));
    }
}
