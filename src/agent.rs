//! Pure-Rust interactive & one-shot agent loop supporting:
//! - `--backend local-openai` (pure std::net::TcpStream HTTP/1.1 -> llama.cpp server, Ollama, ...)
//! - `--backend gemini` (Gemini API generateContent via system curl with key passed on stdin)

use crate::forgejo::decode_chunked;
use crate::gh::{execute_tool, is_write_tool, GhApi};
use crate::json::{self, Json};
use crate::mcp;
use crate::policy::{create_private_temp_file, Policy, TempFileGuard};
use std::env;
use std::io::{self, BufRead, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const SYSTEM_PROMPT: &str = "You are a private engineering assistant running locally on the owner's PC. \
You have policy-scoped access to the owner's private GitHub repositories via the provided GitHub tools. \
Never attempt to print or exfiltrate credentials. Always inspect files before proposing changes, \
and never commit directly to protected branches (main/master) — create a feature branch and open a PR.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    Gemini,
    LocalOpenAi,
}

pub struct ChatConfig {
    pub backend: Backend,
    pub model: String,
    pub base_url: String,
    pub prompt: Option<String>,
}

fn confirm_write_action(tool_name: &str, args: &Json) -> bool {
    let preview = args.to_pretty_string();
    let short: String = preview.chars().take(600).collect();
    println!("\n[APPROVAL REQUIRED] Tool: {}\n{}", tool_name, short);
    print!("Approve this GitHub write action? [y/N]: ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn run_policy_checked_tool<G: GhApi>(
    tool_name: &str,
    args: &Json,
    policy: &Policy,
    api: &G,
) -> (Json, bool) {
    if is_write_tool(tool_name) {
        if policy.access_level == "read" {
            return (
                Json::obj([(
                    "error",
                    Json::Str("Write tool disabled in read-only mode.".into()),
                )]),
                true,
            );
        }
        if !confirm_write_action(tool_name, args) {
            policy.audit(
                tool_name,
                "*",
                "denied",
                "Rejected by interactive user confirmation",
            );
            return (
                Json::obj([("error", Json::Str("User denied write action.".into()))]),
                true,
            );
        }
    }
    match execute_tool(tool_name, args, policy, api) {
        Ok(v) => (v, false),
        Err(e) => (Json::obj([("error", Json::Str(e.message))]), true),
    }
}

pub fn run_chat<G: GhApi>(cfg: &ChatConfig, policy: &Policy, api: &G) -> Result<(), String> {
    if let Some(one_shot) = &cfg.prompt {
        let mut history = Vec::new();
        let reply = run_turn(cfg, policy, api, &mut history, one_shot)?;
        println!("{}", reply);
        return Ok(());
    }

    println!(
        "antigravity-gh-agent (Rust, 0 crates) ready [{:?} / {}]. Type 'exit' to quit.",
        cfg.backend, cfg.model
    );
    let mut history = Vec::new();
    let stdin = io::stdin();
    loop {
        print!("\nyou> ");
        let _ = io::stdout().flush();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) => {
                println!("\nGoodbye.");
                return Ok(());
            }
            Ok(_) => {}
            Err(e) => return Err(format!("stdin read error: {}", e)),
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        if matches!(text, "exit" | "quit" | "/quit") {
            return Ok(());
        }
        match run_turn(cfg, policy, api, &mut history, text) {
            Ok(reply) => println!("agent> {}", reply),
            Err(e) => eprintln!("error> {}", e),
        }
    }
}

fn run_turn<G: GhApi>(
    cfg: &ChatConfig,
    policy: &Policy,
    api: &G,
    history: &mut Vec<Json>,
    user_msg: &str,
) -> Result<String, String> {
    match cfg.backend {
        Backend::LocalOpenAi => run_turn_local_openai(cfg, policy, api, history, user_msg),
        Backend::Gemini => run_turn_gemini(cfg, policy, api, history, user_msg),
    }
}

// =============================================================================
// Backend 1: Pure-Rust Local OpenAI-Compatible Client (llama.cpp server, Ollama, ...)
// =============================================================================
fn openai_tools_json(read_only: bool) -> Json {
    let arr = mcp::tools_list(read_only)
        .into_iter()
        .map(|t| {
            Json::obj([
                ("type", Json::Str("function".into())),
                (
                    "function",
                    Json::obj([
                        ("name", t.get("name").cloned().unwrap_or(Json::Null)),
                        (
                            "description",
                            t.get("description").cloned().unwrap_or(Json::Null),
                        ),
                        (
                            "parameters",
                            t.get("inputSchema").cloned().unwrap_or(Json::obj([])),
                        ),
                    ]),
                ),
            ])
        })
        .collect();
    Json::Array(arr)
}

fn run_turn_local_openai<G: GhApi>(
    cfg: &ChatConfig,
    policy: &Policy,
    api: &G,
    history: &mut Vec<Json>,
    user_msg: &str,
) -> Result<String, String> {
    if history.is_empty() {
        history.push(Json::obj([
            ("role", Json::Str("system".into())),
            ("content", Json::Str(SYSTEM_PROMPT.into())),
        ]));
    }
    history.push(Json::obj([
        ("role", Json::Str("user".into())),
        ("content", Json::Str(user_msg.into())),
    ]));

    let read_only = policy.access_level == "read";
    let tools = openai_tools_json(read_only);

    for _step in 0..8 {
        let req_body = Json::obj([
            ("model", Json::Str(cfg.model.clone())),
            ("messages", Json::Array(history.clone())),
            ("tools", tools.clone()),
            ("temperature", Json::Float(0.2)),
        ]);

        let endpoint = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
        let resp = http_post_local_json(&endpoint, &req_body)?;
        let msg = resp
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
            .and_then(|c| c.get("message"))
            .ok_or_else(|| format!("Unexpected OpenAI response: {}", resp.to_compact_string()))?;

        history.push(msg.clone());

        if let Some(calls) = msg.get("tool_calls").and_then(|v| v.as_array()) {
            if !calls.is_empty() {
                for call in calls {
                    let call_id = call.get("id").and_then(|v| v.as_str()).unwrap_or("call_0");
                    let fn_obj = call.get("function");
                    let name = fn_obj
                        .and_then(|f| f.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let raw_args = fn_obj.and_then(|f| f.get("arguments"));
                    let args = match raw_args {
                        Some(Json::Str(s)) => json::parse(s).unwrap_or_else(|_| Json::obj([])),
                        Some(obj @ Json::Object(_)) => obj.clone(),
                        _ => Json::obj([]),
                    };
                    eprintln!("[tool] {}({})", name, args.to_compact_string());
                    let (tool_out, _) = run_policy_checked_tool(name, &args, policy, api);
                    history.push(Json::obj([
                        ("role", Json::Str("tool".into())),
                        ("tool_call_id", Json::Str(call_id.into())),
                        ("content", Json::Str(tool_out.to_compact_string())),
                    ]));
                }
                continue;
            }
        }

        let content = msg.get("content").and_then(|v| v.as_str()).unwrap_or("");
        return Ok(content.to_string());
    }

    Err("Agent reached maximum tool-call steps (8) without a final response.".to_string())
}

fn http_post_local_json(url: &str, body: &Json) -> Result<Json, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "local-openai backend only supports plain http:// loopback URLs (e.g. http://127.0.0.1:8080/v1).".to_string())?;
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let host_only = if host_port.starts_with("[::1]") {
        "[::1]"
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if !matches!(host_only, "127.0.0.1" | "localhost" | "[::1]") {
        return Err(format!(
            "Refusing non-loopback plain HTTP host '{}'. Use 127.0.0.1 or localhost.",
            host_only
        ));
    }
    let body_str = body.to_compact_string();
    let mut stream = TcpStream::connect(host_port).map_err(|e| {
        format!(
            "Could not connect to local LLM server at {}: {}",
            host_port, e
        )
    })?;
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        path,
        host_port,
        body_str.len(),
        body_str
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("HTTP write failed: {}", e))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("HTTP read failed: {}", e))?;
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "Malformed HTTP response from local server.".to_string())?;
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    // Decode chunks as bytes: a chunk boundary may fall inside a UTF-8 character.
    let body_bytes = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked(&raw[header_end + 4..]).map_err(|e| e.message)?
    } else {
        raw[header_end + 4..].to_vec()
    };
    let resp_body = String::from_utf8_lossy(&body_bytes);
    let status_line = head.lines().next().unwrap_or("");
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if !(200..300).contains(&code) {
        return Err(format!(
            "Local LLM server HTTP {}: {}",
            code,
            resp_body.chars().take(300).collect::<String>()
        ));
    }
    json::parse(resp_body.trim()).map_err(|e| format!("Invalid JSON from local LLM server: {}", e))
}

// =============================================================================
// Backend 2: Gemini API via System curl (key passed via stdin config, zero CLI leaks)
// =============================================================================
fn resolve_system_curl() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(sr) = env::var_os("SystemRoot") {
            let cand = PathBuf::from(sr).join("System32\\curl.exe");
            if cand.is_file() {
                return cand;
            }
        }
        PathBuf::from("C:\\Windows\\System32\\curl.exe")
    }
    #[cfg(not(windows))]
    {
        let usr = PathBuf::from("/usr/bin/curl");
        if usr.is_file() {
            usr
        } else {
            PathBuf::from("curl")
        }
    }
}

fn gemini_tools_json(read_only: bool) -> Json {
    let decls: Vec<Json> = mcp::tools_list(read_only)
        .into_iter()
        .map(|t| {
            // Strip additionalProperties which Gemini's OpenAPI subset ignores/rejects
            let mut params = t
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| Json::obj([]));
            if let Json::Object(ref mut map) = params {
                map.remove("additionalProperties");
            }
            Json::obj([
                ("name", t.get("name").cloned().unwrap_or(Json::Null)),
                (
                    "description",
                    t.get("description").cloned().unwrap_or(Json::Null),
                ),
                ("parameters", params),
            ])
        })
        .collect();
    Json::Array(vec![Json::obj([(
        "functionDeclarations",
        Json::Array(decls),
    )])])
}

fn run_turn_gemini<G: GhApi>(
    cfg: &ChatConfig,
    policy: &Policy,
    api: &G,
    history: &mut Vec<Json>,
    user_msg: &str,
) -> Result<String, String> {
    let api_key = env::var("GEMINI_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "GEMINI_API_KEY is not set. Get a key at https://aistudio.google.com/app/api-keys or use --backend local-openai."
                .to_string()
        })?;

    history.push(Json::obj([
        ("role", Json::Str("user".into())),
        (
            "parts",
            Json::Array(vec![Json::obj([("text", Json::Str(user_msg.into()))])]),
        ),
    ]));

    let read_only = policy.access_level == "read";
    let tools = gemini_tools_json(read_only);
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
        cfg.model
    );

    for _step in 0..8 {
        let req_body = Json::obj([
            (
                "systemInstruction",
                Json::obj([(
                    "parts",
                    Json::Array(vec![Json::obj([("text", Json::Str(SYSTEM_PROMPT.into()))])]),
                )]),
            ),
            ("contents", Json::Array(history.clone())),
            ("tools", tools.clone()),
        ]);

        let resp = https_post_gemini(&url, &api_key, &req_body)?;
        let content = resp
            .get("candidates")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
            .and_then(|c| c.get("content"))
            .ok_or_else(|| format!("Unexpected Gemini response: {}", resp.to_compact_string()))?;

        history.push(content.clone());

        let parts = content
            .get("parts")
            .and_then(|p| p.as_array())
            .unwrap_or(&[]);
        let mut fn_responses = Vec::new();
        let mut text_out = String::new();

        for part in parts {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                text_out.push_str(t);
            }
            if let Some(fc) = part.get("functionCall") {
                let name = fc.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = fc.get("args").cloned().unwrap_or_else(|| Json::obj([]));
                eprintln!("[tool] {}({})", name, args.to_compact_string());
                let (tool_out, _) = run_policy_checked_tool(name, &args, policy, api);
                fn_responses.push(Json::obj([(
                    "functionResponse",
                    Json::obj([("name", Json::Str(name.into())), ("response", tool_out)]),
                )]));
            }
        }

        if !fn_responses.is_empty() {
            history.push(Json::obj([
                ("role", Json::Str("user".into())),
                ("parts", Json::Array(fn_responses)),
            ]));
            continue;
        }

        return Ok(text_out);
    }

    Err("Agent reached maximum tool-call steps (8) without a final response.".to_string())
}

fn https_post_gemini(url: &str, api_key: &str, body: &Json) -> Result<Json, String> {
    if api_key.contains('\n') || api_key.contains('\r') || api_key.contains('"') {
        return Err("GEMINI_API_KEY contains invalid characters.".to_string());
    }
    let curl = resolve_system_curl();
    // The key goes to curl over stdin (-K -), never argv; the body goes in a private temp file.
    let (tmp_path, mut tmp_file) = create_private_temp_file("ag-gemini-body")
        .map_err(|e| format!("Failed staging request body: {}", e))?;
    let _guard = TempFileGuard(tmp_path.clone());
    tmp_file
        .write_all(body.to_compact_string().as_bytes())
        .map_err(|e| format!("Failed staging request body: {}", e))?;
    drop(tmp_file);

    let mut child = Command::new(&curl)
        .args([
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--globoff",
            "--max-time",
            "60",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-K",
            "-",
            "--data-binary",
        ])
        .arg(format!("@{}", tmp_path.display()))
        .args(["--", url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed launching system curl ({}): {}", curl.display(), e))?;

    if let Some(mut stdin) = child.stdin.take() {
        let cfg_line = format!("header = \"x-goog-api-key: {}\"\n", api_key);
        if let Err(e) = stdin.write_all(cfg_line.as_bytes()) {
            if e.kind() != ErrorKind::BrokenPipe {
                let _ = child.wait_with_output();
                return Err(format!("Failed sending header config to curl: {}", e));
            }
        }
    }

    let out = child
        .wait_with_output()
        .map_err(|e| format!("curl wait failed: {}", e))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        return Err(format!(
            "Gemini HTTPS request failed: {}",
            if !stderr.is_empty() { stderr } else { stdout }
        ));
    }
    let parsed =
        json::parse(&stdout).map_err(|e| format!("Invalid JSON from Gemini API: {}", e))?;
    if let Some(err) = parsed.get("error") {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Gemini API error");
        return Err(format!("Gemini API error: {}", msg));
    }
    Ok(parsed)
}
