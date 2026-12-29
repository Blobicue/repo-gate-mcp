//! Stdio MCP JSON-RPC 2.0 server (single-line NDJSON framing).

use crate::gh::{execute_tool, is_write_tool, GhApi};
use crate::json::{self, Json};
use crate::policy::Policy;
use std::io::{self, BufRead, Write};

pub const PROTOCOL_VERSION: &str = "2025-03-26";

pub fn tools_list(read_only: bool) -> Vec<Json> {
    let mut tools = vec![
        tool_def(
            "github_auth_status",
            "Check local GitHub CLI (`gh`) OAuth authentication status and active policy (never prints tokens).",
            Json::obj([
                ("type", Json::Str("object".into())),
                ("properties", Json::obj([])),
                ("additionalProperties", Json::Bool(false)),
            ]),
        ),
        tool_def(
            "github_list_repos",
            "List private and public GitHub repositories permitted by your local policy allowlist.",
            Json::obj([
                ("type", Json::Str("object".into())),
                ("properties", Json::obj([])),
                ("additionalProperties", Json::Bool(false)),
            ]),
        ),
        tool_def(
            "github_list_tree",
            "List files and directories at a path and optional branch/ref inside an allowed GitHub repository.",
            Json::obj([
                ("type", Json::Str("object".into())),
                (
                    "properties",
                    Json::obj([
                        ("owner", str_prop("GitHub owner or org login.")),
                        ("repo", str_prop("Repository name.")),
                        ("path", str_prop("Repository-relative directory path (empty for root).")),
                        ("ref", str_prop("Branch, tag, or commit SHA (optional).")),
                    ]),
                ),
                ("required", str_arr(&["owner", "repo"])),
                ("additionalProperties", Json::Bool(false)),
            ]),
        ),
        tool_def(
            "github_read_file",
            "Read a UTF-8 file (up to 512 KiB) from an allowed GitHub repository.",
            Json::obj([
                ("type", Json::Str("object".into())),
                (
                    "properties",
                    Json::obj([
                        ("owner", str_prop("GitHub owner or org login.")),
                        ("repo", str_prop("Repository name.")),
                        ("path", str_prop("Repository-relative file path.")),
                        ("ref", str_prop("Branch, tag, or commit SHA (optional).")),
                    ]),
                ),
                ("required", str_arr(&["owner", "repo", "path"])),
                ("additionalProperties", Json::Bool(false)),
            ]),
        ),
        tool_def(
            "github_search_code",
            "Search code inside an allowed GitHub repository.",
            Json::obj([
                ("type", Json::Str("object".into())),
                (
                    "properties",
                    Json::obj([
                        ("owner", str_prop("GitHub owner or org login.")),
                        ("repo", str_prop("Repository name.")),
                        ("query", str_prop("Code search query terms.")),
                    ]),
                ),
                ("required", str_arr(&["owner", "repo", "query"])),
                ("additionalProperties", Json::Bool(false)),
            ]),
        ),
        tool_def(
            "github_list_prs",
            "List pull requests on an allowed GitHub repository.",
            Json::obj([
                ("type", Json::Str("object".into())),
                (
                    "properties",
                    Json::obj([
                        ("owner", str_prop("GitHub owner or org login.")),
                        ("repo", str_prop("Repository name.")),
                        (
                            "state",
                            Json::obj([
                                ("type", Json::Str("string".into())),
                                ("enum", str_arr(&["open", "closed", "all"])),
                            ]),
                        ),
                    ]),
                ),
                ("required", str_arr(&["owner", "repo"])),
                ("additionalProperties", Json::Bool(false)),
            ]),
        ),
    ];

    if !read_only {
        tools.push(tool_def(
            "github_create_branch",
            "Create a new non-protected feature branch from a base branch.",
            Json::obj([
                ("type", Json::Str("object".into())),
                (
                    "properties",
                    Json::obj([
                        ("owner", str_prop("GitHub owner or org login.")),
                        ("repo", str_prop("Repository name.")),
                        ("base_branch", str_prop("Base branch name (e.g. main).")),
                        ("new_branch", str_prop("New feature branch name.")),
                    ]),
                ),
                (
                    "required",
                    str_arr(&["owner", "repo", "base_branch", "new_branch"]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
        ));
        tools.push(tool_def(
            "github_put_file",
            "Create or update a UTF-8 file on a non-protected branch (direct commits to protected branches are blocked).",
            Json::obj([
                ("type", Json::Str("object".into())),
                (
                    "properties",
                    Json::obj([
                        ("owner", str_prop("GitHub owner or org login.")),
                        ("repo", str_prop("Repository name.")),
                        ("branch", str_prop("Target non-protected branch.")),
                        ("path", str_prop("Repository-relative file path.")),
                        ("content", str_prop("UTF-8 file content (max 512 KiB).")),
                        ("message", str_prop("Commit message.")),
                    ]),
                ),
                (
                    "required",
                    str_arr(&["owner", "repo", "branch", "path", "content", "message"]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
        ));
        tools.push(tool_def(
            "github_create_pr",
            "Open a pull request from a feature branch into a base branch.",
            Json::obj([
                ("type", Json::Str("object".into())),
                (
                    "properties",
                    Json::obj([
                        ("owner", str_prop("GitHub owner or org login.")),
                        ("repo", str_prop("Repository name.")),
                        ("title", str_prop("Pull request title.")),
                        ("head", str_prop("Source feature branch.")),
                        ("base", str_prop("Target base branch (e.g. main).")),
                        ("body", str_prop("Pull request description.")),
                    ]),
                ),
                (
                    "required",
                    str_arr(&["owner", "repo", "title", "head", "base"]),
                ),
                ("additionalProperties", Json::Bool(false)),
            ]),
        ));
    }

    tools
}

fn tool_def(name: &str, desc: &str, schema: Json) -> Json {
    Json::obj([
        ("name", Json::Str(name.into())),
        ("description", Json::Str(desc.into())),
        ("inputSchema", schema),
        ("annotations", annotations(name)),
    ])
}

/// Hints that let the client decide when to ask the user. They grant nothing by themselves.
fn annotations(name: &str) -> Json {
    let writes = is_write_tool(name);
    Json::obj([
        ("readOnlyHint", Json::Bool(!writes)),
        // Only github_put_file can replace existing content.
        ("destructiveHint", Json::Bool(name == "github_put_file")),
        ("openWorldHint", Json::Bool(true)),
    ])
}

fn str_prop(desc: &str) -> Json {
    Json::obj([
        ("type", Json::Str("string".into())),
        ("description", Json::Str(desc.into())),
    ])
}

fn str_arr(items: &[&str]) -> Json {
    Json::Array(items.iter().map(|s| Json::Str((*s).into())).collect())
}

pub fn handle_rpc<G: GhApi>(req: &Json, policy: &Policy, api: &G) -> Option<Json> {
    let id = req.get("id").cloned().unwrap_or(Json::Null);
    if req.get("jsonrpc").and_then(|v| v.as_str()) != Some("2.0") {
        return Some(rpc_error(id, -32600, "Invalid JSON-RPC 2.0 request."));
    }
    let Some(method) = req.get("method").and_then(|v| v.as_str()) else {
        return Some(rpc_error(id, -32600, "Missing method."));
    };

    match method {
        "notifications/initialized" => None,
        "initialize" => Some(Json::obj([
            ("jsonrpc", Json::Str("2.0".into())),
            ("id", id),
            (
                "result",
                Json::obj([
                    ("protocolVersion", Json::Str(PROTOCOL_VERSION.into())),
                    ("capabilities", Json::obj([("tools", Json::obj([]))])),
                    (
                        "serverInfo",
                        Json::obj([
                            ("name", Json::Str("repo-gate-mcp".into())),
                            ("version", Json::Str(env!("CARGO_PKG_VERSION").into())),
                        ]),
                    ),
                ]),
            ),
        ])),
        "ping" => Some(Json::obj([
            ("jsonrpc", Json::Str("2.0".into())),
            ("id", id),
            ("result", Json::obj([])),
        ])),
        "tools/list" => {
            let read_only = policy.access_level == "read";
            Some(Json::obj([
                ("jsonrpc", Json::Str("2.0".into())),
                ("id", id),
                (
                    "result",
                    Json::obj([("tools", Json::Array(tools_list(read_only)))]),
                ),
            ]))
        }
        "tools/call" => {
            let params = req.get("params");
            let tool_name = params
                .and_then(|p| p.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let args = params
                .and_then(|p| p.get("arguments"))
                .cloned()
                .unwrap_or_else(|| Json::obj([]));

            if policy.access_level == "read" && is_write_tool(tool_name) {
                policy.audit(tool_name, "*", "denied", "Write tool blocked in read-only mode.");
                let err_json = Json::obj([(
                    "error",
                    Json::Str("Write tool blocked in read-only mode.".into()),
                )]);
                return Some(tool_result(id, err_json.to_compact_string(), true));
            }

            match execute_tool(tool_name, &args, policy, api) {
                Ok(val) => Some(tool_result(id, val.to_pretty_string(), false)),
                Err(err) => {
                    if err.outcome != "denied" {
                        let repo_hint = match (
                            args.get("owner").and_then(|v| v.as_str()),
                            args.get("repo").and_then(|v| v.as_str()),
                        ) {
                            (Some(o), Some(r)) => format!("{}/{}", o, r),
                            _ => "*".to_string(),
                        };
                        policy.audit(tool_name, &repo_hint, err.outcome, &err.message);
                    }
                    let err_json = Json::obj([("error", Json::Str(err.message))]);
                    Some(tool_result(id, err_json.to_compact_string(), true))
                }
            }
        }
        _ => Some(rpc_error(
            id,
            -32601,
            &format!("Method not found: {}", method),
        )),
    }
}

fn tool_result(id: Json, text: String, is_error: bool) -> Json {
    Json::obj([
        ("jsonrpc", Json::Str("2.0".into())),
        ("id", id),
        (
            "result",
            Json::obj([
                (
                    "content",
                    Json::Array(vec![Json::obj([
                        ("type", Json::Str("text".into())),
                        ("text", Json::Str(text)),
                    ])]),
                ),
                ("isError", Json::Bool(is_error)),
            ]),
        ),
    ])
}

fn rpc_error(id: Json, code: i64, message: &str) -> Json {
    Json::obj([
        ("jsonrpc", Json::Str("2.0".into())),
        ("id", id),
        (
            "error",
            Json::obj([
                ("code", Json::Int(code)),
                ("message", Json::Str(message.into())),
            ]),
        ),
    ])
}

pub fn serve_stdio<G: GhApi>(policy: &Policy, api: &G) -> io::Result<()> {
    serve(io::stdin().lock(), io::stdout().lock(), policy, api)
}

fn serve<R: BufRead, W: Write, G: GhApi>(
    mut input: R,
    mut out: W,
    policy: &Policy,
    api: &G,
) -> io::Result<()> {
    let mut raw = Vec::new();
    loop {
        raw.clear();
        if input.read_until(b'\n', &mut raw)? == 0 {
            return Ok(());
        }
        // Windows PowerShell can put one or even two byte-order marks before the first line.
        let mut bytes = raw.as_slice();
        while let Some(rest) = bytes.strip_prefix(b"\xef\xbb\xbf") {
            bytes = rest;
        }
        // Badly encoded input is a parse error for that line, not a reason to stop the server.
        let parsed = match std::str::from_utf8(bytes) {
            Ok(text) if text.trim().is_empty() => continue,
            Ok(text) => json::parse(text.trim()).ok(),
            Err(_) => None,
        };
        let resp = match parsed {
            Some(req) => handle_rpc(&req, policy, api),
            None => Some(rpc_error(Json::Null, -32700, "Parse error")),
        };
        if let Some(r) = resp {
            writeln!(out, "{}", r.to_compact_string())?;
            out.flush()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_labelled_read_or_write() {
        for tool in tools_list(false) {
            let name = tool.get("name").and_then(|v| v.as_str()).unwrap();
            let read_only = tool
                .get("annotations")
                .and_then(|a| a.get("readOnlyHint"))
                .and_then(|v| v.as_bool());
            assert_eq!(read_only, Some(!is_write_tool(name)), "{}", name);
        }
    }

    struct NoApi;
    impl GhApi for NoApi {
        fn request(
            &self,
            _method: &str,
            _endpoint: &str,
            _body: Option<&Json>,
        ) -> Result<Json, crate::gh::ToolError> {
            Err(crate::gh::ToolError::err("not available in this test"))
        }
    }

    #[test]
    fn server_accepts_boms_and_survives_bad_encoding() {
        let policy = Policy {
            allowed_repos: vec![],
            access_level: "read".into(),
            protected_branches: vec![],
            audit_log_path: None,
            source: None,
        };
        let input = b"\xef\xbb\xbf\xef\xbb\xbf{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\r\n\"\xff\"\n\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}";
        let mut out = Vec::new();
        serve(&input[..], &mut out, &policy, &NoApi).unwrap();
        let out = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "{}", out);
        assert!(lines[0].contains("\"id\":1") && lines[0].contains("result"));
        assert!(lines[1].contains("-32700"));
        assert!(lines[2].contains("\"id\":2") && lines[2].contains("result"));
    }
}
